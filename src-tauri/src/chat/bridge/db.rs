//! What `chat.db` keeps of a chat bridge: the keys, how far each log has been read, and which
//! records a message came in.

use peetmail_bridge_protocol::file::StoredFile;
use peetmail_bridge_protocol::log::{LogId, Mark};
use rusqlite::{params, OptionalExtension};
use serde_json::Value;

use crate::chat::kept::canon;
use crate::chat::signal::parse::{id_of, PICTURE};
use crate::chat::store::Store;
use crate::error::Result;

/// A message a record is about, as the record names it.
#[derive(Debug, Clone, PartialEq)]
pub struct About {
    pub from: String,
    pub at: i64,
    /// It's the message, and not something that was done to it.
    pub itself: bool,
}

/// What a record that has been dealt with leaves to remember.
#[derive(Debug, Clone, PartialEq)]
pub struct Noted {
    pub seq: u64,
    pub about: Option<About>,
    /// A file that goes with it.
    pub file: Option<String>,
}

/// The message a line of the helper's is about. None for what names it and holds none of it.
pub fn about(v: &Value) -> Option<About> {
    let m = match v["type"].as_str()? {
        "message" => &v["message"],
        "past" => &v["past"]["messages"][0],
        _ => return None,
    };
    let of = |who: &Value, at: &Value, itself| Some(About { from: who.as_str()?.into(), at: at.as_i64()?, itself });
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
            c.execute_batch("DELETE FROM bridges; DELETE FROM bridge_logs; DELETE FROM bridge_records; DELETE FROM bridge_pictures;")?;
            Ok(())
        })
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
            let acct: Option<String> = tx.query_row("SELECT acct FROM bridge_logs WHERE log = ?1", [log.as_str()], |r| r.get(0)).optional()?.flatten();
            if let Some(acct) = &acct {
                let mut put = tx.prepare_cached("INSERT OR REPLACE INTO bridge_records (log, seq, acct, message_id, itself, file) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;
                for n in noted {
                    let Some(a) = &n.about else { continue };
                    let id = id_of(&canon(&tx, acct, &a.from)?, a.at);
                    put.execute(params![log.as_str(), n.seq as i64, acct, id, a.itself, n.file])?;
                }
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

    /// Where a picture is that the bridge has stored. `message`: who sent it, and when.
    pub fn save_bridge_picture(&self, acct: &str, chat: &str, message: &str, n: usize, file: &StoredFile) -> Result<()> {
        self.with(|c| {
            let chat = canon(c, acct, chat)?;
            let now: Option<String> = c.query_row("SELECT message_id FROM versions WHERE acct = ?1 AND id = ?2", [acct, message], |r| r.get(0)).optional()?;
            let url = format!("{PICTURE}{chat}/{}/{n}", now.as_deref().unwrap_or(message));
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

    /// Records of messages that are gone: deleted, disappeared or cleared. What was done to them
    /// included, by whichever of their names.
    pub fn gone_records(&self, limit: usize) -> Result<Vec<Gone>> {
        self.with(|c| {
            let mut q = c.prepare_cached(
                // A message that was there and isn't any more; one that's there, but empty; and one
                // that was never here, and was deleted on the phone.
                "WITH named AS (SELECT r.log, r.seq, r.acct, r.file, r.itself, COALESCE(v.message_id, r.message_id) AS id
                                  FROM bridge_records r LEFT JOIN versions v ON v.acct = r.acct AND v.id = r.message_id),
                      gone AS (SELECT DISTINCT acct, id FROM named n
                                WHERE (itself AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.acct = n.acct AND m.id = n.id))
                                   OR EXISTS (SELECT 1 FROM messages m WHERE m.acct = n.acct AND m.id = n.id AND m.raw = x'')
                                   OR EXISTS (SELECT 1 FROM removed d WHERE d.acct = n.acct AND d.message_id = n.id))
                 SELECT n.log, n.seq, n.file FROM named n JOIN gone g ON g.acct = n.acct AND g.id = n.id ORDER BY n.log, n.seq LIMIT ?1",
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

    /// Which bridge an account comes through from now on. None: this PC is linked itself, or was.
    pub fn link_through(&self, id: i64, bridge: Option<&str>) -> Result<()> {
        self.with_care(|c| {
            c.execute("UPDATE links SET bridge = ?2 WHERE id = ?1", params![id, bridge])?;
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
        let log: LogId = serde_json::from_value(json!("log")).unwrap();
        s.save_bridge("b1", "keys").unwrap();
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
        s.forget_bridge().unwrap();
        assert_eq!((s.bridge().unwrap(), s.log_place(&log).unwrap()), (None, None));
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
        s.log_read(&log, &mark(6), &[Noted { seq: 6, about: Some(About { from: SAM.into(), at: now, itself: false }), file: Some("pic".into()) }]).unwrap();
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
        // Deleting everything from this PC isn't deleting it.
        s.forget(ACCT).unwrap();
        assert!(gone(&s).is_empty());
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
