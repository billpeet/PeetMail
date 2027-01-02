//! What `chat.db` keeps of a chat bridge: the keys, how far each log has been read, and which
//! records a message came in.

use peetmail_bridge_protocol::file::StoredFile;
use peetmail_bridge_protocol::log::{LogId, Mark, Tail};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::chat::kept::canon;
use crate::chat::signal::parse::{id_of, target, PICTURE};
use crate::chat::store::Store;
use crate::chat::whatsapp;
use crate::error::Result;

/// What a message goes by, as a record names it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Named {
    /// Signal: who sent it, and when.
    By { from: String, at: i64 },
    /// WhatsApp: a name that only means something in its chat, and of which somebody else there can
    /// have another by the same.
    In { chat: String, from: From, id: String },
}

/// Who a message is from, as far as a record about it says.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum From {
    Me,
    Them(String),
    Unsaid,
}

/// A message a record is about.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct About {
    pub of: Named,
    /// It's the message, and not something that was done to it.
    pub itself: bool,
}

/// What a record that has been dealt with leaves to remember.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Noted {
    pub seq: u64,
    pub about: Option<About>,
    /// A file that goes with it.
    pub file: Option<String>,
}

/// The message a line of signal-helper's is about. None for what names it and holds none of it.
pub fn about(v: &Value) -> Option<About> {
    let m = match v["type"].as_str()? {
        "message" => &v["message"],
        "past" => &v["past"]["messages"][0],
        _ => return None,
    };
    let of = |who: &Value, at: &Value, itself| Some(About { of: Named::By { from: who.as_str()?.into(), at: at.as_i64()? }, itself });
    if m["said"].is_object() {
        of(&m["from"], &m["at"], true)
    } else if m["edit"].is_object() {
        of(&m["from"], &m["edit"]["at"], false)
    } else if m["react"].is_object() {
        of(&m["react"]["from"], &m["react"]["at"], false)
    } else {
        None
    }
}

/// Who somebody is now. The bridge names a picture's message without saying what kind of id its
/// author's is, so that may have been one that stands for another.
fn author(c: &Connection, acct: &str, from: &str) -> Result<String> {
    let now = canon(c, acct, from)?;
    match from.strip_suffix("@signal") {
        Some(id) if now == from => {
            let hidden = format!("{id}@pni");
            let known = canon(c, acct, &hidden)?;
            Ok(if known == hidden { now } else { known })
        }
        _ => Ok(now),
    }
}

/// How far a log has been read, and whose it is.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub mark: Mark,
    pub acct: Option<String>,
    pub ignored: bool,
}

/// A record whose message is gone.
#[derive(Debug, Clone, PartialEq)]
pub struct Gone {
    pub log: String,
    pub seq: u64,
    pub file: Option<String>,
}

/// A log of this PC's own that it's writing, or has written.
#[derive(Debug, Clone, PartialEq)]
pub struct Upload {
    /// "adding", "ending", "done" or "declined".
    pub state: String,
    pub tail: Option<Tail>,
    pub total: u32,
    pub sent: u32,
}

/// Remembers which record each message is in.
fn note(c: &Connection, log: &LogId, acct: &str, noted: &[Noted]) -> Result<()> {
    let mut put = c.prepare_cached("INSERT OR REPLACE INTO bridge_records (log, seq, acct, chat_id, message_id, itself, file, sender) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)")?;
    for n in noted {
        let Some(a) = &n.about else { continue };
        let (chat, from, id) = match &a.of {
            Named::By { from, at } => (String::new(), String::new(), id_of(&author(c, acct, from)?, *at)),
            Named::In { chat, from, id } => {
                let from = match from {
                    From::Me => c.query_row("SELECT id FROM me WHERE acct = ?1", [acct], |r| r.get(0)).optional()?.unwrap_or_default(),
                    From::Them(who) => canon(c, acct, who)?,
                    From::Unsaid => String::new(),
                };
                (canon(c, acct, chat)?, from, id.clone())
            }
        };
        put.execute(params![log.as_str(), n.seq as i64, acct, chat, id, a.itself, n.file, from])?;
    }
    Ok(())
}

fn json<T: serde::Serialize>(v: &T) -> Result<String> {
    Ok(serde_json::to_string(v)?)
}

