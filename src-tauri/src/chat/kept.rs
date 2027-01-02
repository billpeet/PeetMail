//! What's kept of services that hand a message over once: here it's the only copy. They have
//! their own ways to say things (whatsapp/db.rs, signal/db.rs); what's done with them is the
//! same.
//!
//! Such an account's name in the store starts with the service's, as in `whatsapp:…`, and so
//! does the address of a picture in one of its messages: `whatsapp:<chat>/<message>`.

use std::sync::atomic::{AtomicBool, Ordering};

use rusqlite::{params, Connection, OptionalExtension};

use super::content::{self, Content};
use super::model::{Chat, Message, Person};
use super::names::token;
use super::store::{search_text, Store};
use crate::error::Result;

/// What somebody is called.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Called {
    pub id: String,
    /// In the phone's contacts.
    pub saved: Option<String>,
    /// As they call themselves.
    pub push: Option<String>,
    /// Their phone number, for services that don't go by that.
    pub number: Option<String>,
}

/// What the addresses of an account's pictures start with.
fn pictures(acct: &str) -> String {
    format!("{}:", acct.split(':').next().unwrap_or_default())
}

/// The id somebody, or the chat with them, goes by now.
pub fn canon(c: &Connection, acct: &str, id: &str) -> Result<String> {
    let now = c.prepare_cached("SELECT pn FROM aliases WHERE acct = ?1 AND lid = ?2")?.query_row([acct, id], |r| r.get(0)).optional()?;
    Ok(now.unwrap_or_else(|| id.to_string()))
}

/// Somebody known by one id turns out to be who's known by another: what was kept under the
/// one goes to the other.
pub fn same_person(c: &Connection, acct: &str, lid: &str, pn: &str) -> Result<()> {
    let new = c.prepare_cached("INSERT INTO aliases (acct, lid, pn) VALUES (?1, ?2, ?3) ON CONFLICT DO UPDATE SET pn = excluded.pn WHERE pn <> excluded.pn")?.execute([acct, lid, pn])?;
    if new == 0 {
        return Ok(());
    }
    let pictures = pictures(acct);
    c.execute("UPDATE messages SET sender = ?3 WHERE acct = ?1 AND sender = ?2", [acct, lid, pn])?;
    c.execute("UPDATE OR REPLACE reactions SET sender = ?3 WHERE acct = ?1 AND sender = ?2", [acct, lid, pn])?;
    let known = |id: &str| -> Result<bool> { Ok(c.query_row("SELECT EXISTS (SELECT 1 FROM chats WHERE acct = ?1 AND id = ?2)", [acct, id], |r| r.get(0))?) };
    for table in ["gone", "bridge_records"] {
        c.execute(&format!("UPDATE OR IGNORE {table} SET sender = ?3 WHERE acct = ?1 AND sender = ?2"), [acct, lid, pn])?;
    }
    c.execute("UPDATE OR IGNORE early SET sender = ?3 WHERE acct = ?1 AND sender = ?2", [acct, lid, pn])?;
    // What's kept about a chat that isn't here yet moves as well.
    c.execute("INSERT INTO cleared (acct, chat_id, through) SELECT acct, ?3, through FROM cleared WHERE acct = ?1 AND chat_id = ?2 ON CONFLICT DO UPDATE SET through = MAX(through, excluded.through)", [acct, lid, pn])?;
    c.execute("DELETE FROM cleared WHERE acct = ?1 AND chat_id = ?2", [acct, lid])?;
    let listed = known(lid)?;
    // Both halves may have the same message; the one under the number stays.
    for table in ["early", "set_up", "removed", "messages", "reactions", "drafts", "opened", "gone", "bridge_records"] {
        c.execute(&format!("UPDATE OR IGNORE {table} SET chat_id = ?3 WHERE acct = ?1 AND chat_id = ?2"), [acct, lid, pn])?;
        c.execute(&format!("DELETE FROM {table} WHERE acct = ?1 AND chat_id = ?2"), [acct, lid])?;
    }
    // Where a chat bridge stored its pictures. That can be known before the chat is.
    let of_lid = "acct = ?1 AND substr(url, 1, length(?2)) = ?2";
    c.execute(&format!("UPDATE OR REPLACE bridge_pictures SET url = ?3 || substr(url, length(?2) + 1) WHERE {of_lid}"), [acct, &format!("{pictures}{lid}/"), &format!("{pictures}{pn}/")])?;
    if !listed {
        return Ok(());
    }
    c.execute("UPDATE outbox SET chat_id = ?3 WHERE acct = ?1 AND chat_id = ?2", [acct, lid, pn])?;
    c.execute(
        "UPDATE messages SET json = REPLACE(json, ?2, ?3) WHERE acct = ?1 AND chat_id = ?4 AND json LIKE '%data-hosted%'",
        [acct, &format!("{pictures}{lid}/"), &format!("{pictures}{pn}/"), pn],
    )?;
    c.execute(&format!("UPDATE OR IGNORE pictures SET url = ?3 || substr(url, length(?2) + 1) WHERE {of_lid}"), [acct, &format!("{pictures}{lid}/"), &format!("{pictures}{pn}/")])?;
    c.execute(&format!("DELETE FROM pictures WHERE {of_lid}"), [acct, &format!("{pictures}{lid}/")])?;
    if known(pn)? {
        // Unread in either is unread.
        let unread: bool = c.query_row("SELECT COALESCE(json ->> '$.unread', 0) FROM chats WHERE acct = ?1 AND id = ?2", [acct, lid], |r| r.get(0))?;
        c.execute("DELETE FROM chats WHERE acct = ?1 AND id = ?2", [acct, lid])?;
        if unread {
            change_chat(c, acct, pn, |chat| chat.unread = true)?;
        }
    } else {
        let person = one_on_one(pn);
        change_chat(c, acct, lid, |chat| (chat.id, chat.title, chat.members) = (person.id, person.title, person.members))?;
        c.execute("UPDATE chats SET id = ?3 WHERE acct = ?1 AND id = ?2", [acct, lid, pn])?;
    }
    freshen(c, acct, pn)
}

