//! What a PC has of WhatsApp that the chat bridge doesn't: messages from before that was linked.
//! One PC adds them for the others (bridge/engine/older.rs), out of its `chat.db` and into theirs.

use std::collections::BTreeSet;

use rusqlite::{params, Connection, OptionalExtension};
use whatsapp_rust::protobuf::{Message as _, MessageField};
use whatsapp_rust::waproto::whatsapp as wa;

use peetmail_whatsapp::built;
use peetmail_whatsapp::say::{Event, Group, Past, PastMessage, Person};

use super::db::{call, canon, learn, members, past};
use super::parse::{self, bare, Me};
use crate::chat::bridge::db::From;
use crate::chat::kept::{self, *};
use crate::chat::model::{Chat, Message};
use crate::chat::store::Store;
use crate::error::Result;

/// How many of a log's people go in one record.
const PEOPLE: usize = 200;

/// Messages (`m`) that no log is known to have. Not those that were deleted, or can't be read yet,
/// nor any of the last hour: what just came may still be on its way through the bridge's log.
const LACKING: &str = "m.acct = ?1 AND LENGTH(m.raw) > 0 AND m.sender IS NOT NULL AND m.at < ?2 - 3600000 AND (m.expires_at IS NULL OR m.expires_at > ?2)
    AND NOT EXISTS (SELECT 1 FROM bridge_records r WHERE r.acct = m.acct AND r.message_id = m.id AND r.chat_id = m.chat_id AND r.itself)";

/// Pictures (`p`), of messages that are here and stay, that aren't on the sync server.
const PICTURES: &str = "(SELECT url, kind, data, acct, substr(url, 10, instr(substr(url, 10), '/') - 1) AS chat, substr(url, 10 + instr(substr(url, 10), '/')) AS id
                           FROM pictures WHERE acct = ?1 AND url > ?3 AND url LIKE 'whatsapp:%/%') p
    JOIN messages m ON m.acct = p.acct AND m.chat_id = p.chat AND m.id = p.id
   WHERE LENGTH(m.raw) > 0 AND m.at < ?2 - 3600000 AND (m.expires_at IS NULL OR m.expires_at > ?2)
     AND NOT EXISTS (SELECT 1 FROM bridge_pictures b WHERE b.acct = p.acct AND b.url = p.url)";

/// Where looking for them has got to: a chat, and a moment and a message in it.
pub type Cursor = (String, i64, String);

/// A message for the log, and what it goes by there.
pub struct Kept {
    pub at: Cursor,
    pub from: From,
    pub past: Past,
}

pub struct KeptPicture {
    pub url: String,
    pub chat: String,
    pub message: String,
    pub kind: String,
    pub data: Vec<u8>,
}