impl Store {
    /// The bridge this PC knows, with its keys as they were stored on the sync server.
    pub fn bridge(&self) -> Result<Option<(String, String)>> {
        if self.unused() {
            return Ok(None);
        }
        self.with(|c| Ok(c.query_row("SELECT id, keys FROM bridges LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?))).optional()?))
    }

    pub fn save_bridge(&self, id: &str, keys: &str) -> Result<()> {
        // The keys of a bridge that's gone are of no use, but a log could still be read by them.
        self.with_care(|c| {
            c.execute("INSERT INTO bridges (id, keys, seen_at) VALUES (?1, ?2, ?3) ON CONFLICT DO UPDATE SET keys = excluded.keys", params![id, keys, crate::chat::now()])?;
            Ok(())
        })
    }

    /// It was removed from the sync server, or this PC doesn't use that any more.
    pub fn forget_bridge(&self) -> Result<()> {
        if self.unused() {
            return Ok(());
        }
        self.with(|c| {
            c.execute_batch("UPDATE links SET bridge = NULL; DELETE FROM bridges; DELETE FROM bridge_logs; DELETE FROM bridge_records; DELETE FROM bridge_pictures; DELETE FROM bridge_uploads;")?;
            Ok(())
        })
    }

    /// A code that's waiting for its bridge, sealed: PeetMail may be closed meanwhile.
    pub fn save_pairing(&self, id: &str, pairing: Option<&[u8]>) -> Result<()> {
        self.with_care(|c| {
            c.execute("UPDATE bridges SET pairing = ?2 WHERE id = ?1", params![id, pairing])?;
            Ok(())
        })
    }

    pub fn pairing(&self, id: &str) -> Result<Option<Vec<u8>>> {
        self.with(|c| Ok(c.query_row("SELECT pairing FROM bridges WHERE id = ?1", [id], |r| r.get(0)).optional()?.flatten()))
    }

    pub fn bridge_seen(&self, id: &str) -> Result<()> {
        self.with(|c| {
            c.execute("UPDATE bridges SET seen_at = ?2, missed = 0 WHERE id = ?1", params![id, crate::chat::now()])?;
            Ok(())
        })
    }

    /// True once, when the bridge hasn't been there for this long.
    pub fn bridge_missed(&self, id: &str, for_ms: i64) -> Result<bool> {
        self.with(|c| Ok(c.execute("UPDATE bridges SET missed = 1 WHERE id = ?1 AND NOT missed AND seen_at < ?2", params![id, crate::chat::now() - for_ms])? > 0))
    }

    /// Whether this PC reads what a bridge writes.
    pub fn reads_logs(&self) -> Result<bool> {
        if self.unused() {
            return Ok(false);
        }
        self.with(|c| Ok(c.query_row("SELECT EXISTS (SELECT 1 FROM bridge_logs)", [], |r| r.get(0))?))
    }

    pub fn log_place(&self, log: &LogId) -> Result<Option<Place>> {
        self.with(|c| {
            let row = c.prepare_cached("SELECT mark, acct, ignored FROM bridge_logs WHERE log = ?1")?.query_row([log.as_str()], |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?))).optional()?;
            let Some((mark, acct, ignored)) = row else { return Ok(None) };
            Ok(Some(Place { mark: serde_json::from_str(&mark)?, acct, ignored }))
        })
    }

    /// Whose messages a log has.
    pub fn log_of(&self, bridge: &str, log: &LogId, acct: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO bridge_logs (log, bridge, acct, mark, ignored) VALUES (?1, ?2, ?3, ?4, EXISTS (SELECT 1 FROM bridge_logs WHERE acct = ?3 AND ignored))
                 ON CONFLICT DO UPDATE SET acct = excluded.acct",
                params![log.as_str(), bridge, acct, json(&Mark::default())?],
            )?;
            Ok(())
        })
    }

    /// Everything up to `mark` has been dealt with, and this is what there is to remember of it.
    pub fn log_read(&self, log: &LogId, mark: &Mark, noted: &[Noted]) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            // Not for an account whose messages were just deleted from this PC.
            let sql = "SELECT acct FROM bridge_logs b WHERE log = ?1 AND NOT ignored AND EXISTS (SELECT 1 FROM links l WHERE l.acct = b.acct AND l.bridge IS NOT NULL)";
            let acct: Option<String> = tx.query_row(sql, [log.as_str()], |r| r.get(0)).optional()?.flatten();
            if let Some(acct) = &acct {
                note(&tx, log, acct, noted)?;
            }
            tx.prepare_cached("UPDATE bridge_logs SET mark = ?2 WHERE log = ?1")?.execute(params![log.as_str(), json(mark)?])?;
            tx.commit()?;
            Ok(())
        })
    }

    /// The logs an account's messages came in, and whether to leave them alone: its messages were
    /// deleted from this PC.
    pub fn ignore_logs(&self, acct: &str, ignore: bool) -> Result<()> {
        self.with(|c| {
            // Wanted again, everything in them is.
            c.execute("UPDATE bridge_logs SET ignored = ?2, mark = CASE WHEN ?2 THEN mark ELSE ?3 END WHERE acct = ?1 AND ignored <> ?2", params![acct, ignore, json(&Mark::default())?])?;
            Ok(())
        })
    }

    /// Where a picture is that the bridge has stored. `message`: what its message goes by.
    pub fn save_bridge_picture(&self, acct: &str, chat: &str, message: &str, n: usize, file: &StoredFile) -> Result<()> {
        self.with(|c| {
            let chat = canon(c, acct, chat)?;
            if acct.starts_with(whatsapp::SERVICE) {
                let url = format!("{}{chat}/{message}", whatsapp::parse::PICTURE);
                c.execute("INSERT OR REPLACE INTO bridge_pictures (acct, url, file) VALUES (?1, ?2, ?3)", params![acct, url, json(file)?])?;
                return Ok(());
            }
            let message = match target(message) {
                Some((from, at)) => id_of(&author(c, acct, &from)?, at),
                None => message.into(),
            };
            let now: Option<String> = c.query_row("SELECT message_id FROM versions WHERE acct = ?1 AND id = ?2", [acct, &message], |r| r.get(0)).optional()?;
            let url = format!("{PICTURE}{chat}/{}/{n}", now.as_deref().unwrap_or(&message));
            c.execute("INSERT OR REPLACE INTO bridge_pictures (acct, url, file) VALUES (?1, ?2, ?3)", params![acct, url, json(file)?])?;
            Ok(())
        })
    }

    pub fn bridge_picture(&self, acct: &str, url: &str) -> Result<Option<StoredFile>> {
        self.with(|c| {
            let file: Option<String> = c.query_row("SELECT file FROM bridge_pictures WHERE acct = ?1 AND url = ?2", [acct, url], |r| r.get(0)).optional()?;
            Ok(file.map(|f| serde_json::from_str(&f)).transpose()?)
        })
    }

    /// Records of messages that are known to be gone: deleted, disappeared or cleared. What was done
    /// to them included, by whichever of their names.
    ///
    /// The sync server has the only whole copy. So a message that isn't here doesn't count: it may
    /// not have been understood, or been lost on the way.
    pub fn gone_records(&self, limit: usize) -> Result<Vec<Gone>> {
        self.with(|c| {
            let mut q = c.prepare_cached(
                // One that went while it was here, or was too late to be; one that's here, but empty;
                // and one that was deleted on the phone, whether it was ever here or not.
                "WITH named AS (SELECT r.log, r.seq, r.acct, r.file, r.chat_id AS chat, r.sender AS whose, COALESCE(v.message_id, r.message_id) AS id
                                  FROM bridge_records r LEFT JOIN versions v ON v.acct = r.acct AND v.id = r.message_id),
                      -- What doesn't say whose message it's about goes too, unless one by that name is still here.
                      lost AS (SELECT DISTINCT acct, chat, whose, id FROM named n
                                WHERE EXISTS (SELECT 1 FROM gone g WHERE g.acct = n.acct AND g.message_id = n.id AND g.chat_id = n.chat AND (g.sender = n.whose
                                                OR (n.whose = '' AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.acct = n.acct AND m.chat_id = n.chat AND m.id = n.id AND m.raw IS NOT x''))))
                                   OR EXISTS (SELECT 1 FROM messages m WHERE m.acct = n.acct AND m.id = n.id AND m.raw = x'' AND n.chat IN ('', m.chat_id) AND n.whose IN ('', m.sender))
                                   OR EXISTS (SELECT 1 FROM removed d WHERE d.acct = n.acct AND d.chat_id = n.chat AND d.message_id = n.id)
                                   OR (n.chat = '' AND EXISTS (SELECT 1 FROM removed d WHERE d.acct = n.acct AND d.message_id = n.id)))
                 SELECT n.log, n.seq, n.file FROM named n JOIN lost l ON l.acct = n.acct AND l.chat = n.chat AND l.whose = n.whose AND l.id = n.id ORDER BY n.log, n.seq LIMIT ?1",
            )?;
            let row = |r: &rusqlite::Row| Ok(Gone { log: r.get(0)?, seq: r.get::<_, i64>(1)? as u64, file: r.get(2)? });
            Ok(q.query_map([limit as i64], row)?.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn records_removed(&self, gone: &[Gone]) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            for g in gone {
                tx.execute("DELETE FROM bridge_records WHERE log = ?1 AND seq = ?2", params![g.log, g.seq as i64])?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    // ---------- older messages, for the other PCs ----------

    /// Something out of the phone's history was in a log, or that the phone was linked.
    pub fn log_history(&self, log: &LogId, at: i64) -> Result<()> {
        self.with(|c| {
            c.prepare_cached("UPDATE bridge_logs SET history_at = MAX(COALESCE(history_at, 0), ?2) WHERE log = ?1")?.execute(params![log.as_str(), at])?;
            Ok(())
        })
    }

    /// When that was last, for an account.
    pub fn history_at(&self, acct: &str) -> Result<Option<i64>> {
        self.with(|c| Ok(c.query_row("SELECT MAX(history_at) FROM bridge_logs WHERE acct = ?1", [acct], |r| r.get(0))?))
    }

    pub fn upload(&self, acct: &str) -> Result<Option<Upload>> {
        self.with(|c| {
            let row = c.query_row("SELECT state, tail, total, sent FROM bridge_uploads WHERE acct = ?1", [acct], |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?, r.get(2)?, r.get(3)?))).optional()?;
            let Some((state, tail, total, sent)) = row else { return Ok(None) };
            Ok(Some(Upload { state, tail: tail.map(|t| serde_json::from_str(&t)).transpose()?, total, sent }))
        })
    }

    /// The user wants it, or not. Nothing changes while it's being done.
    pub fn set_upload(&self, acct: &str, state: &str, total: u32) -> Result<()> {
        self.with_care(|c| {
            c.execute("INSERT INTO bridge_uploads (acct, state, total) VALUES (?1, ?2, ?3) ON CONFLICT DO UPDATE SET state = excluded.state, total = excluded.total, sent = 0 WHERE state NOT IN ('adding', 'ending')", params![acct, state, total])?;
            Ok(())
        })
    }

    /// What's been added so far is all. False when nothing was being added.
    pub fn end_upload(&self, acct: &str) -> Result<bool> {
        self.with_care(|c| Ok(c.execute("UPDATE bridge_uploads SET state = 'ending' WHERE acct = ?1 AND state = 'adding'", [acct])? > 0))
    }

    /// Records are about to go to the server. False when the account went meanwhile.
    pub fn upload_wrote(&self, acct: &str, tail: &Tail, noted: &[Noted]) -> Result<bool> {
        self.with_care(|c| Ok(c.execute("UPDATE bridge_uploads SET tail = ?2, noted = ?3 WHERE acct = ?1", params![acct, json(tail)?, json(&noted)?])? > 0))
    }

    /// They're there. Only from now on can they be removed: a message may have gone since.
    pub fn upload_stored(&self, acct: &str, tail: &Tail) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            let noted: Option<String> = tx.query_row("SELECT noted FROM bridge_uploads WHERE acct = ?1", [acct], |r| r.get(0)).optional()?;
            let noted: Vec<Noted> = noted.map(|n| serde_json::from_str(&n)).transpose()?.unwrap_or_default();
            note(&tx, &tail.log, acct, &noted)?;
            let count = noted.iter().filter(|n| n.about.is_some()).count();
            tx.execute("UPDATE bridge_uploads SET tail = ?2, noted = '[]', sent = sent + ?3 WHERE acct = ?1", params![acct, json(tail)?, count as i64])?;
            tx.commit()?;
            Ok(())
        })
    }

    /// The server has lost a log of this PC's, or the end of it. What's in it goes in another. The records
    /// are still remembered: any that are there have to be removed with their messages.
    pub fn upload_lost(&self, acct: &str, log: &LogId) -> Result<()> {
        self.with_care(|c| {
            let tx = c.transaction()?;
            tx.execute("DELETE FROM bridge_pictures WHERE acct = ?1 AND file ->> '$.id' IN (SELECT file FROM bridge_records WHERE log = ?2)", [acct, log.as_str()])?;
            tx.execute("UPDATE bridge_records SET itself = 0 WHERE log = ?1", [log.as_str()])?;
            tx.execute("DELETE FROM bridge_logs WHERE log = ?1 AND mine", [log.as_str()])?;
            // One that the user had stopped stays so.
            tx.execute(
                "UPDATE bridge_uploads SET state = CASE state WHEN 'done' THEN 'adding' WHEN 'ending' THEN 'done' ELSE state END, tail = NULL, noted = '[]', sent = 0 WHERE acct = ?1",
                [acct],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    /// The logs this PC has finished, and how far they go.
    pub fn own_logs(&self, acct: &str) -> Result<Vec<(LogId, u64)>> {
        self.with(|c| {
            let mut q = c.prepare_cached("SELECT log, mark FROM bridge_logs WHERE acct = ?1 AND mine AND NOT ignored")?;
            let rows = q.query_map([acct], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
            rows.into_iter().map(|(log, mark)| Ok((serde_json::from_value(log.into())?, serde_json::from_str::<Mark>(&mark)?.seq))).collect()
        })
    }

    pub fn upload_total(&self, acct: &str, total: u32) -> Result<()> {
        self.with(|c| {
            c.execute("UPDATE bridge_uploads SET total = ?2 WHERE acct = ?1", params![acct, total])?;
            Ok(())
        })
    }

    /// That log is finished. This PC has all that's in it. `over`: there's nothing more to add.
    pub fn upload_finished(&self, acct: &str, bridge: &str, log: &LogId, mark: &Mark, over: bool) -> Result<()> {
        self.log_of(bridge, log, acct)?;
        self.with_care(|c| {
            let tx = c.transaction()?;
            tx.execute("UPDATE bridge_logs SET mark = ?2, mine = 1 WHERE log = ?1", params![log.as_str(), json(mark)?])?;
            tx.execute("UPDATE bridge_uploads SET tail = NULL, noted = '[]', state = CASE WHEN ?2 THEN 'done' ELSE state END WHERE acct = ?1", params![acct, over])?;
            tx.commit()?;
            Ok(())
        })
    }

    /// An account comes through this bridge from now on, whatever it was before. False when that
    /// was removed meanwhile: then nothing changes.
    pub fn link_through(&self, id: i64, bridge: &str) -> Result<bool> {
        let sql = "UPDATE links SET bridge = ?2, linked = 1, stopped = NULL, detail = NULL, keys = NULL WHERE id = ?1 AND EXISTS (SELECT 1 FROM bridges WHERE id = ?2)";
        self.with_care(|c| Ok(c.execute(sql, params![id, bridge])? > 0))
    }

    /// It doesn't any more.
    pub fn link_apart(&self, id: i64) -> Result<()> {
        self.with_care(|c| {
            c.execute("UPDATE links SET bridge = NULL WHERE id = ?1", [id])?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::signal::wire::{Changed, Edit, File, Msg, React, Said, Target};
    use serde_json::json;

    const ME: &str = "00000000-0000-4000-8000-000000000001@signal";
    const SAM: &str = "00000000-0000-4000-8000-000000000002@signal";
    const ACCT: &str = "signal:00000000-0000-4000-8000-000000000001";

    fn store() -> (Store, LogId) {
        let s = Store::beside(None);
        let id = s.new_link("signal").unwrap();
        s.sg_linked(id, ME, None, "+61400000001").unwrap();
        assert!(!s.link_through(id, "b1").unwrap(), "there's no such bridge");
        s.save_bridge("b1", "keys").unwrap();
        assert!(s.link_through(id, "b1").unwrap());
        let log: LogId = serde_json::from_value(json!("log")).unwrap();
        s.log_of("b1", &log, ACCT).unwrap();
        (s, log)
    }

    fn mark(seq: u64) -> Mark {
        serde_json::from_value(json!({ "seq": seq, "last": serde_json::to_value(Mark::default()).unwrap()["last"] })).unwrap()
    }

    /// As it goes through the log, and into the store.
    fn hear(s: &Store, log: &LogId, seq: u64, m: &Msg) {
        s.sg_receive(ACCT, ME, m).unwrap();
        let v = json!({ "type": "message", "message": m });
        s.log_read(log, &mark(seq), &[Noted { seq, about: about(&v), file: None }]).unwrap();
    }

    fn said(at: i64, text: &str) -> Msg {
        Msg { chat: SAM.into(), from: SAM.into(), at, said: Some(Said { text: text.into(), ..Said::default() }), ..Msg::default() }
    }

    fn gone(s: &Store) -> Vec<u64> {
        s.gone_records(100).unwrap().into_iter().map(|g| g.seq).collect()
    }

    #[test]
    fn a_log_is_read_on_from_where_it_was_left() {
        let (s, log) = store();
        assert_eq!(s.log_place(&log).unwrap(), Some(Place { mark: Mark::default(), acct: Some(ACCT.into()), ignored: false }));
        s.log_read(&log, &mark(7), &[]).unwrap();
        s.log_of("b1", &log, ACCT).unwrap();
        assert_eq!(s.log_place(&log).unwrap().unwrap().mark, mark(7));
        // Its messages were deleted here. A log that goes on from it is left alone as well.
        s.ignore_logs(ACCT, true).unwrap();
        let next: LogId = serde_json::from_value(json!("next")).unwrap();
        s.log_of("b1", &next, ACCT).unwrap();
        assert!(s.log_place(&log).unwrap().unwrap().ignored && s.log_place(&next).unwrap().unwrap().ignored);
        s.ignore_logs(ACCT, false).unwrap();
        assert_eq!(s.log_place(&log).unwrap(), Some(Place { mark: Mark::default(), acct: Some(ACCT.into()), ignored: false }), "and then all of it is wanted");
        assert_eq!(s.log_place(&serde_json::from_value(json!("other")).unwrap()).unwrap(), None);
        assert!(s.reads_logs().unwrap());
        s.forget_bridge().unwrap();
        assert_eq!((s.bridge().unwrap(), s.log_place(&log).unwrap(), s.reads_logs().unwrap()), (None, None, false));
    }

    #[test]
    fn what_disappeared_before_changing_over_stays_away() {
        let (s, log) = store();
        let id = s.links("signal").unwrap()[0].id;
        // This PC is linked itself, while the bridge has the phone as well.
        s.link_apart(id).unwrap();
        let now = crate::chat::now();
        let vanishing = Msg { said: Some(Said { text: "psst".into(), lasts: 60, ..Said::default() }), ..said(now, "") };
        s.sg_receive(ACCT, ME, &vanishing).unwrap();
        s.sg_receive(ACCT, ME, &said(now + 1, "stays")).unwrap();
        s.sg_read(ACCT, &[Target { from: SAM.into(), at: now, admin: false }], now).unwrap();
        assert_eq!(s.expire(now + 120_000).unwrap().len(), 1);
        s.link_stopped(id, false, Some(("unlinked", "why"))).unwrap();
        assert!(s.link_through(id, "b1").unwrap());
        let a = s.links("signal").unwrap().remove(0);
        assert_eq!((a.bridge.as_deref(), a.linked, a.stopped), (Some("b1"), true, None));
        // The bridge doesn't know that it was read here.
        hear(&s, &log, 1, &vanishing);
        hear(&s, &log, 2, &said(now + 1, "stays"));
        assert_eq!(s.message(ACCT, SAM, &id_of(SAM, now)).unwrap().map(|m| m.id), None);
        assert!(s.message(ACCT, SAM, &id_of(SAM, now + 1)).unwrap().is_some());
        assert_eq!(gone(&s), [1]);
        // A bridge that's removed takes no account with it.
        s.forget_bridge().unwrap();
        assert_eq!(s.links("signal").unwrap()[0].bridge, None);
    }

    #[test]
    fn every_record_of_a_message_goes_with_it() {
        let (s, log) = store();
        let now = crate::chat::now();
        hear(&s, &log, 1, &said(now, "one"));
        hear(&s, &log, 2, &said(now + 1, "two"));
        hear(&s, &log, 3, &Msg { edit: Some(Edit { at: now, new: Said { text: "uno".into(), ..Said::default() } }), ..said(now + 10, "") }.only_edit());
        // That names it by its edit.
        hear(&s, &log, 4, &Msg { said: None, react: Some(React { from: SAM.into(), at: now + 10, emoji: "👍".into(), remove: false }), from: ME.into(), ..said(now + 11, "") });
        hear(&s, &log, 5, &Msg { said: None, group: Some(Changed::default()), ..said(now + 12, "") });
        s.log_read(&log, &mark(6), &[Noted { seq: 6, about: Some(About { of: Named::By { from: SAM.into(), at: now }, itself: false }), file: Some("pic".into()) }]).unwrap();
        assert!(gone(&s).is_empty());

        let deletion = Msg { said: None, delete: Some(Target { from: SAM.into(), at: now + 10, admin: false }), ..said(now + 13, "") };
        hear(&s, &log, 7, &deletion);
        assert_eq!(gone(&s), [1, 3, 4, 6], "the deletion itself stays");
        let all = s.gone_records(100).unwrap();
        assert_eq!(all[3].file.as_deref(), Some("pic"));
        s.records_removed(&all).unwrap();
        assert!(gone(&s).is_empty());

        // Deleted for me alone, on the phone.
        s.sg_removed(ACCT, SAM, &[Target { from: SAM.into(), at: now + 1, admin: false }]).unwrap();
        assert_eq!(gone(&s), [2]);
    }

    #[test]
    fn what_disappears_or_was_never_shown_goes_and_what_isnt_here_yet_stays() {
        let (s, log) = store();
        let now = crate::chat::now();
        // It had disappeared before this PC heard of it.
        let brief = |at| Msg { from: ME.into(), said: Some(Said { text: "x".into(), lasts: 60, ..Said::default() }), ..said(at, "") };
        hear(&s, &log, 1, &brief(now - 120_000));
        hear(&s, &log, 2, &brief(now));
        // About a message from before the bridge: another PC has it, and wants to hear this.
        hear(&s, &log, 3, &Msg { said: None, react: Some(React { from: SAM.into(), at: 5, emoji: "👍".into(), remove: false }), ..said(now, "") });
        assert_eq!(gone(&s), [1]);
        s.expire(now + 61_000).unwrap();
        assert_eq!(gone(&s), [1, 2]);
        s.records_removed(&s.gone_records(100).unwrap()).unwrap();
        // A picture of it that was still on its way, and a change that came late.
        let late = |seq, from: &str, at| s.log_read(&log, &mark(seq), &[Noted { seq, about: Some(About { of: Named::By { from: from.into(), at }, itself: false }), file: None }]).unwrap();
        late(4, ME, now);
        late(5, ME, now - 120_000);
        assert_eq!(gone(&s), [4, 5]);
        // Deleting everything from this PC isn't deleting it.
        s.forget(ACCT).unwrap();
        assert!(gone(&s).is_empty());
    }

    /// The sync server has the only whole copy of what this PC didn't understand, or lost.
    #[test]
    fn a_message_that_just_isnt_here_is_never_removed() {
        let (s, log) = store();
        let now = crate::chat::now();
        let note = |seq, at| s.log_read(&log, &mark(seq), &[Noted { seq, about: Some(About { of: Named::By { from: SAM.into(), at }, itself: true }), file: None }]).unwrap();
        note(1, now);
        assert!(gone(&s).is_empty());
        // Its messages are deleted from this PC while one is still on its way here.
        s.ignore_logs(ACCT, true).unwrap();
        note(2, now + 1);
        s.forget(ACCT).unwrap();
        note(3, now + 2);
        assert!(gone(&s).is_empty());
        let noted: i64 = s.with(|c| Ok(c.query_row("SELECT count(*) FROM bridge_records", [], |r| r.get(0))?)).unwrap();
        assert_eq!(noted, 0);
    }

    #[test]
    fn a_picture_is_found_by_the_address_it_has_in_the_chat() {
        let (s, log) = store();
        let now = crate::chat::now();
        let files = vec![File { kind: "image".into(), pointer: "p".into(), ..File::default() }];
        hear(&s, &log, 1, &Msg { said: Some(Said { files, ..Said::default() }), ..said(now, "") });
        let (file, _) = StoredFile::of(b"x");
        s.save_bridge_picture(ACCT, SAM, &id_of(SAM, now), 0, &file).unwrap();
        let html = s.window(ACCT, SAM, None).unwrap().messages[0].html.clone();
        let url = html.split('"').nth(1).unwrap();
        assert_eq!(s.bridge_picture(ACCT, url).unwrap(), Some(file));
        assert_eq!(s.bridge_picture(ACCT, "signal:x/y/0").unwrap(), None);

        // Somebody who was only known by their number turns out to be Kim, before or after.
        let (pni, kim) = ("00000000-0000-4000-8000-00000000000a", "00000000-0000-4000-8000-000000000003@signal");
        let from_pni = |at| Msg { chat: format!("{pni}@pni"), from: format!("{pni}@pni"), at, said: Some(Said { files: vec![File { kind: "image".into(), pointer: "p".into(), ..File::default() }], ..Said::default() }), ..Msg::default() };
        for (n, at) in [(2, now + 1), (4, now + 2)] {
            hear(&s, &log, n, &from_pni(at));
            let (file, _) = StoredFile::of(b"y");
            s.save_bridge_picture(ACCT, &format!("{pni}@pni"), &format!("{at}.{pni}"), 0, &file).unwrap();
            s.log_read(&log, &mark(n + 1), &[Noted { seq: n + 1, about: Some(About { of: Named::By { from: format!("{pni}@signal"), at }, itself: false }), file: Some(file.id.clone()) }]).unwrap();
            s.sg_same(ACCT, &format!("{pni}@pni"), kim).unwrap();
            let all = s.window(ACCT, kim, None).unwrap().messages;
            let url = all.last().unwrap().html.split('"').nth(1).unwrap().to_string();
            assert_eq!(s.bridge_picture(ACCT, &url).unwrap(), Some(file), "{url}");
        }
        s.sg_cleared(ACCT, kim, &[Target { from: kim.into(), at: now + 2, admin: false }], true).unwrap();
        assert_eq!(gone(&s), [2, 3, 4, 5]);
    }

    mod whatsapp {
        use super::*;
        use crate::chat::whatsapp::{about, parse::Me};
        use peetmail_whatsapp::built;
        use peetmail_whatsapp::say::{changed, reacted, Event, Incoming, Past, Person, Target};
        use whatsapp_rust::protobuf::MessageField;
        use whatsapp_rust::waproto::whatsapp as wa;

        const ME: &str = "61400000001@s.whatsapp.net";
        const SAM: &str = "61400000002@s.whatsapp.net";
        const LID: &str = "222@lid";
        const CREW: &str = "120363000000000001@g.us";
        const ACCT: &str = "whatsapp:61400000001";

        fn me() -> Me {
            Me { pn: ME.into(), lid: None }
        }

        fn store() -> (Store, LogId) {
            let s = Store::beside(None);
            let id = s.new_link("whatsapp").unwrap();
            s.wa_linked(id, &me()).unwrap();
            s.save_bridge("b1", "keys").unwrap();
            assert!(s.link_through(id, "b1").unwrap());
            let log: LogId = serde_json::from_value(json!("log")).unwrap();
            s.log_of("b1", &log, ACCT).unwrap();
            (s, log)
        }

        fn said(chat: &str, from: &str, id: &str, text: &str) -> Incoming {
            Incoming { chat: chat.into(), sender: from.into(), from_me: from == ME, id: id.into(), at: crate::chat::now() / 1000, message: built!(wa::Message { conversation: Some(text.into()) }), ..Incoming::default() }
        }

        /// As it goes through the log, and into the store.
        fn hear(s: &Store, log: &LogId, seq: u64, m: Incoming) {
            s.wa_receive(ACCT, &me(), std::slice::from_ref(&m)).unwrap();
            let v = serde_json::to_value(Event::message(m)).unwrap();
            s.log_read(log, &mark(seq), &[Noted { seq, about: about(&v), file: None }]).unwrap();
        }

        #[test]
        fn every_record_of_a_message_goes_with_it() {
            let (s, log) = store();
            let t = Target { chat: SAM.into(), id: "A".into(), author: ME.into(), mine: true };
            let now = crate::chat::now();
            hear(&s, &log, 1, said(SAM, ME, "A", "one"));
            hear(&s, &log, 2, changed(&me(), &t, Some(said(SAM, ME, "", "uno").message), now / 1000));
            hear(&s, &log, 3, Incoming { sender: SAM.into(), from_me: false, ..reacted(&me(), &t, "👍", now) });
            hear(&s, &log, 4, said(SAM, SAM, "B", "two"));
            s.log_read(&log, &mark(5), &[Noted { seq: 5, about: crate::chat::bridge::service::about_picture(crate::chat::provider::Provider::WhatsApp, SAM, "A"), file: Some("pic".into()) }]).unwrap();
            assert!(gone(&s).is_empty());
            hear(&s, &log, 6, changed(&me(), &t, None, now / 1000));
            assert_eq!(gone(&s), [1, 2, 3, 5], "the deletion itself stays");
            // One that had disappeared before this PC heard of it, and is told of again.
            s.records_removed(&s.gone_records(100).unwrap()).unwrap();
            hear(&s, &log, 7, Incoming { at: now / 1000 - 120, vanish: Some(60), ..said(SAM, SAM, "C", "psst") });
            assert_eq!(gone(&s), [7]);
            // And one that's in the phone's history.
            let w = built!(wa::WebMessageInfo { key: MessageField::some(built!(wa::MessageKey { id: Some("D".into()) })), message: MessageField::some(said(SAM, SAM, "", "old").message) });
            let c = built!(wa::Conversation { id: SAM.into(), messages: vec![built!(wa::HistorySyncMsg { message: MessageField::some(w) })] });
            let v = serde_json::to_value(Event::Past { past: Box::new(Past::of(c)), more: true }).unwrap();
            assert_eq!(about(&v), Some(About { of: Named::In { chat: SAM.into(), from: From::Them(SAM.into()), id: "D".into() }, itself: true }));
            assert_eq!(about(&json!({ "type": "read", "chat": SAM, "messages": ["A"] })), None);
        }

        /// Whoever writes a message makes up what it goes by. Using one they've seen elsewhere, and
        /// then deleting theirs, mustn't take somebody else's off the server.
        #[test]
        fn a_message_by_the_same_name_in_another_chat_stays() {
            let (s, log) = store();
            hear(&s, &log, 1, said(CREW, ME, "A", "keep this"));
            hear(&s, &log, 2, said(SAM, SAM, "A", "x"));
            let t = Target { chat: SAM.into(), id: "A".into(), author: SAM.into(), mine: false };
            hear(&s, &log, 3, Incoming { sender: SAM.into(), from_me: false, ..changed(&me(), &t, None, crate::chat::now() / 1000) });
            assert_eq!(gone(&s), [2]);
            s.records_removed(&s.gone_records(100).unwrap()).unwrap();
            // Disappearing is no other way to do it.
            hear(&s, &log, 4, Incoming { at: crate::chat::now() / 1000 - 120, vanish: Some(60), ..said(SAM, SAM, "A", "x") });
            assert_eq!(gone(&s), [4]);
            assert!(s.message(ACCT, CREW, "A").unwrap().is_some());
            hear(&s, &log, 5, said(CREW, ME, "A", "keep this"));
            assert_eq!(gone(&s), [4]);
        }

        /// Nor in a group, by whoever is in there with them.
        #[test]
        fn somebody_else_using_the_same_name_in_the_group_takes_nothing_along() {
            let (s, log) = store();
            let now = crate::chat::now();
            const KIM: &str = "61400000003@s.whatsapp.net";
            hear(&s, &log, 1, said(CREW, SAM, "A", "keep this"));
            let t = Target { chat: CREW.into(), id: "A".into(), author: SAM.into(), mine: false };
            hear(&s, &log, 2, reacted(&me(), &t, "👍", now));
            // It has disappeared by the time it's read.
            hear(&s, &log, 3, Incoming { at: now / 1000 - 120, vanish: Some(60), ..said(CREW, KIM, "A", "x") });
            assert_eq!(gone(&s), [3]);
            assert!(s.message(ACCT, CREW, "A").unwrap().is_some());
            // Told of again, as after changing over, it still counts.
            hear(&s, &log, 4, said(CREW, SAM, "A", "keep this"));
            assert_eq!(gone(&s), [3]);
            // Sam's own goes with what was done to it.
            hear(&s, &log, 5, Incoming { sender: SAM.into(), from_me: false, ..changed(&me(), &t, None, now / 1000) });
            assert_eq!(gone(&s), [1, 2, 3, 4]);
        }

        #[test]
        fn a_chat_that_gets_another_id_keeps_what_was_noted_of_it() {
            let (s, log) = store();
            hear(&s, &log, 1, said(LID, LID, "A", "hidden"));
            hear(&s, &log, 2, Incoming { at: crate::chat::now() / 1000 - 120, vanish: Some(60), ..said(LID, LID, "B", "psst") });
            let (file, _) = StoredFile::of(b"x");
            s.save_bridge_picture(ACCT, LID, "A", 0, &file).unwrap();
            let person = Person { id: SAM.into(), lid: Some(LID.into()), ..Person::default() };
            s.wa_call(ACCT, &[], &[(person.lid.unwrap(), person.id)]).unwrap();
            assert_eq!(gone(&s), [2]);
            assert_eq!(s.bridge_picture(ACCT, &format!("whatsapp:{SAM}/A")).unwrap(), Some(file.clone()));
            s.remove_message(ACCT, SAM, "A").unwrap();
            assert_eq!(gone(&s), [1, 2]);
            // A picture can be here before anything else is known of its chat.
            s.save_bridge_picture(ACCT, "333@lid", "P", 0, &file).unwrap();
            s.wa_call(ACCT, &[], &[("333@lid".into(), "61400000003@s.whatsapp.net".into())]).unwrap();
            assert_eq!(s.bridge_picture(ACCT, "whatsapp:61400000003@s.whatsapp.net/P").unwrap(), Some(file));
        }
    }

    #[test]
    fn a_bridge_thats_away_for_long_is_mentioned_once() {
        let (s, _) = store();
        assert!(!s.bridge_missed("b1", 60_000).unwrap());
        assert!(s.bridge_missed("b1", -1000).unwrap() && !s.bridge_missed("b1", -1000).unwrap());
        s.bridge_seen("b1").unwrap();
        assert!(s.bridge_missed("b1", -1000).unwrap(), "it was there in between");
    }

    impl Msg {
        fn only_edit(self) -> Self {
            Self { said: None, ..self }
        }
    }
}