/// Keeps what somebody is called.
pub fn call(c: &Connection, acct: &str, who: &Called) -> Result<()> {
    let clean = |n: &Option<String>| n.as_deref().map(|n| crate::chat::names::plain(n).trim().to_string()).filter(|n| !n.is_empty());
    let (saved, push, number) = (clean(&who.saved), clean(&who.push), clean(&who.number));
    if saved.is_none() && push.is_none() && number.is_none() {
        return Ok(());
    }
    c.prepare_cached(
        "INSERT INTO people (acct, id, name, push_name, number) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT DO UPDATE SET name = COALESCE(excluded.name, name), push_name = COALESCE(excluded.push_name, push_name), number = COALESCE(excluded.number, number)",
    )?
    .execute(params![acct, canon(c, acct, &who.id)?, saved, push, number])?;
    Ok(())
}

/// Something that happened in a chat. `at` in milliseconds. False when it was here already.
pub fn happened(c: &Connection, acct: &str, chat: &str, id: &str, at: i64, who: &str, text: String) -> Result<bool> {
    let message = content::message(content::event(text), id.into(), who, false, at);
    insert(c, acct, &Row { chat, message: &message, at, who: None, raw: Some(&[]), expires_at: None, lasts: None })
}

/// A chat seen for the first time in the history starts out done when it's read and this old.
pub const SETTLED_MS: i64 = 7 * 86_400_000;

/// How long a change to a message that isn't here is kept, in case it comes. That it was taken back
/// is kept for good: another PC can still add it, by way of the chat bridge.
pub const EARLY_SECS: i64 = 30 * 86_400;

/// The most read receipts sent at once, for a chat nobody has opened in a long time.
pub const RECEIPTS: i64 = 100;

/// A linked account.
#[derive(Debug, Clone, PartialEq)]
pub struct Linked {
    pub id: i64,
    pub acct: String,
    pub linked: bool,
    /// Why PeetMail doesn't connect to it: a code, and words.
    pub stopped: Option<(String, String)>,
    /// It comes through this chat bridge, and `linked` is about that.
    pub bridge: Option<String>,
}