/// A message as the phone would have had it in its history.
fn web_message(c: &Connection, acct: &str, me: &str, chat: &str, address: &str, r: &rusqlite::Row) -> Result<Option<Kept>> {
    let (id, at, raw): (String, i64, Vec<u8>) = (r.get("id")?, r.get("at")?, r.get("raw")?);
    let (sender, author): (String, Option<String>) = (r.get("sender")?, r.get("author")?);
    let (expires_at, edited): (Option<i64>, Option<bool>) = (r.get("expires_at")?, r.get("edited")?);
    let Ok(message) = wa::Message::decode_from_slice(&raw) else { return Ok(None) };
    let mine = sender == me;
    let secs = u64::try_from(at / 1000).unwrap_or(0);
    let author = author.unwrap_or_else(|| sender.clone());
    let mut q = c.prepare_cached("SELECT sender, emoji, at FROM reactions WHERE acct = ?1 AND chat_id = ?2 AND message_id = ?3 AND emoji <> '' ORDER BY at")?;
    let reactions = q
        .query_map([acct, chat, &id], |r| {
            let who: String = r.get(0)?;
            let key = built!(wa::MessageKey { from_me: Some(who == me), participant: (who != me).then_some(who) });
            Ok(built!(wa::Reaction { key: MessageField::some(key), text: Some(r.get(1)?), sender_timestamp_ms: Some(r.get(2)?) }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let key = built!(wa::MessageKey { remote_jid: Some(address.into()), id: Some(id.clone()), from_me: Some(mine), participant: (!mine).then_some(author) });
    let message = built!(wa::WebMessageInfo {
        key: MessageField::some(key),
        message: MessageField::some(message),
        message_timestamp: Some(secs),
        reactions: reactions,
        ephemeral_start_timestamp: expires_at.map(|_| secs),
        ephemeral_duration: expires_at.map(|e| u32::try_from((e - at).max(1000) / 1000).unwrap_or(u32::MAX)),
    });
    let one = PastMessage { chat: address.into(), id: id.clone(), message, picture: None, edited: edited == Some(true) };
    Ok(Some(Kept {
        at: (chat.into(), at, id),
        from: if mine { From::Me } else { From::Them(sender) },
        past: Past { chat: address.into(), messages: vec![one], ..Past::default() },
    }))
}

/// How a chat was before something older was put in it.
struct Before {
    chat: String,
    /// None: it wasn't here.
    was: Option<Was>,
}

struct Was {
    address: Option<String>,
    done: bool,
    unread: bool,
    /// No receipts were due.
    receipted: bool,
    /// Just before its oldest message: receipts for what's from there on may still have to go out.
    from: Option<i64>,
}

fn before(c: &Connection, acct: &str, chat: &str) -> Result<Before> {
    // Done and unread as the window has it (`chat_row` in store.rs): what I wrote last changes neither.
    let sql = "SELECT address, done_at IS NOT NULL AND COALESCE(theirs_at, 0) <= done_at AND COALESCE(wake_at > ?3, 1), COALESCE(json ->> '$.unread', 0) AND COALESCE(last_at > read_at, 1),
                      (SELECT MIN(at) - 1 FROM messages WHERE acct = ?1 AND chat_id = ?2), COALESCE(receipted_at, 0) >= COALESCE(theirs_at, 0) FROM chats WHERE acct = ?1 AND id = ?2";
    let was = |r: &rusqlite::Row| Ok(Was { address: r.get(0)?, done: r.get(1)?, unread: r.get(2)?, from: r.get(3)?, receipted: r.get(4)? });
    Ok(Before { chat: chat.into(), was: c.prepare_cached(sql)?.query_row(params![acct, chat, crate::chat::now()], was).optional()? })
}

/// Nothing older makes a chat unread, or brings one back that was put away.
fn settle(c: &Connection, acct: &str, b: &Before) -> Result<()> {
    let empty: bool = c.query_row("SELECT NOT EXISTS (SELECT 1 FROM messages WHERE acct = ?1 AND chat_id = ?2)", [acct, &b.chat], |r| r.get(0))?;
    if b.was.is_none() && empty {
        // How it's set is kept for when there is something in it.
        let (muted, until, vanish): (bool, Option<i64>, Option<u32>) = c.query_row("SELECT muted, muted_until, vanish_secs FROM chats WHERE acct = ?1 AND id = ?2", [acct, &b.chat], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        if muted || vanish.is_some() {
            set_up(c, acct, &b.chat, (muted, until), vanish)?;
        }
        c.execute("DELETE FROM chats WHERE acct = ?1 AND id = ?2", [acct, &b.chat])?;
        return Ok(());
    }
    freshen(c, acct, &b.chat)?;
    let (done, unread, receipted, from) = match &b.was {
        Some(w) => {
            // The one it had is newer.
            c.execute("UPDATE chats SET address = COALESCE(?3, address) WHERE acct = ?1 AND id = ?2", params![acct, b.chat, w.address])?;
            (w.done, w.unread, w.receipted, w.from)
        }
        None => {
            let old: bool = c.query_row("SELECT COALESCE(theirs_at, 0) < last_at OR last_at < ?3 FROM chats WHERE acct = ?1 AND id = ?2", params![acct, b.chat, crate::chat::now() - SETTLED_MS], |r| r.get(0))?;
            (old, false, true, None)
        }
    };
    c.execute(
        "UPDATE chats SET receipted_at = CASE WHEN ?6 THEN MAX(COALESCE(receipted_at, 0), last_at) ELSE COALESCE(receipted_at, ?5, last_at) END, done_at = CASE WHEN ?3 THEN MAX(COALESCE(done_at, 0), last_at) ELSE done_at END,
                          read_at = CASE WHEN ?4 THEN read_at ELSE MAX(COALESCE(read_at, 0), last_at) END WHERE acct = ?1 AND id = ?2",
        params![acct, b.chat, done, unread, from, receipted],
    )?;
    Ok(())
}

/// Names somebody who has none here. What's known already is newer.
fn name(c: &Connection, acct: &str, p: &Person) -> Result<()> {
    let Some(id) = bare(&p.id) else { return Ok(()) };
    if let Some(lid) = p.lid.as_deref().and_then(bare) {
        let known: bool = c.query_row("SELECT EXISTS (SELECT 1 FROM aliases WHERE acct = ?1 AND lid = ?2)", [acct, &lid], |r| r.get(0))?;
        if !known {
            learn(c, acct, &lid, &id)?;
        }
    }
    let now: Option<(bool, bool)> = c.query_row("SELECT name IS NOT NULL, push_name IS NOT NULL FROM people WHERE acct = ?1 AND id = ?2", [acct, &canon(c, acct, &id)?], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let (saved, push) = now.unwrap_or_default();
    call(c, acct, &Called { id, saved: p.saved.clone().filter(|_| !saved), push: p.push.clone().filter(|_| !push), number: None })
}

fn listed(c: &Connection, acct: &str, chat: &str) -> Result<Option<Chat>> {
    let json: Option<String> = c.query_row("SELECT json FROM chats WHERE acct = ?1 AND id = ?2", [acct, chat], |r| r.get(0)).optional()?;
    Ok(json.and_then(|j| serde_json::from_str(&j).ok()))
}

impl Store {
    // ---------- out of this PC ----------

    /// How many messages and pictures the sync server doesn't have.
    pub fn wa_lacking(&self, acct: &str) -> Result<(u32, u32)> {
        let now = crate::chat::now();
        self.with(|c| {
            let messages = c.query_row(&format!("SELECT COUNT(*) FROM messages m WHERE {LACKING}"), params![acct, now], |r| r.get(0))?;
            let pictures = c.query_row(&format!("SELECT COUNT(*) FROM {PICTURES}"), params![acct, now, ""], |r| r.get(0))?;
            Ok((messages, pictures))
        })
    }

    /// Those messages, from `after` on: chat by chat, and the oldest first.
    pub fn wa_lacking_messages(&self, acct: &str, after: &Cursor, limit: usize) -> Result<Vec<Kept>> {
        self.with(|c| {
            let me: String = c.query_row("SELECT id FROM me WHERE acct = ?1", [acct], |r| r.get(0)).optional()?.unwrap_or_default();
            let sql = format!(
                "SELECT m.chat_id, m.id, m.at, m.raw, m.sender, m.author, m.expires_at, m.json ->> '$.edited' AS edited, c.address
                   FROM messages m LEFT JOIN chats c ON c.acct = m.acct AND c.id = m.chat_id
                  WHERE {LACKING} AND (m.chat_id, m.at, m.id) > (?3, ?4, ?5) ORDER BY m.chat_id, m.at, m.id LIMIT ?6"
            );
            let mut q = c.prepare_cached(&sql)?;
            let mut rows = q.query(params![acct, crate::chat::now(), after.0, after.1, after.2, limit as i64])?;
            let mut all = vec![];
            while let Some(r) = rows.next()? {
                let chat: String = r.get("chat_id")?;
                let address = r.get::<_, Option<String>>("address")?.unwrap_or_else(|| chat.clone());
                all.extend(web_message(c, acct, &me, &chat, &address, r)?);
            }
            Ok(all)
        })
    }

    /// The next of those pictures, by address.
    pub fn wa_lacking_picture(&self, acct: &str, after: &str) -> Result<Option<KeptPicture>> {
        self.with(|c| {
            let sql = format!("SELECT p.url, p.chat, p.id, p.kind, p.data FROM {PICTURES} ORDER BY p.url LIMIT 1");
            let row = |r: &rusqlite::Row| Ok(KeptPicture { url: r.get(0)?, chat: r.get(1)?, message: r.get(2)?, kind: r.get(3)?, data: r.get(4)? });
            Ok(c.prepare_cached(&sql)?.query_row(params![acct, crate::chat::now(), after], row).optional()?)
        })
    }

    /// Who those messages are from, for the start of a log: which hidden id is whose has to be known
    /// before what they wrote is read.
    pub fn wa_lacking_people(&self, acct: &str) -> Result<Vec<Event>> {
        self.with(|c| {
            let me: String = c.query_row("SELECT id FROM me WHERE acct = ?1", [acct], |r| r.get(0)).optional()?.unwrap_or_default();
            let pairs = c.prepare(&format!("SELECT DISTINCT m.sender, m.chat_id FROM messages m WHERE {LACKING}"))?.query_map(params![acct, crate::chat::now()], |r| Ok([r.get(0)?, r.get(1)?]))?.collect::<rusqlite::Result<Vec<[String; 2]>>>()?;
            let ids: BTreeSet<String> = pairs.into_iter().flatten().collect();
            let mut people = vec![];
            for id in ids.into_iter().filter(|id| *id != me && !kept::is_group(id)) {
                let (saved, push): (Option<String>, Option<String>) = c.query_row(
                    // Their name may have come under their hidden id.
                    "SELECT MAX(name), MAX(push_name) FROM people WHERE acct = ?1 AND (id = ?2 OR id IN (SELECT lid FROM aliases WHERE acct = ?1 AND pn = ?2))",
                    [acct, &id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                let lid = c.query_row("SELECT lid FROM aliases WHERE acct = ?1 AND pn = ?2", [acct, &id], |r| r.get(0)).optional()?;
                if saved.is_some() || push.is_some() || lid.is_some() {
                    people.push(Person { id, saved, push, lid });
                }
            }
            Ok(people.chunks(PEOPLE).map(|p| Event::People { people: p.to_vec() }).collect())
        })
    }

    /// The groups in a log of this PC's, for its end: their chats are there by then.
    pub fn wa_groups_in(&self, acct: &str, log: &str) -> Result<Vec<Event>> {
        self.with(|c| {
            let ids = c.prepare("SELECT DISTINCT chat_id FROM bridge_records WHERE log = ?1 AND chat_id LIKE '%@g.us' ORDER BY 1")?.query_map([log], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            let group = |id: String| -> Result<Event> {
                let subject = c.query_row("SELECT name FROM people WHERE acct = ?1 AND id = ?2", [acct, &id], |r| r.get(0)).optional()?.flatten();
                let people = listed(c, acct, &id)?.map(|c| c.members.into_iter().filter_map(|m| m.id).collect::<Vec<_>>()).filter(|m| !m.is_empty());
                Ok(Event::Group { group: Group { id, subject, people, vanish: None } })
            };
            ids.into_iter().map(group).collect()
        })
    }

    // ---------- into another ----------

    /// Puts in what another PC had. It was all seen there long ago: nothing of it is new, and what's
    /// known here of names and groups is later. Returns the chats it's in.
    pub fn wa_older(&self, acct: &str, me: &Me, events: &[Event]) -> Result<Vec<String>> {
        self.with_care(|c| {
            let tx = begin(c, acct)?;
            let (mut chats, mut done): (Vec<Before>, Vec<String>) = (vec![], vec![]);
            for e in events {
                match e {
                    Event::People { people } => {
                        // One of those chats may go by another id after this.
                        chats.iter().try_for_each(|b| settle(&tx, acct, b))?;
                        done.extend(chats.drain(..).map(|b| b.chat));
                        people.iter().try_for_each(|p| name(&tx, acct, p))?;
                    }
                    Event::Group { group } => {
                        name(&tx, acct, &Person { id: group.id.clone(), saved: group.subject.clone(), ..Person::default() })?;
                        if let Some(people) = &group.people
                            && listed(&tx, acct, &group.id)?.is_some_and(|c| c.members.is_empty())
                        {
                            members(&tx, acct, me, &group.id, people)?;
                        }
                    }
                    Event::Past { past: p, .. } => {
                        let Some(address) = bare(&p.chat).filter(|a| a.parse().is_ok_and(|j| parse::is_chat(&j))) else { continue };
                        let chat = canon(&tx, acct, &address)?;
                        if !chats.iter().any(|b| b.chat == chat) {
                            chats.push(before(&tx, acct, &chat)?);
                            list(&tx, acct, &chat, &address)?;
                        }
                        for m in &p.messages {
                            let new = m.edited && !here(&tx, acct, &chat, &m.id)?;
                            past(&tx, acct, me, &chat, &address, &m.message)?;
                            if new {
                                mark_edited(&tx, acct, &chat, &m.id)?;
                            }
                        }
                    }
                    _ => {}
                }
            }
            chats.iter().try_for_each(|b| settle(&tx, acct, b))?;
            done.extend(chats.into_iter().map(|b| b.chat));
            tx.commit()?;
            Ok(done)
        })
    }
}

fn here(c: &Connection, acct: &str, chat: &str, id: &str) -> Result<bool> {
    Ok(c.prepare_cached("SELECT EXISTS (SELECT 1 FROM messages WHERE acct = ?1 AND chat_id = ?2 AND id = ?3 AND raw IS NOT NULL)")?.query_row([acct, chat, id], |r| r.get(0))?)
}

fn mark_edited(c: &Connection, acct: &str, chat: &str, id: &str) -> Result<()> {
    let json: Option<String> = c.query_row("SELECT json FROM messages WHERE acct = ?1 AND chat_id = ?2 AND id = ?3", [acct, chat, id], |r| r.get(0)).optional()?;
    let Some(mut m) = json.and_then(|j| serde_json::from_str::<Message>(&j).ok()) else { return Ok(()) };
    m.edited = true;
    c.execute("UPDATE messages SET json = ?4 WHERE acct = ?1 AND chat_id = ?2 AND id = ?3", params![acct, chat, id, serde_json::to_string(&m)?])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::bridge::db::{About, Named, Noted};
    use crate::chat::whatsapp::SERVICE;
    use peetmail_bridge_protocol::log::{LogId, Mark};
    use peetmail_whatsapp::say::{Incoming, Span};
    use serde_json::json;

    const ME: &str = "61400000001@s.whatsapp.net";
    const SAM: &str = "61400000002@s.whatsapp.net";
    const KIM: &str = "61400000003@s.whatsapp.net";
    const KIM_LID: &str = "333@lid";
    const CREW: &str = "120363000000000001@g.us";
    const ACCT: &str = "whatsapp:61400000001";
    const DAY: i64 = 86_400;

    fn me() -> Me {
        Me { pn: ME.into(), lid: None }
    }
    fn now() -> i64 {
        crate::chat::now() / 1000
    }
    fn log() -> LogId {
        serde_json::from_value(json!("log")).unwrap()
    }
    /// A PC whose account comes through the bridge.
    fn pc() -> Store {
        let s = Store::beside(None);
        let id = s.new_link(SERVICE).unwrap();
        s.wa_linked(id, &me()).unwrap();
        s.save_bridge("b1", "keys").unwrap();
        assert!(s.link_through(id, "b1").unwrap());
        s.log_of("b1", &log(), ACCT).unwrap();
        s
    }
    fn text(chat: &str, from: &str, id: &str, at: i64, text: &str) -> Incoming {
        Incoming { chat: chat.into(), sender: from.into(), from_me: from == ME, id: id.into(), at, message: built!(wa::Message { conversation: Some(text.into()) }), ..Incoming::default() }
    }
    fn about(chat: &str, from: From, id: &str) -> Option<About> {
        Some(About { of: Named::In { chat: chat.into(), from, id: id.into() }, itself: true })
    }
    fn all(s: &Store) -> Vec<Kept> {
        let (mut all, mut after) = (vec![], Cursor::default());
        loop {
            // In pieces, as they go.
            let some = s.wa_lacking_messages(ACCT, &after, 2).unwrap();
            let Some(last) = some.last() else { return all };
            after = last.at.clone();
            all.extend(some);
        }
    }
    fn ids(s: &Store) -> Vec<String> {
        all(s).into_iter().map(|k| k.at.2).collect()
    }
    /// As it goes through the log.
    fn across(s: &Store) -> Vec<Event> {
        let past = all(s).into_iter().map(|k| Event::Past { past: Box::new(k.past), more: false });
        s.wa_lacking_people(ACCT).unwrap().into_iter().chain(past).chain(s.wa_groups_in(ACCT, "log").unwrap()).map(|e| serde_json::from_value(serde_json::to_value(e).unwrap()).unwrap()).collect()
    }
    fn messages(s: &Store, chat: &str) -> Vec<Message> {
        s.window(ACCT, chat, None).unwrap().messages
    }

    #[test]
    fn whats_in_no_log_is_lacking() {
        let s = pc();
        let t = now() - 100 * DAY;
        let gone = Incoming { vanish: Some(60), ..text(SAM, SAM, "F", now(), "psst") };
        s.wa_receive(ACCT, &me(), &[text(SAM, SAM, "A", t, "a"), text(SAM, ME, "B", t, "b"), text(SAM, SAM, "C", t + 5, "c"), text(SAM, SAM, "D", t + 6, "d"), text(SAM, SAM, "E", now(), "just now"), gone]).unwrap();
        s.wa_unreadable(ACCT, &me(), &text(SAM, SAM, "U", t, ""), false).unwrap();
        assert_eq!(ids(&s), ["A", "B", "C", "D"], "not what just came, nor what can't be read");
        // The bridge has one of them, and something was done to another.
        let noted = [Noted { seq: 1, about: about(SAM, From::Them(SAM.into()), "C"), file: None }, Noted { seq: 2, about: about(SAM, From::Unsaid, "A").map(|a| About { itself: false, ..a }), file: None }];
        s.log_read(&log(), &Mark::default(), &noted).unwrap();
        assert_eq!(ids(&s), ["A", "B", "D"]);
        s.remove_message(ACCT, SAM, "D").unwrap();
        assert_eq!((ids(&s), s.wa_lacking(ACCT).unwrap()), (vec!["A".into(), "B".into()], (2, 0)));
    }

    #[test]
    fn what_one_pc_had_shows_on_another_as_it_was() {
        let (a, b) = (pc(), pc());
        let t = now() - 200 * DAY;
        a.wa_call(ACCT, &[Called { id: SAM.into(), saved: Some("Sam Old".into()), push: Some("sam".into()), number: None }], &[(KIM_LID.into(), KIM.into())]).unwrap();
        let vanishing = Incoming { vanish: Some(300 * 86_400), ..text(SAM, SAM, "V", t + 9, "for a while") };
        a.wa_receive(ACCT, &me(), &[text(SAM, SAM, "1", t, "first"), text(SAM, ME, "2", t, "second"), text(SAM, SAM, "3", t, "third"), vanishing, text(CREW, KIM_LID, "G", t, "hello all")]).unwrap();
        a.wa_group(ACCT, &me(), &Group { id: CREW.into(), subject: Some("Crew".into()), people: Some(vec![ME.into(), KIM.into()]), vanish: None }).unwrap();
        let t2 = peetmail_whatsapp::say::Target { chat: SAM.into(), id: "2".into(), author: ME.into(), mine: true };
        a.wa_receive(ACCT, &me(), &[peetmail_whatsapp::say::changed(&me(), &t2, Some(built!(wa::Message { conversation: Some("second, better".into()) })), t + 20), peetmail_whatsapp::say::reacted(&me(), &t2, "👍", (t + 30) * 1000)]).unwrap();
        // That group is in the log.
        a.log_read(&log(), &Mark::default(), &[Noted { seq: 1, about: about(CREW, From::Them(KIM.into()), "y"), file: None }]).unwrap();

        // The other knows a later name, and has something newer.
        b.wa_call(ACCT, &[Called { id: SAM.into(), saved: Some("Sam New".into()), push: None, number: None }], &[]).unwrap();
        b.wa_receive(ACCT, &me(), &[text(SAM, SAM, "9", now() - DAY, "newer")]).unwrap();
        let before = b.chat(ACCT, SAM).unwrap().unwrap();
        assert!(before.unread);
        let changed = b.wa_older(ACCT, &me(), &across(&a)).unwrap();
        assert_eq!(changed.len(), 2);

        let got = messages(&b, SAM);
        let was = messages(&a, SAM);
        let look = |m: &Message| (m.id.clone(), m.html.clone(), m.mine, m.edited, m.created_at.clone(), m.reactions.len());
        assert_eq!(got.iter().filter(|m| m.id != "9").map(look).collect::<Vec<_>>(), was.iter().map(look).collect::<Vec<_>>());
        assert!(got.iter().any(|m| m.id == "2" && m.edited && m.reactions.len() == 1));
        let after = b.chat(ACCT, SAM).unwrap().unwrap();
        assert_eq!((after.unread, after.preview.as_str(), after.done, after.title.as_str()), (true, "newer", false, "Sam New"));
        // One it didn't have yet is put away: it was all seen long ago.
        let crew = b.chat(ACCT, CREW).unwrap().unwrap();
        assert_eq!((crew.unread, crew.done, crew.title.as_str(), crew.members.len()), (false, true, "Crew", 1));
        assert_eq!(messages(&b, CREW)[0].from_id.as_deref(), Some(KIM));
        // Sam still hears that what's new was read, and nothing of what's old.
        let receipts: Vec<String> = b.unreceipted(ACCT, SAM).unwrap().0.into_iter().flat_map(|(_, ids)| ids).collect();
        assert_eq!(receipts, ["9"]);
        // Once is enough.
        b.wa_older(ACCT, &me(), &across(&a)).unwrap();
        assert_eq!(messages(&b, SAM).len(), got.len());
    }

    #[test]
    fn a_done_chat_stays_done() {
        let b = pc();
        let t = now() - 90 * DAY;
        b.wa_receive(ACCT, &me(), &[text(SAM, SAM, "1", t, "one")]).unwrap();
        b.set_done(ACCT, SAM, true).unwrap();
        b.wa_receive(ACCT, &me(), &[text(SAM, ME, "3", t + 300, "my answer")]).unwrap();
        assert!(b.chat(ACCT, SAM).unwrap().unwrap().done);
        // What came in between.
        let a = pc();
        a.wa_receive(ACCT, &me(), &[text(SAM, SAM, "2", t + 200, "two")]).unwrap();
        b.wa_older(ACCT, &me(), &across(&a)).unwrap();
        let c = b.chat(ACCT, SAM).unwrap().unwrap();
        assert!(c.done && !c.unread);
        assert_eq!(c.preview, "my answer");
    }

    #[test]
    fn what_was_taken_back_long_ago_stays_so() {
        let (a, b) = (pc(), pc());
        let t = now() - 300 * DAY;
        a.wa_receive(ACCT, &me(), &[text(SAM, SAM, "1", t, "oops"), text(SAM, SAM, "2", t, "fine")]).unwrap();
        // The bridge's log says so, and has no such message. Something later sweeps up what's old.
        let t1 = peetmail_whatsapp::say::Target { chat: SAM.into(), id: "1".into(), author: SAM.into(), mine: false };
        let gone = |target: &peetmail_whatsapp::say::Target, at: i64| Incoming { sender: SAM.into(), from_me: false, ..peetmail_whatsapp::say::changed(&me(), target, None, at) };
        b.wa_receive(ACCT, &me(), &[gone(&t1, t + 60)]).unwrap();
        b.wa_receive(ACCT, &me(), &[gone(&peetmail_whatsapp::say::Target { id: "other".into(), ..t1.clone() }, now())]).unwrap();
        b.wa_older(ACCT, &me(), &across(&a)).unwrap();
        let all = messages(&b, SAM);
        assert!(all.iter().any(|m| m.id == "1" && m.deleted && m.html.is_empty()) && all.iter().any(|m| m.id == "2" && !m.deleted));
    }

    #[test]
    fn a_chat_that_comes_in_parts_stays_out_of_the_way() {
        let (a, b) = (pc(), pc());
        let t = now() - 300 * DAY;
        let many: Vec<_> = (0..6).map(|i| text(SAM, SAM, &format!("{i}"), t, &format!("no {i}"))).collect();
        a.wa_receive(ACCT, &me(), &many).unwrap();
        for part in across(&a).chunks(4) {
            b.wa_older(ACCT, &me(), part).unwrap();
            let c = b.chat(ACCT, SAM).unwrap().unwrap();
            assert!(c.done && !c.unread);
        }
        let order = |s: &Store| messages(s, SAM).into_iter().map(|m| m.id).collect::<Vec<_>>();
        assert_eq!(order(&b), order(&a), "all of one second, in the order they were written");
        assert!(b.unreceipted(ACCT, SAM).unwrap().0.is_empty());
        // One that's muted here, and all that came for it is gone: it's muted when somebody writes.
        let c = pc();
        c.with(|c| set_up(c, ACCT, SAM, (true, None), None)).unwrap();
        c.wa_clear(ACCT, SAM, &Span { through: (t + 60) * 1000, with: vec![] }, false).unwrap();
        c.wa_older(ACCT, &me(), &across(&a)).unwrap();
        assert_eq!(c.chat(ACCT, SAM).unwrap(), None);
        c.wa_receive(ACCT, &me(), &[text(SAM, SAM, "new", now(), "hello")]).unwrap();
        assert!(c.chat(ACCT, SAM).unwrap().unwrap().muted);
    }

    #[test]
    fn what_was_deleted_on_the_other_stays_away() {
        let (a, b) = (pc(), pc());
        let t = now() - 100 * DAY;
        a.wa_receive(ACCT, &me(), &[text(SAM, SAM, "1", t, "one"), text(SAM, SAM, "2", t + 1, "two"), text(KIM, KIM, "3", t, "three")]).unwrap();
        b.wa_receive(ACCT, &me(), &[text(SAM, SAM, "2", t + 1, "two")]).unwrap();
        b.remove_message(ACCT, SAM, "2").unwrap();
        b.wa_clear(ACCT, KIM, &Span { through: (t + 60) * 1000, with: vec![] }, true).unwrap();
        b.wa_older(ACCT, &me(), &across(&a)).unwrap();
        assert_eq!(messages(&b, SAM).iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["1"]);
        assert_eq!(b.chat(ACCT, KIM).unwrap(), None, "nor is its chat back");
        // And it goes from the server.
        b.log_read(&log(), &Mark::default(), &[Noted { seq: 7, about: about(SAM, From::Them(SAM.into()), "2"), file: Some("f".into()) }]).unwrap();
        assert_eq!(b.gone_records(9).unwrap().iter().map(|g| g.seq).collect::<Vec<_>>(), [7]);
    }

    #[test]
    fn pictures_go_along_with_messages_that_stay() {
        let s = pc();
        let t = now() - 100 * DAY;
        s.wa_receive(ACCT, &me(), &[text(SAM, SAM, "1", t, "one"), text(CREW, KIM, "2", t, "two")]).unwrap();
        for (chat, id) in [(SAM, "1"), (CREW, "2"), (SAM, "nobody")] {
            s.with(|c| Ok(c.execute("INSERT INTO pictures (acct, url, kind, data, used) VALUES (?1, ?2, 'image/png', x'0102', 1)", params![ACCT, format!("whatsapp:{chat}/{id}")])?)).unwrap();
        }
        assert_eq!(s.wa_lacking(ACCT).unwrap(), (2, 2));
        let first = s.wa_lacking_picture(ACCT, "").unwrap().unwrap();
        assert_eq!((first.chat.as_str(), first.message.as_str(), first.kind.as_str(), first.data), (CREW, "2", "image/png", vec![1, 2]));
        let second = s.wa_lacking_picture(ACCT, &first.url).unwrap().unwrap();
        assert_eq!(second.chat, SAM);
        assert!(s.wa_lacking_picture(ACCT, &second.url).unwrap().is_none());
        s.save_bridge_picture(ACCT, SAM, "1", 0, &peetmail_bridge_protocol::file::StoredFile::new(2)).unwrap();
        assert_eq!(s.wa_lacking(ACCT).unwrap(), (2, 1));
    }

    #[test]
    fn an_upload_goes_on_where_it_was() {
        use peetmail_bridge_protocol::log::{Entry, Tail};
        let s = pc();
        let t = now() - 100 * DAY;
        s.wa_receive(ACCT, &me(), &[text(SAM, SAM, "1", t, "one"), text(SAM, SAM, "2", t + 1, "two")]).unwrap();
        assert_eq!(s.upload(ACCT).unwrap(), None);
        s.set_upload(ACCT, "adding", 2).unwrap();
        let zero = serde_json::to_value(Mark::default()).unwrap()["last"].clone();
        let tail = |waiting: Vec<Entry>| -> Tail { serde_json::from_value(json!({ "log": "mine", "at": { "seq": 1, "last": zero }, "waiting": waiting })).unwrap() };
        let waiting = tail(vec![Entry { seq: 1, removed: false, blob: "b".into() }]);
        assert!(s.upload_wrote(ACCT, &waiting, &[Noted { seq: 1, about: about(SAM, From::Them(SAM.into()), "1"), file: None }]).unwrap());
        // Until the server has it, it isn't there to be removed.
        s.remove_message(ACCT, SAM, "1").unwrap();
        assert!(s.gone_records(9).unwrap().is_empty());
        assert_eq!(s.upload(ACCT).unwrap().unwrap().tail, Some(waiting));
        s.upload_stored(ACCT, &tail(vec![])).unwrap();
        assert_eq!(s.gone_records(9).unwrap().len(), 1);
        assert_eq!((ids(&s), s.upload(ACCT).unwrap().unwrap().sent), (vec!["2".to_string()], 1));
        // The server was put back to an older copy. What's left there still goes with its message.
        let mine: LogId = serde_json::from_value(json!("mine")).unwrap();
        s.upload_wrote(ACCT, &tail(vec![]), &[Noted { seq: 2, about: about(SAM, From::Them(SAM.into()), "2"), file: None }]).unwrap();
        s.upload_stored(ACCT, &tail(vec![])).unwrap();
        assert!(ids(&s).is_empty());
        s.upload_lost(ACCT, &mine).unwrap();
        assert_eq!((ids(&s), s.gone_records(9).unwrap().len()), (vec!["2".to_string()], 1));
        let up = s.upload(ACCT).unwrap().unwrap();
        assert_eq!((up.tail, up.state.as_str(), up.sent), (None, "adding", 0));
        assert!(s.end_upload(ACCT).unwrap() && !s.end_upload(ACCT).unwrap());
        s.upload_finished(ACCT, "b1", &mine, &tail(vec![]).end().at, true).unwrap();
        assert_eq!(s.upload(ACCT).unwrap().unwrap().state, "done");
        assert_eq!(s.log_place(&mine).unwrap().unwrap().mark.seq, 1, "this PC has what's in it");
        assert_eq!(s.own_logs(ACCT).unwrap(), [(mine.clone(), 1)]);
        // Lost once it was finished, it's added again.
        s.upload_lost(ACCT, &mine).unwrap();
        assert!(s.own_logs(ACCT).unwrap().is_empty() && s.upload(ACCT).unwrap().unwrap().state == "adding");
        s.upload_finished(ACCT, "b1", &mine, &tail(vec![]).end().at, true).unwrap();
        // The latest of what the phone sent along counts, in whichever log.
        assert_eq!(s.history_at(ACCT).unwrap(), None);
        for (l, at) in [(&mine, 7), (&log(), 9), (&log(), 8)] {
            s.log_history(l, at).unwrap();
        }
        assert_eq!(s.history_at(ACCT).unwrap(), Some(9));
        s.forget_bridge().unwrap();
        assert_eq!(s.upload(ACCT).unwrap(), None);
    }
}