pub fn is_group(id: &str) -> bool {
    id.ends_with("@g.us") || id.ends_with("@group")
}

/// Starts on something for an account, unless that's gone: what was still coming in when the
/// user deleted its messages must not bring any back.
pub fn begin<'c>(c: &'c mut Connection, acct: &str) -> Result<rusqlite::Transaction<'c>> {
    let tx = c.transaction()?;
    let there: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM links WHERE acct = ?1)", [acct], |r| r.get(0))?;
    if there { Ok(tx) } else { Err(crate::error::AppError::Other("that account isn't here any more".into())) }
}

pub fn one_on_one(id: &str) -> Chat {
    let members = vec![Person { id: Some(id.into()), name: token(id), email: None, guest: false }];
    Chat {
        id: id.into(),
        kind: "oneOnOne".into(),
        title: token(id),
        members,
        tenant_id: None,
        preview: String::new(),
        preview_from: None,
        preview_mine: false,
        preview_event: false,
        last_at: content::iso(0),
        unread: false,
        done: false,
        wake_at: None,
        read_at: None,
        muted: false,
        web_url: None,
    }
}

/// Lists a chat that isn't yet. True when it wasn't.
pub fn list(c: &Connection, acct: &str, id: &str, address: &str) -> Result<bool> {
    let mut chat = one_on_one(id);
    if is_group(id) {
        (chat.kind, chat.members) = ("group".into(), vec![]);
    }
    let new = c.prepare_cached("INSERT OR IGNORE INTO chats (acct, id, json, last_at, complete) VALUES (?1, ?2, ?3, 0, 1)")?.execute(params![acct, id, serde_json::to_string(&chat)?])?;
    c.prepare_cached("UPDATE chats SET address = ?3 WHERE acct = ?1 AND id = ?2 AND address IS NOT ?3")?.execute([acct, id, address])?;
    if new > 0 {
        // The phone may have said how it's set before there was anything in it.
        c.execute("UPDATE chats SET (muted, muted_until, vanish_secs) = (SELECT muted, muted_until, vanish_secs FROM set_up WHERE acct = ?1 AND chat_id = ?2) WHERE acct = ?1 AND id = ?2 AND EXISTS (SELECT 1 FROM set_up WHERE acct = ?1 AND chat_id = ?2)", [acct, id])?;
        c.execute("DELETE FROM set_up WHERE acct = ?1 AND chat_id = ?2", [acct, id])?;
    }
    Ok(new > 0)
}

pub fn change_chat(c: &Connection, acct: &str, id: &str, change: impl FnOnce(&mut Chat)) -> Result<()> {
    let json: Option<String> = c.prepare_cached("SELECT json FROM chats WHERE acct = ?1 AND id = ?2")?.query_row([acct, id], |r| r.get(0)).optional()?;
    let Some(mut chat) = json.and_then(|j| serde_json::from_str::<Chat>(&j).ok()) else { return Ok(()) };
    change(&mut chat);
    c.prepare_cached("UPDATE chats SET json = ?3 WHERE acct = ?1 AND id = ?2")?.execute(params![acct, id, serde_json::to_string(&chat)?])?;
    Ok(())
}

/// Brings a chat's row in line with its messages: the last thing said, and when.
pub fn freshen(c: &Connection, acct: &str, id: &str) -> Result<()> {
    let last: Option<(String, i64)> =
        c.prepare_cached("SELECT json, at FROM messages WHERE acct = ?1 AND chat_id = ?2 ORDER BY at DESC, id DESC LIMIT 1")?.query_row([acct, id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let Some((json, at)) = last else { return change_chat(c, acct, id, |chat| chat.preview = String::new()) };
    let m: Message = serde_json::from_str(&json)?;
    change_chat(c, acct, id, |chat| {
        chat.preview = if m.deleted {
            "Message deleted".into()
        } else {
            content::summary(&Content { html: m.html, event: m.event.clone(), attachments: m.attachments, ..Content::default() })
        };
        chat.preview_event = m.event.is_some();
        chat.preview_mine = m.mine && !chat.preview_event;
        chat.preview_from = (!chat.preview_event).then_some(m.from_name);
        chat.last_at = m.created_at;
    })?;
    // `sender` is only there for something somebody said.
    c.prepare_cached(
        "UPDATE chats SET last_at = ?3, theirs_at = (SELECT MAX(at) FROM messages WHERE acct = ?1 AND chat_id = ?2 AND sender <> COALESCE((SELECT id FROM me WHERE acct = ?1), '')) WHERE acct = ?1 AND id = ?2",
    )?
    .execute(params![acct, id, at])?;
    Ok(())
}

pub struct Row<'a> {
    pub chat: &'a str,
    pub message: &'a Message,
    pub at: i64,
    /// Who said it, by number if we know it, and as WhatsApp addressed them. None for an event.
    pub who: Option<(&'a str, &'a str)>,
    /// None while it's still to come: something that can't be read yet.
    pub raw: Option<&'a [u8]>,
    pub expires_at: Option<i64>,
    /// Seconds it stays once it's been read; then `expires_at` is set.
    pub lasts: Option<u32>,
}

/// False when it was here already. One that's still to come makes way for the real thing, if
/// that's from the same person.
pub fn insert(c: &Connection, acct: &str, r: &Row) -> Result<bool> {
    let n = c
        .prepare_cached(
            "INSERT INTO messages (acct, chat_id, id, at, json, text, sender, author, raw, expires_at, lasts) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT DO UPDATE SET json = json_set(excluded.json, '$.createdAt', json ->> '$.createdAt'), text = excluded.text, author = excluded.author, raw = excluded.raw, expires_at = excluded.expires_at, lasts = excluded.lasts
             WHERE raw IS NULL AND sender = excluded.sender AND excluded.raw IS NOT NULL",
        )?
        .execute(params![acct, r.chat, r.message.id, r.at, serde_json::to_string(r.message)?, search_text(r.message), r.who.map(|w| w.0), r.who.map(|w| w.1), r.raw, r.expires_at, r.lasts])?;
    Ok(n > 0)
}

/// Messages have gone since this was last looked at. What a chat bridge has of them on the sync
/// server has to go as well.
pub static DROPPED: AtomicBool = AtomicBool::new(false);

/// A message is gone for good. What comes later about it has no place on the sync server either.
/// Also when this PC is linked itself, and could use the bridge later: it would come again.
/// `from`: whose it was.
pub fn note_gone(c: &Connection, acct: &str, chat: &str, from: &str, id: &str) -> Result<()> {
    // Signal's go by who sent them and when. One may not know which chat it was in.
    let (chat, from) = if acct.starts_with(super::signal::SERVICE) { ("", "") } else { (chat, from) };
    let new = c.prepare_cached("INSERT OR IGNORE INTO gone (acct, message_id, chat_id, sender) SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM links WHERE acct = ?1 AND bridge IS NOT NULL) OR EXISTS (SELECT 1 FROM bridge_logs WHERE acct = ?1)")?.execute([acct, id, chat, from])?;
    if new > 0 {
        DROPPED.store(true, Ordering::SeqCst);
    }
    Ok(())
}

/// Takes the pictures of messages that are gone along.
pub fn drop_picture(c: &Connection, acct: &str, chat: &str, id: &str) -> Result<()> {
    DROPPED.store(true, Ordering::SeqCst);
    // With more than one in a message, each has a number after another slash.
    c.prepare_cached("DELETE FROM pictures WHERE acct = ?1 AND (url = ?2 OR (url > ?2 || '/' AND url < ?2 || '0'))")?.execute([acct, &format!("{}{chat}/{id}", pictures(acct))])?;
    c.prepare_cached("DELETE FROM reactions WHERE acct = ?1 AND chat_id = ?2 AND message_id = ?3")?.execute([acct, chat, id])?;
    Ok(())
}

/// A message that was cleared or deleted on the phone, whichever got here first, or that
/// disappeared here and comes again from the chat bridge. `from`: whose it is, where others could
/// use the same id. `at` in milliseconds.
pub fn is_gone(c: &Connection, acct: &str, chat: &str, from: &str, id: &str, at: i64) -> Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM cleared WHERE acct = ?1 AND chat_id = ?2 AND through >= ?4) OR EXISTS (SELECT 1 FROM removed WHERE acct = ?1 AND chat_id = ?2 AND message_id = ?3) OR EXISTS (SELECT 1 FROM gone WHERE acct = ?1 AND message_id = ?3 AND chat_id IN ('', ?2) AND sender IN ('', ?5))";
    Ok(c.prepare_cached(sql)?.query_row(params![acct, chat, id, at, from], |r| r.get(0))?)
}

/// Unread no longer, when nothing's left that is.
pub fn mark_read(c: &Connection, acct: &str, chat: &str) -> Result<()> {
    let read: bool = c.query_row("SELECT COALESCE(theirs_at, 0) <= COALESCE(read_at, 0) FROM chats WHERE acct = ?1 AND id = ?2", [acct, chat], |r| r.get(0)).optional()?.unwrap_or(false);
    if read { change_chat(c, acct, chat, |c| c.unread = false) } else { Ok(()) }
}

pub fn vanishing(seconds: u32) -> String {
    let (n, unit) = match seconds {
        0 => return "turned off disappearing messages".into(),
        1..60 => (seconds, "second"),
        60..3600 => (seconds / 60, "minute"),
        3600..86_400 => (seconds / 3600, "hour"),
        _ => (seconds / 86_400, "day"),
    };
    let long = match (n, unit) {
        (1, "hour") => "an hour".into(),
        (1, _) => format!("a {unit}"),
        _ => format!("{n} {unit}s"),
    };
    format!("made new messages disappear after {long}")
}

/// `at` in milliseconds.
pub fn react(c: &Connection, acct: &str, chat: &str, id: &str, who: &str, emoji: &str, at: i64) -> Result<()> {
    // One taken back stays, empty, so an older one that comes late doesn't return. At the same
    // moment, taking it back came last.
    c.prepare_cached(
        "INSERT INTO reactions (acct, chat_id, message_id, sender, emoji, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT DO UPDATE SET emoji = excluded.emoji, at = excluded.at WHERE excluded.at > at OR (excluded.at = at AND (excluded.emoji = '' OR emoji <> ''))",
    )?
    .execute(params![acct, chat, id, who, emoji, at])?;
    Ok(())
}

/// Somebody else wrote: it's unread until it isn't. I wrote, here or on the phone: I've read
/// what came before, and nothing after.
pub fn mark_new(c: &Connection, acct: &str, chat: &str, mine: Option<&str>) -> Result<()> {
    if let Some(id) = mine {
        c.execute(
            "UPDATE chats SET read_at = MAX(COALESCE(read_at, 0), (SELECT at FROM messages WHERE acct = ?1 AND chat_id = ?2 AND id = ?3)) WHERE acct = ?1 AND id = ?2 AND EXISTS (SELECT 1 FROM messages WHERE acct = ?1 AND chat_id = ?2 AND id = ?3)",
            [acct, chat, id],
        )?;
        return mark_read(c, acct, chat);
    }
    let new: bool = c.query_row("SELECT COALESCE(theirs_at > COALESCE(read_at, 0), 0) FROM chats WHERE acct = ?1 AND id = ?2", [acct, chat], |r| r.get(0))?;
    if new { change_chat(c, acct, chat, |c| c.unread = true) } else { Ok(()) }
}

/// How a chat with nothing in it is set, kept for when there is.
pub fn set_up(c: &Connection, acct: &str, chat: &str, (muted, until): (bool, Option<i64>), vanish: Option<u32>) -> Result<()> {
    c.prepare_cached(
        "INSERT INTO set_up (acct, chat_id, muted, muted_until, vanish_secs) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT DO UPDATE SET muted = excluded.muted, muted_until = excluded.muted_until, vanish_secs = COALESCE(excluded.vanish_secs, vanish_secs)",
    )?
    .execute(params![acct, chat, muted, until, vanish])?;
    Ok(())
}

/// Messages of one person's: who, and their ids.
pub type ByAuthor = (String, Vec<String>);

pub fn forget_messages(c: &Connection, which: &str, p: impl rusqlite::Params + Clone) -> Result<()> {
    let gone: Vec<(String, String, String, Option<String>)> =
        c.prepare(&format!("DELETE FROM messages WHERE {which} RETURNING acct, chat_id, id, sender"))?.query_map(p, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
    for (acct, chat, id, from) in gone {
        drop_picture(c, &acct, &chat, &id)?;
        note_gone(c, &acct, &chat, from.as_deref().unwrap_or_default(), &id)?;
        // Its words are in an answer that was begun, too.
        c.prepare_cached("UPDATE drafts SET json = json_remove(json, '$.quote') WHERE acct = ?1 AND chat_id = ?2 AND json ->> '$.quote.messageId' = ?3")?.execute([&acct, &chat, &id])?;
    }
    Ok(())
}

impl Store {
    /// Every account a phone was linked to, linked still or not.
    pub fn links(&self, service: &str) -> Result<Vec<Linked>> {
        if self.unused() {
            return Ok(vec![]);
        }
        self.with(|c| {
            let mut q = c.prepare_cached("SELECT id, acct, linked, stopped, detail, bridge FROM links WHERE acct IS NOT NULL AND service = ?1 ORDER BY id")?;
            let row = |r: &rusqlite::Row| {
                let stopped: Option<String> = r.get(3)?;
                let detail: Option<String> = r.get(4)?;
                Ok(Linked { id: r.get(0)?, acct: r.get(1)?, linked: r.get(2)?, stopped: stopped.map(|s| (s, detail.unwrap_or_default())), bridge: r.get(5)? })
            };
            Ok(q.query_map([service], row)?.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn all_links(&self) -> Result<Vec<Linked>> {
        Ok([self.links("whatsapp")?, self.links("signal")?].concat())
    }

    pub fn link(&self, service: &str, id: i64) -> Result<Option<Linked>> {
        Ok(self.links(service)?.into_iter().find(|a| a.id == id))
    }

    /// Room for one about to be linked.
    pub fn new_link(&self, service: &str) -> Result<i64> {
        self.with(|c| {
            c.execute("INSERT INTO links (service) VALUES (?1)", [service])?;
            Ok(c.last_insert_rowid())
        })
    }

    /// Why it isn't connected to any more; `linked` says whether it could be again.
    pub fn link_stopped(&self, id: i64, linked: bool, why: Option<(&str, &str)>) -> Result<()> {
        self.with(|c| {
            c.execute("UPDATE links SET linked = ?2, stopped = ?3, detail = ?4, keys = CASE WHEN ?2 THEN keys END WHERE id = ?1", params![id, linked, why.map(|w| w.0), why.map(|w| w.1)])?;
            Ok(())
        })
    }

    pub fn link_gone(&self, id: i64) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM links WHERE id = ?1", [id])?;
            c.execute("DELETE FROM history_parts WHERE session = ?1", [id])?;
            Ok(())
        })
    }

    /// Links that were begun and never finished, now that nothing is. Changes to messages that
    /// never came go as well.
    pub fn abandoned_links(&self, service: &str) -> Result<Vec<i64>> {
        if self.unused() {
            return Ok(vec![]);
        }
        self.with(|c| c.execute("DELETE FROM early WHERE NOT revoke AND at < ?1", [crate::chat::now() / 1000 - EARLY_SECS]).map(|_| ()).map_err(Into::into))?;
        self.with(|c| Ok(c.prepare("DELETE FROM links WHERE acct IS NULL AND service = ?1 RETURNING id")?.query_map([service], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?))
    }

    pub fn link_keys(&self, id: i64) -> Result<Option<Vec<u8>>> {
        self.with(|c| Ok(c.query_row("SELECT keys FROM links WHERE id = ?1", [id], |r| r.get(0)).optional()?.flatten()))
    }

    pub fn save_link_keys(&self, id: i64, sealed: &[u8]) -> Result<()> {
        self.with_care(|c| {
            c.execute("UPDATE links SET keys = ?2 WHERE id = ?1", params![id, sealed])?;
            Ok(())
        })
    }

    /// The name a chat goes by here, whichever way WhatsApp addresses it.
    pub fn chat_id_now(&self, acct: &str, id: &str) -> Result<String> {
        self.with(|c| canon(c, acct, id))
    }

    /// A message deleted for me alone, on the phone.
    pub fn remove_message(&self, acct: &str, chat: &str, id: &str) -> Result<String> {
        self.with(|c| {
            let tx = begin(c, acct)?;
            let chat = canon(&tx, acct, chat)?;
            forget_messages(&tx, "acct = ?1 AND chat_id = ?2 AND id = ?3", params![acct, chat, id])?;
            tx.execute("INSERT OR IGNORE INTO removed (acct, chat_id, message_id) VALUES (?1, ?2, ?3)", [acct, &chat, id])?;
            freshen(&tx, acct, &chat)?;
            tx.commit()?;
            crate::chat::store::erase(c);
            Ok(chat)
        })
    }

    pub fn mute_until(&self, acct: &str, chat: &str, muting: (bool, Option<i64>)) -> Result<String> {
        self.with(|c| {
            let c = begin(c, acct)?;
            let chat = canon(&c, acct, chat)?;
            if c.execute("UPDATE chats SET muted = ?3, muted_until = ?4 WHERE acct = ?1 AND id = ?2", params![acct, chat, muting.0, muting.1])? == 0 {
                set_up(&c, acct, &chat, muting, None)?;
            }
            c.commit()?;
            Ok(chat)
        })
    }

    /// Lets go of the messages whose time is up. Returns the chats they were in.
    pub fn expire(&self, now: i64) -> Result<Vec<(String, String)>> {
        if self.unused() {
            return Ok(vec![]);
        }
        self.with(|c| {
            // For some the time runs from when they're read.
            c.prepare_cached("UPDATE messages SET expires_at = ?1 + lasts * 1000 WHERE lasts IS NOT NULL AND expires_at IS NULL AND at <= (SELECT read_at FROM chats WHERE acct = messages.acct AND id = messages.chat_id)")?.execute([now])?;
            let due = "expires_at <= ?1";
            let chats: Vec<(String, String)> =
                c.prepare_cached(&format!("SELECT DISTINCT acct, chat_id FROM messages WHERE {due}"))?.query_map([now], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            if chats.is_empty() {
                return Ok(chats);
            }
            let tx = c.transaction()?;
            forget_messages(&tx, due, [now])?;
            for (acct, chat) in &chats {
                freshen(&tx, acct, chat)?;
            }
            tx.commit()?;
            crate::chat::store::erase(c);
            Ok(chats)
        })
    }

    /// A file is about to be put in this folder, to open it.
    pub fn opened(&self, acct: &str, chat: &str, id: &str, dir: &str) -> Result<()> {
        self.with(|c| {
            c.execute("INSERT OR REPLACE INTO opened (dir, acct, chat_id, message_id) VALUES (?1, ?2, ?3, ?4)", [dir, acct, chat, id])?;
            Ok(())
        })
    }

    /// Folders with copies of files whose message is gone.
    pub fn leftovers(&self) -> Result<Vec<String>> {
        if self.unused() {
            return Ok(vec![]);
        }
        self.with(|c| {
            let sql = "SELECT dir FROM opened o WHERE NOT EXISTS (SELECT 1 FROM messages m WHERE m.acct = o.acct AND m.chat_id = o.chat_id AND m.id = o.message_id AND LENGTH(m.raw) > 0)";
            Ok(c.prepare_cached(sql)?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn tidied(&self, dir: &str) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM opened WHERE dir = ?1", [dir])?;
            Ok(())
        })
    }

    /// A picture that was fetched, unless its message has gone in the meantime.
    pub fn save_hosted_picture(&self, acct: &str, url: &str, (chat, id): (&str, &str), kind: &str, data: &[u8]) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT OR REPLACE INTO pictures (acct, url, kind, data, used) SELECT ?1, ?4, ?5, ?6, ?7 WHERE EXISTS (SELECT 1 FROM messages WHERE acct = ?1 AND chat_id = ?2 AND id = ?3 AND LENGTH(raw) > 0)",
                params![acct, chat, id, url, kind, data, crate::chat::now()],
            )?;
            Ok(())
        })
    }

    /// Messages the others should hear I've read, by who wrote them, and through when.
    pub fn unreceipted(&self, acct: &str, chat: &str) -> Result<(Vec<ByAuthor>, i64)> {
        self.with(|c| {
            let mut q = c.prepare_cached(
                "SELECT author, id, at FROM messages WHERE acct = ?1 AND chat_id = ?2 AND LENGTH(raw) > 0 AND author IS NOT NULL
                   AND sender <> (SELECT id FROM me WHERE acct = ?1) AND at > COALESCE((SELECT receipted_at FROM chats WHERE acct = ?1 AND id = ?2), 0)
                 ORDER BY at DESC LIMIT ?3",
            )?;
            let rows = q.query_map(params![acct, chat, RECEIPTS], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
            let through = rows.first().map_or(0, |r| r.2);
            let mut by: Vec<ByAuthor> = Vec::new();
            for (author, id, _) in rows.into_iter().rev() {
                match by.iter_mut().find(|(a, _)| *a == author) {
                    Some((_, ids)) => ids.push(id),
                    None => by.push((author, vec![id])),
                }
            }
            Ok((by, through))
        })
    }

    pub fn receipted(&self, acct: &str, chat: &str, through: i64) -> Result<()> {
        self.with(|c| {
            c.execute("UPDATE chats SET receipted_at = MAX(COALESCE(receipted_at, 0), ?3) WHERE acct = ?1 AND id = ?2", params![acct, chat, through])?;
            Ok(())
        })
    }

    /// My reaction, given here: it replaces the one there was, whatever the clocks say. `at`:
    /// when the service took it, in milliseconds.
    pub fn react_here(&self, acct: &str, chat: &str, id: &str, emoji: &str, at: Option<i64>) -> Result<()> {
        self.with(|c| {
            let c = begin(c, acct)?;
            let me: String = c.query_row("SELECT id FROM me WHERE acct = ?1", [acct], |r| r.get(0))?;
            c.execute("DELETE FROM reactions WHERE acct = ?1 AND chat_id = ?2 AND message_id = ?3 AND sender = ?4", [acct, chat, id, &me])?;
            react(&c, acct, chat, id, &me, emoji, at.unwrap_or_else(crate::chat::now))?;
            c.commit()?;
            Ok(())
        })
    }

    /// Lists a chat with somebody, at the top of the inbox.
    pub fn open_with(&self, acct: &str, person: &str) -> Result<String> {
        self.with(|c| {
            let tx = begin(c, acct)?;
            let id = canon(&tx, acct, person)?;
            if list(&tx, acct, &id, person)? {
                let now = crate::chat::now();
                change_chat(&tx, acct, &id, |c| c.last_at = content::iso(now))?;
                tx.execute("UPDATE chats SET last_at = ?3 WHERE acct = ?1 AND id = ?2", params![acct, id, now])?;
            }
            tx.commit()?;
            Ok(id)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::vanishing;

    #[test]
    fn how_long_messages_last_is_said_in_words() {
        for (seconds, long) in [(30, "30 seconds"), (60, "a minute"), (300, "5 minutes"), (3600, "an hour"), (28_800, "8 hours"), (86_400, "a day"), (604_800, "7 days")] {
            assert_eq!(vanishing(seconds), format!("made new messages disappear after {long}"));
        }
        assert_eq!(vanishing(0), "turned off disappearing messages");
    }
}
