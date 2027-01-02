//! Signal in `chat.db`. A message comes once, and only counts as received once it's here:
//! everything below can be told the same thing twice and keeps the first.

use rusqlite::{params, Connection, OptionalExtension};

use super::parse::{self, id_of, PICTURE};
use super::wire::{Changed, Edit, Group, Msg, Named, Past, Said, Target, Timer};
use crate::chat::content;
use crate::chat::kept::*;
use crate::chat::model::{Message, Person};
use crate::chat::names::{plain, token};
use crate::chat::store::{erase, search_text, Store};
use crate::error::{AppError, Result};

/// The account's name in the store. Not by its number, which can change.
pub fn acct_of(aci: &str) -> String {
    format!("signal:{}", aci.split('@').next().unwrap_or_default())
}

/// A message as answering, reacting to, changing or downloading from it needs it.
#[derive(Debug, Clone)]
pub struct Original {
    pub said: Said,
    pub from: String,
    pub mine: bool,
    pub at: i64,
}

/// The message these name, by the id it goes by here: an edit has a time of its own.
fn named(c: &Connection, acct: &str, from: &str, at: i64) -> Result<String> {
    let id = id_of(from, at);
    let first = c.prepare_cached("SELECT message_id FROM versions WHERE acct = ?1 AND id = ?2")?.query_row([acct, &id], |r| r.get(0)).optional()?;
    Ok(first.unwrap_or(id))
}

/// The time a message goes by at the moment: that of its last edit.
fn newest(c: &Connection, acct: &str, id: &str) -> Result<i64> {
    let mut q = c.prepare_cached("SELECT id FROM versions WHERE acct = ?1 AND message_id = ?2")?;
    let ids = q.query_map([acct, id], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids.iter().map(String::as_str).chain([id]).filter_map(parse::target).map(|t| t.1).max().unwrap_or_default())
}

/// Read on the phone, but not here yet: kept until it comes, with the changes that are.
fn read_early(c: &Connection, acct: &str, id: &str, at: i64) -> Result<()> {
    c.prepare_cached("INSERT OR IGNORE INTO early (acct, chat_id, message_id, sender, by_admin, revoke, raw, at) VALUES (?1, '', ?2, '', 0, 0, ?3, ?4)")?
        .execute(params![acct, id, at.to_string().into_bytes(), crate::chat::now() / 1000])?;
    Ok(())
}

/// Whether a message that has just come had been read already. If it disappears, its time has
/// been running since.
fn was_read(c: &Connection, acct: &str, id: &str) -> Result<bool> {
    let raw: Option<Vec<u8>> = c.prepare_cached("DELETE FROM early WHERE acct = ?1 AND chat_id = '' AND message_id = ?2 RETURNING raw")?.query_row([acct, id], |r| r.get(0)).optional()?;
    let Some(at) = raw.and_then(|r| String::from_utf8(r).ok()?.parse().ok()) else { return Ok(false) };
    run(c, acct, id, at)?;
    Ok(true)
}

/// Starts the time of a message that disappears, as of when it was read.
fn run(c: &Connection, acct: &str, id: &str, read_at: i64) -> Result<()> {
    c.prepare_cached("UPDATE messages SET expires_at = MAX(at, ?3) + lasts * 1000 WHERE acct = ?1 AND id = ?2 AND lasts IS NOT NULL AND expires_at IS NULL")?.execute(params![acct, id, read_at.min(crate::chat::now())])?;
    Ok(())
}

/// How long what's written in a group lasts, when nothing has said so yet.
fn time_if_unknown(c: &Connection, acct: &str, chat: &str, lasts: u32) -> Result<()> {
    c.prepare_cached("UPDATE chats SET vanish_secs = ?3 WHERE acct = ?1 AND id = ?2 AND vanish_secs IS NULL")?.execute(params![acct, chat, lasts])?;
    Ok(())
}

/// How long what's written in a chat lasts from now on. Signal's apps count the changes, and
/// go by the latest. False when that's how it was.
fn time(c: &Connection, acct: &str, chat: &str, t: Timer) -> Result<bool> {
    let n = c.prepare_cached("UPDATE chats SET vanish_secs = ?3, vanish_version = ?4 WHERE acct = ?1 AND id = ?2 AND COALESCE(vanish_version, 0) <= ?4 AND (COALESCE(vanish_secs, 0) <> ?3 OR COALESCE(vanish_version, 0) <> ?4)")?.execute(params![acct, chat, t.lasts, t.version])?;
    Ok(n > 0)
}

fn members(c: &Connection, acct: &str, me: &str, chat: &str, people: &[String]) -> Result<()> {
    let person = |id: &String| Person { name: token(id), id: Some(id.clone()), email: None, guest: false };
    let all = people.iter().filter(|p| *p != me).map(person).collect();
    change_chat(c, acct, chat, |c| c.members = all)
}

/// Puts one thing where it belongs. Returns its chat if that changed.
fn receive(c: &Connection, acct: &str, me: &str, m: &Msg) -> Result<Option<String>> {
    let (chat, from) = (canon(c, acct, &m.chat)?, canon(c, acct, &m.from)?);
    let (mine, id) = (from == me, id_of(&from, m.at));
    if let Some(said) = &m.said {
        let dies = Some(i64::from(said.lasts)).filter(|s| *s > 0).map(|s| s * 1000);
        // Mine run from when they're sent, others' from when they're read. The phone knows.
        let expires_at = dies.and_then(|d| if m.began > 0 { Some(m.began + d) } else { mine.then_some(m.at + d) });
        if expires_at.is_some_and(|at| at <= crate::chat::now()) || is_gone(c, acct, &chat, "", &id, m.at)? {
            note_gone(c, acct, &chat, "", &id)?;
            return Ok(None);
        }
        // It couldn't be read at first, and then nobody knows which chat it's in.
        let elsewhere: Vec<String> = c.prepare_cached("DELETE FROM messages WHERE acct = ?1 AND id = ?2 AND raw IS NULL AND chat_id <> ?3 RETURNING chat_id")?.query_map([acct, &id, &chat], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        for other in elsewhere {
            c.execute("DELETE FROM chats WHERE acct = ?1 AND id = ?2 AND NOT EXISTS (SELECT 1 FROM messages WHERE acct = ?1 AND chat_id = ?2)", [acct, &other])?;
            freshen(c, acct, &other)?;
        }
        list(c, acct, &chat, &chat)?;
        let content = parse::read(said, &format!("{PICTURE}{chat}/{id}"), me);
        let mut message = content::message(content, id.clone(), &from, mine, m.at);
        message.edited = m.edited;
        for q in &mut message.quotes {
            if let Some((who, at)) = parse::target(&q.message_id) {
                q.message_id = named(c, acct, &who, at)?;
            }
        }
        let raw = serde_json::to_vec(said)?;
        let lasts = Some(said.lasts).filter(|l| *l > 0 && expires_at.is_none());
        if !insert(c, acct, &Row { chat: &chat, message: &message, at: m.at, who: Some((&from, &m.from)), raw: Some(&raw), expires_at, lasts })? {
            // It's here, but it can have been changed while PeetMail wasn't there to see.
            let Some(last) = m.versions.iter().max().filter(|at| newest(c, acct, &id).is_ok_and(|n| **at > n)) else { return Ok(None) };
            let changed = amend(c, acct, me, &chat, &id, &from, false, Some((&Edit { at: m.at, new: said.clone() }, *last)))?;
            versions(c, acct, &from, m, &id)?;
            return Ok(matches!(changed, Amended::Yes).then_some(chat));
        }
        versions(c, acct, &from, m, &id)?;
        overtaken(c, acct, me, &chat, &id, &from)?;
        return Ok(Some(chat));
    }
    if let Some(e) = &m.edit {
        let of = named(c, acct, &m.from, e.at)?;
        return match amend(c, acct, me, &chat, &of, &from, false, Some((e, m.at)))? {
            Amended::Yes => {
                version(c, acct, &id, &of)?;
                // Something may have been waiting that names it by this edit.
                overtaken(c, acct, me, &chat, &of, &from)?;
                Ok(Some(chat))
            }
            Amended::No => Ok(None),
            Amended::NotHere => early(c, acct, &chat, &of, &from, m).map(|()| None),
        };
    }
    if let Some(d) = &m.delete {
        let any = d.admin && is_group(&chat);
        if !any && d.from != m.from {
            return Ok(None);
        }
        let of = named(c, acct, &d.from, d.at)?;
        return match amend(c, acct, me, &chat, &of, &from, any, None)? {
            Amended::Yes => Ok(Some(chat)),
            Amended::No => Ok(None),
            Amended::NotHere => early(c, acct, &chat, &of, &from, m).map(|()| None),
        };
    }
    if let Some(r) = &m.react {
        let of = named(c, acct, &r.from, r.at)?;
        react(c, acct, &chat, &of, &from, &if r.remove { String::new() } else { plain(&r.emoji) }, m.at)?;
        return Ok(Some(chat));
    }
    if m.gone {
        // The phone has it as deleted: so it is, whatever's here.
        let id = named(c, acct, &from, m.at)?;
        if matches!(amend(c, acct, me, &chat, &id, "", true, None)?, Amended::Yes) || is_gone(c, acct, &chat, "", &id, m.at)? {
            return Ok(Some(chat));
        }
        list(c, acct, &chat, &chat)?;
        let message = Message { deleted: true, ..content::message(content::Content::default(), id, &from, mine, m.at) };
        insert(c, acct, &Row { chat: &chat, message: &message, at: m.at, who: Some((&from, &m.from)), raw: Some(&[]), expires_at: None, lasts: None })?;
        return Ok(Some(chat));
    }
    if is_gone(c, acct, &chat, "", &id, m.at)? {
        return Ok(None);
    }
    let who = token(&from);
    let mut events = Vec::new();
    // In a group that's a change to the group, which not everybody may make.
    if let Some(t) = m.timer.filter(|_| !is_group(&chat)) {
        list(c, acct, &chat, &chat)?;
        if time(c, acct, &chat, t)? {
            events.push(format!("{who} {}", vanishing(t.lasts)));
        }
    }
    if let Some(g) = &m.group {
        list(c, acct, &chat, &chat)?;
        events.extend(regrouped(c, acct, me, &chat, &from, g)?);
    }
    match m.call.as_str() {
        "in" => events.push(format!("{who} called you")),
        "out" => events.push("You called".into()),
        "video" => events.push("You made a video call".into()),
        "group" => events.push(format!("{who} started a group call")),
        _ => {}
    }
    if events.is_empty() {
        return Ok(None);
    }
    list(c, acct, &chat, &chat)?;
    let new = happened(c, acct, &chat, &format!("event:{id}"), m.at, &from, events.join(", and "))?;
    Ok(new.then_some(chat))
}

/// What was done to a group, told and applied.
fn regrouped(c: &Connection, acct: &str, me: &str, chat: &str, by: &str, g: &Changed) -> Result<Vec<String>> {
    let who = token(by);
    let names = |all: &[String]| all.iter().map(|p| token(p)).collect::<Vec<_>>().join(", ");
    let mut events = Vec::new();
    if let Some(title) = &g.title {
        rename(c, acct, chat, title)?;
        events.push(format!("{who} renamed the group to {}", plain(title)));
    }
    if g.added == [by] {
        events.push(format!("{who} joined"));
    } else if !g.added.is_empty() {
        events.push(format!("{who} added {}", names(&g.added)));
    }
    if g.removed == [by] {
        events.push(format!("{who} left"));
    } else if !g.removed.is_empty() {
        events.push(format!("{who} removed {}", names(&g.removed)));
    }
    if let Some(lasts) = g.lasts {
        c.execute("UPDATE chats SET vanish_secs = ?3 WHERE acct = ?1 AND id = ?2", params![acct, chat, lasts])?;
        events.push(format!("{who} {}", vanishing(lasts)));
    }
    let mut now = Vec::new();
    change_chat(c, acct, chat, |c| now = c.members.iter().filter_map(|m| m.id.clone()).collect())?;
    now.retain(|p| !g.removed.contains(p));
    now.extend(g.added.iter().filter(|p| !now.contains(p)).cloned().collect::<Vec<_>>());
    members(c, acct, me, chat, &now)?;
    Ok(events)
}

/// A group is called what it's called, not what the people in it say of it: under its own id.
fn rename(c: &Connection, acct: &str, chat: &str, title: &str) -> Result<()> {
    call(c, acct, &Called { id: chat.into(), saved: Some(title.into()), ..Called::default() })
}

/// An edit's own time names the message too. What was waiting for one by that name is about
/// this one.
fn version(c: &Connection, acct: &str, id: &str, of: &str) -> Result<()> {
    if id == of {
        return Ok(());
    }
    c.prepare_cached("INSERT OR IGNORE INTO versions (acct, id, message_id) VALUES (?1, ?2, ?3)")?.execute([acct, id, of])?;
    // Of two changes by one person the deletion stays, or else the later.
    c.prepare_cached(
        "DELETE FROM early WHERE acct = ?1 AND message_id = ?2 AND EXISTS (SELECT 1 FROM early e WHERE e.acct = ?1 AND e.message_id = ?3
           AND e.chat_id = early.chat_id AND e.sender = early.sender AND (e.revoke, e.at) > (early.revoke, early.at))",
    )?
    .execute([acct, id, of])?;
    c.prepare_cached("UPDATE OR REPLACE early SET message_id = ?3 WHERE acct = ?1 AND message_id = ?2")?.execute([acct, id, of])?;
    let mut q = c.prepare_cached("DELETE FROM reactions WHERE acct = ?1 AND message_id = ?2 RETURNING chat_id, sender, emoji, at")?;
    let moved = q.query_map([acct, id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get(3)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for (chat, who, emoji, at) in moved {
        react(c, acct, &chat, of, &who, &emoji, at)?;
    }
    Ok(())
}

fn versions(c: &Connection, acct: &str, from: &str, m: &Msg, of: &str) -> Result<()> {
    m.versions.iter().try_for_each(|at| version(c, acct, &id_of(from, *at), of))
}

/// Keeps a change until its message comes: the history follows what's new.
fn early(c: &Connection, acct: &str, chat: &str, of: &str, from: &str, m: &Msg) -> Result<()> {
    c.prepare_cached(
        "INSERT INTO early (acct, chat_id, message_id, sender, by_admin, revoke, raw, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT DO UPDATE SET by_admin = excluded.by_admin, revoke = excluded.revoke, raw = excluded.raw, at = excluded.at
         WHERE NOT revoke AND (excluded.revoke OR excluded.at >= at)",
    )?
    .execute(params![acct, chat, of, from, m.delete.as_ref().is_some_and(|d| d.admin), m.delete.is_some(), serde_json::to_vec(m)?, m.at / 1000])?;
    Ok(())
}

/// Does to a message that has just come what was said about it before.
fn overtaken(c: &Connection, acct: &str, me: &str, chat: &str, id: &str, from: &str) -> Result<()> {
    // An edit that's done can bring up others, which named the message by it.
    while overtaken_once(c, acct, me, chat, id, from)? {}
    Ok(())
}

fn overtaken_once(c: &Connection, acct: &str, me: &str, chat: &str, id: &str, from: &str) -> Result<bool> {
    let mut q = c.prepare_cached("DELETE FROM early WHERE acct = ?1 AND chat_id = ?2 AND message_id = ?3 RETURNING sender, by_admin, raw, revoke")?;
    let mut changes = q.query_map([acct, chat, id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?, r.get::<_, Vec<u8>>(2)?, r.get::<_, bool>(3)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    changes.sort_by_key(|c| c.3);
    let any_left = !changes.is_empty();
    for (who, any, raw, _) in changes {
        let Ok(m) = serde_json::from_slice::<Msg>(&raw) else { continue };
        if any || who == from {
            amend(c, acct, me, chat, id, &who, any, m.edit.as_ref().map(|e| (e, m.at)))?;
            if m.edit.is_some() {
                version(c, acct, &id_of(&who, m.at), id)?;
            }
        }
    }
    Ok(any_left)
}

enum Amended {
    Yes,
    /// It isn't theirs to change, or it's deleted.
    No,
    /// Its message isn't here, or can't be read yet.
    NotHere,
}

/// Changes a message, or with no `edit` takes it back, for whoever wrote it, or for `any` of
/// them. An edit comes with its time: one from before the last changes nothing.
#[allow(clippy::too_many_arguments)]
fn amend(c: &Connection, acct: &str, me: &str, chat: &str, id: &str, from: &str, any: bool, edit: Option<(&Edit, i64)>) -> Result<Amended> {
    let found: Option<(String, Option<Vec<u8>>, Option<String>)> =
        c.prepare_cached("SELECT json, raw, sender FROM messages WHERE acct = ?1 AND chat_id = ?2 AND id = ?3")?.query_row([acct, chat, id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    let Some((json, raw, wrote)) = found else { return Ok(Amended::NotHere) };
    if !any && wrote.as_deref() != Some(from) {
        return Ok(Amended::No);
    }
    let mut old: Message = serde_json::from_str(&json)?;
    let Some((edit, at)) = edit else {
        (old.deleted, old.html, old.edit_text) = (true, String::new(), None);
        old.quotes.clear();
        old.attachments.clear();
        // An empty original, so a late copy of the message doesn't bring it back.
        c.execute("UPDATE messages SET json = ?4, text = '', raw = x'' WHERE acct = ?1 AND chat_id = ?2 AND id = ?3", params![acct, chat, id, serde_json::to_string(&old)?])?;
        drop_picture(c, acct, chat, id)?;
        return Ok(Amended::Yes);
    };
    let before: Said = match raw {
        None => return Ok(Amended::NotHere),
        Some(raw) if raw.is_empty() => return Ok(Amended::No),
        Some(raw) => serde_json::from_slice(&raw)?,
    };
    if at <= newest(c, acct, id)? {
        return Ok(Amended::Yes);
    }
    let mut new = edit.new.clone();
    // An edit is about the words. What it doesn't bring along stays.
    if new.files.is_empty() {
        new.files = before.files;
    }
    new.quote = new.quote.or(before.quote);
    let content = parse::read(&new, &format!("{PICTURE}{chat}/{id}"), me);
    old.edit_text = content.typed.filter(|_| old.mine && content.quotes.is_empty());
    (old.html, old.attachments, old.quotes, old.edited) = (content.html, content.attachments, content.quotes, true);
    c.execute("UPDATE messages SET json = ?4, text = ?5, raw = ?6 WHERE acct = ?1 AND chat_id = ?2 AND id = ?3", params![acct, chat, id, serde_json::to_string(&old)?, search_text(&old), serde_json::to_vec(&new)?])?;
    Ok(Amended::Yes)
}

/// How the phone left a chat: read or not, put away, muted.
fn settle(c: &Connection, acct: &str, chat: &str, p: &Past) -> Result<()> {
    freshen(c, acct, chat)?;
    let settled: bool = c.query_row("SELECT receipted_at IS NOT NULL FROM chats WHERE acct = ?1 AND id = ?2", [acct, chat], |r| r.get(0))?;
    if settled {
        // Known from before, and something came while the phone wasn't linked, or was read.
        mark_new(c, acct, chat, None)?;
        return mark_read(c, acct, chat);
    }
    let waiting: bool = c.query_row("SELECT COALESCE(theirs_at, 0) > COALESCE(read_at, 0) FROM chats WHERE acct = ?1 AND id = ?2", [acct, chat], |r| r.get(0))?;
    let waiting = waiting || p.unread;
    change_chat(c, acct, chat, |c| c.unread = waiting)?;
    let (muted, until) = muted_there(p);
    c.execute("UPDATE chats SET receipted_at = COALESCE(read_at, last_at), muted = ?3, muted_until = ?4 WHERE acct = ?1 AND id = ?2", params![acct, chat, muted, until])?;
    // Seen for the first time: read and answered, or read and old, isn't waiting for anything.
    c.execute(
        // Put away there doesn't go for what has come since.
        "UPDATE chats SET done_at = MIN(last_at, ?6) WHERE acct = ?1 AND id = ?2 AND (?3 OR (NOT ?5 AND (COALESCE(theirs_at, 0) < last_at OR last_at < ?4)))",
        params![acct, chat, p.archived, crate::chat::now() - SETTLED_MS, waiting, if p.archived && p.newest > 0 { p.newest } else { i64::MAX }],
    )?;
    Ok(())
}

/// "Always" is further off than anyone will be around for.
fn muted_there(p: &Past) -> (bool, Option<i64>) {
    let until = i64::try_from(p.muted_until).unwrap_or(i64::MAX);
    (until > crate::chat::now(), Some(until).filter(|t| *t > crate::chat::now() && *t < 100 * 365 * 86_400_000))
}

impl Store {
    /// The phone said yes. Returns the number the same account had before, if it was linked
    /// already: its messages are this one's now.
    pub fn sg_linked(&self, id: i64, aci: &str, pni: Option<&str>, number: &str) -> Result<Option<i64>> {
        let acct = acct_of(aci);
        self.with_care(|c| {
            let tx = c.transaction()?;
            let old = tx.query_row("SELECT id FROM links WHERE acct = ?1 AND id <> ?2", params![acct, id], |r| r.get(0)).optional()?;
            tx.execute("DELETE FROM links WHERE acct = ?1 AND id <> ?2", params![acct, id])?;
            // Given up in the meantime: nothing changes, and the old one stays.
            if tx.execute("UPDATE links SET acct = ?2, linked = 1, stopped = NULL, detail = NULL WHERE id = ?1", params![id, acct])? != 1 {
                return Err(AppError::Other("linking was cancelled".into()));
            }
            tx.execute("INSERT OR REPLACE INTO me (acct, id) VALUES (?1, ?2)", [&acct, aci])?;
            call(&tx, &acct, &Called { id: aci.into(), number: Some(number.into()), ..Called::default() })?;
            if let Some(pni) = pni {
                same_person(&tx, &acct, pni, aci)?;
            }
            tx.commit()?;
            Ok(old)
        })
    }

    pub fn sg_me(&self, acct: &str) -> Result<String> {
        Ok(self.my_id(acct)?.unwrap_or_default())
    }

    /// My number, to call the account by.
    pub fn sg_number(&self, acct: &str) -> Result<String> {
        self.with(|c| Ok(c.query_row("SELECT number FROM people WHERE acct = ?1 AND id = (SELECT id FROM me WHERE acct = ?1)", [acct], |r| r.get::<_, Option<String>>(0)).optional()?.flatten().unwrap_or_default()))
    }

    /// Something as it arrives, or as it was sent from here. Returns the chat if it changed.
    pub fn sg_receive(&self, acct: &str, me: &str, m: &Msg) -> Result<Option<String>> {
        self.with_care(|c| {
            let tx = begin(c, acct)?;
            let Some(chat) = receive(&tx, acct, me, m)? else {
                tx.commit()?;
                return Ok(None);
            };
            freshen(&tx, acct, &chat)?;
            match &m.said {
                Some(said) => {
                    let mine = m.from == me;
                    mark_new(&tx, acct, &chat, mine.then(|| id_of(&m.from, m.at)).as_deref())?;
                    if !is_group(&chat) {
                        time(&tx, acct, &chat, Timer { lasts: said.lasts, version: said.version })?;
                    } else if !mine || said.lasts > 0 {
                        // Until it's known what the group is like: an answer has to do the same.
                        time_if_unknown(&tx, acct, &chat, said.lasts)?;
                    }
                    if !mine && was_read(&tx, acct, &id_of(&canon(&tx, acct, &m.from)?, m.at))? {
                        tx.execute(
                            "UPDATE chats SET read_at = MAX(COALESCE(read_at, 0), ?3), receipted_at = CASE WHEN receipted_at IS NOT NULL THEN MAX(receipted_at, ?3) END WHERE acct = ?1 AND id = ?2",
                            params![acct, chat, m.at],
                        )?;
                        mark_read(&tx, acct, &chat)?;
                    }
                }
                None => mark_read(&tx, acct, &chat)?,
            }
            tx.commit()?;
            Ok(Some(chat))
        })
    }

    /// A chat out of the phone's history, or a part of one: the newest messages come first.
    pub fn sg_past(&self, acct: &str, me: &str, p: &Past) -> Result<Option<String>> {
        self.with_care(|c| {
            let tx = begin(c, acct)?;
            let chat = canon(&tx, acct, &p.chat)?;
            // Up to where it was read there: before the first that wasn't.
            let mut unread: Option<i64> = None;
            for m in &p.messages {
                receive(&tx, acct, me, m)?;
                if !was_read(&tx, acct, &id_of(&canon(&tx, acct, &m.from)?, m.at))? && m.unread {
                    unread = Some(unread.unwrap_or(i64::MAX).min(m.at - 1));
                }
                for r in &m.reactions {
                    react(&tx, acct, &chat, &named(&tx, acct, &m.from, m.at)?, &canon(&tx, acct, &r.from)?, &plain(&r.emoji), r.at)?;
                }
            }
            if let Some(g) = &p.group {
                rename(&tx, acct, &chat, &g.title)?;
            }
            // A group says it itself.
            let lasts = p.group.as_ref().map_or(p.timer.lasts, |g| g.lasts);
            let there: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM chats WHERE acct = ?1 AND id = ?2)", [acct, &chat], |r| r.get(0))?;
            if !there {
                // Most of what a phone lists has nothing in it. How it's set is for when there is.
                let (muted, until) = muted_there(p);
                if p.last && (muted || lasts > 0) {
                    set_up(&tx, acct, &chat, (muted, until), Some(lasts))?;
                }
                tx.commit()?;
                return Ok(None);
            }
            let newest = p.messages.iter().map(|m| m.at).max();
            tx.execute(
                "UPDATE chats SET read_at = CASE WHEN ?3 IS NOT NULL THEN MIN(COALESCE(read_at, ?3), ?3) ELSE COALESCE(read_at, ?4) END WHERE acct = ?1 AND id = ?2 AND receipted_at IS NULL",
                params![acct, chat, unread, newest],
            )?;
            // Known from before, it can have been read there since. With only unread ones in this
            // part, it's for the next to say.
            if p.last || unread.is_none_or(|u| p.messages.iter().any(|m| m.at <= u)) {
                tx.execute(
                    "UPDATE chats SET read_at = MAX(read_at, ?3), receipted_at = MAX(receipted_at, ?3) WHERE acct = ?1 AND id = ?2 AND receipted_at IS NOT NULL AND read_at IS NOT NULL AND ?3 IS NOT NULL",
                    params![acct, chat, unread.or(newest)],
                )?;
            }
            // From the first part on: it can be answered before the rest is here.
            if is_group(&chat) {
                tx.execute("UPDATE chats SET vanish_secs = ?3 WHERE acct = ?1 AND id = ?2 AND (vanish_secs IS NULL OR receipted_at IS NOT NULL)", params![acct, chat, lasts])?;
            } else {
                time(&tx, acct, &chat, p.timer)?;
            }
            if p.last {
                if let Some(g) = &p.group {
                    members(&tx, acct, me, &chat, &g.members)?;
                }
                settle(&tx, acct, &chat, p)?;
            } else {
                freshen(&tx, acct, &chat)?;
            }
            tx.commit()?;
            Ok(Some(chat))
        })
    }

    /// One that couldn't be read. It's asked for again; meanwhile something shows, in the chat
    /// with whoever sent it: it doesn't say whether it was in a group.
    pub fn sg_unreadable(&self, acct: &str, me: &str, t: &Target) -> Result<Option<String>> {
        self.with_care(|c| {
            let tx = begin(c, acct)?;
            let id = id_of(&t.from, t.at);
            let known: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM messages WHERE acct = ?1 AND id = ?2)", [acct, &id], |r| r.get(0))?;
            if known || t.from == me || is_gone(&tx, acct, &t.from, "", &id, t.at)? {
                return Ok(None);
            }
            list(&tx, acct, &t.from, &t.from)?;
            let content = content::Content::note("Waiting for this message. It can take a while; it's on your phone, here or in a group.");
            let message = content::message(content, id, &t.from, false, t.at);
            insert(&tx, acct, &Row { chat: &t.from, message: &message, at: t.at, who: Some((&t.from, &t.from)), raw: None, expires_at: None, lasts: None })?;
            freshen(&tx, acct, &t.from)?;
            mark_new(&tx, acct, &t.from, None)?;
            tx.commit()?;
            Ok(Some(t.from.clone()))
        })
    }

    pub fn sg_call(&self, acct: &str, people: &[Named]) -> Result<()> {
        self.with(|c| {
            let tx = begin(c, acct)?;
            for p in people {
                call(&tx, acct, &Called { id: p.id.clone(), saved: p.name.clone(), push: p.profile.clone(), number: p.number.clone() })?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// Two ids turn out to be one person's.
    pub fn sg_same(&self, acct: &str, pni: &str, aci: &str) -> Result<()> {
        self.with_care(|c| {
            let tx = begin(c, acct)?;
            same_person(&tx, acct, pni, aci)?;
            tx.commit()?;
            Ok(())
        })
    }

    /// What a group is like now.
    pub fn sg_group(&self, acct: &str, me: &str, g: &Group) -> Result<()> {
        self.with(|c| {
            let tx = begin(c, acct)?;
            rename(&tx, acct, &g.id, &g.title)?;
            members(&tx, acct, me, &g.id, &g.members)?;
            if tx.execute("UPDATE chats SET vanish_secs = ?3 WHERE acct = ?1 AND id = ?2", params![acct, g.id, g.lasts])? == 0 {
                // Nothing has been said in it yet.
                tx.execute("INSERT INTO set_up (acct, chat_id, vanish_secs) VALUES (?1, ?2, ?3) ON CONFLICT DO UPDATE SET vanish_secs = excluded.vanish_secs", params![acct, g.id, g.lasts])?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// Somebody has a new phone, or somebody else has their number. Only told where it matters.
    pub fn sg_new_keys(&self, acct: &str, who: &str, at: i64) -> Result<Option<String>> {
        self.with(|c| {
            let tx = begin(c, acct)?;
            let there: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM messages WHERE acct = ?1 AND chat_id = ?2)", [acct, who], |r| r.get(0))?;
            if !there || !happened(&tx, acct, who, &format!("event:keys:{at}"), at, who, format!("The safety number with {} has changed. They may have a new phone.", token(who)))? {
                return Ok(None);
            }
            freshen(&tx, acct, who)?;
            tx.commit()?;
            Ok(Some(who.into()))
        })
    }

    // ---------- done elsewhere ----------

    /// Read on the phone, `read_at`. Returns the chats they were in.
    pub fn sg_read(&self, acct: &str, messages: &[Target], read_at: i64) -> Result<Vec<String>> {
        self.with(|c| {
            let tx = begin(c, acct)?;
            let mut changed: Vec<String> = Vec::new();
            for t in messages {
                let id = named(&tx, acct, &t.from, t.at)?;
                let found: Option<(String, i64)> = tx.prepare_cached("SELECT chat_id, at FROM messages WHERE acct = ?1 AND id = ?2")?.query_row([acct, &id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
                let Some((chat, at)) = found else {
                    read_early(&tx, acct, &id, read_at)?;
                    continue;
                };
                run(&tx, acct, &id, read_at)?;
                tx.execute("UPDATE chats SET read_at = MAX(COALESCE(read_at, 0), ?3), receipted_at = MAX(COALESCE(receipted_at, 0), ?3) WHERE acct = ?1 AND id = ?2", params![acct, chat, at])?;
                mark_read(&tx, acct, &chat)?;
                if !changed.contains(&chat) {
                    changed.push(chat);
                }
            }
            tx.commit()?;
            Ok(changed)
        })
    }

    /// Messages deleted for me alone, on the phone.
    pub fn sg_removed(&self, acct: &str, chat: &str, messages: &[Target]) -> Result<String> {
        self.with(|c| {
            let tx = begin(c, acct)?;
            let chat = canon(&tx, acct, chat)?;
            for t in messages {
                let id = named(&tx, acct, &t.from, t.at)?;
                forget_messages(&tx, "acct = ?1 AND chat_id = ?2 AND id = ?3", params![acct, chat, id])?;
                tx.execute("INSERT OR IGNORE INTO removed (acct, chat_id, message_id) VALUES (?1, ?2, ?3)", [acct, &chat, &id])?;
            }
            freshen(&tx, acct, &chat)?;
            tx.commit()?;
            erase(c);
            Ok(chat)
        })
    }

    /// A chat emptied on the phone, or with `whole` deleted there, up to the last of these.
    /// What came after that stays: this is the only copy.
    pub fn sg_cleared(&self, acct: &str, chat: &str, last: &[Target], whole: bool) -> Result<String> {
        self.with(|c| {
            let tx = begin(c, acct)?;
            let chat = canon(&tx, acct, chat)?;
            // Never into the future, by a phone whose clock is ahead.
            let through = last.iter().map(|t| t.at).max().unwrap_or(0).min(crate::chat::now());
            forget_messages(&tx, "acct = ?1 AND chat_id = ?2 AND at <= ?3", params![acct, chat, through])?;
            tx.execute("INSERT INTO cleared (acct, chat_id, through) VALUES (?1, ?2, ?3) ON CONFLICT DO UPDATE SET through = MAX(through, excluded.through)", params![acct, chat, through])?;
            let left: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM messages WHERE acct = ?1 AND chat_id = ?2)", [acct, &chat], |r| r.get(0))?;
            if whole && !left {
                tx.execute("DELETE FROM chats WHERE acct = ?1 AND id = ?2", [acct, &chat])?;
                tx.execute("DELETE FROM drafts WHERE acct = ?1 AND chat_id = ?2", [acct, &chat])?;
            } else {
                freshen(&tx, acct, &chat)?;
            }
            tx.commit()?;
            erase(c);
            Ok(chat)
        })
    }

    // ---------- what goes out ----------

    pub fn sg_original(&self, acct: &str, chat: &str, id: &str) -> Result<Option<Original>> {
        self.with(|c| {
            let row = c
                .query_row("SELECT raw, sender, sender = (SELECT id FROM me WHERE acct = ?1), at FROM messages WHERE acct = ?1 AND chat_id = ?2 AND id = ?3 AND LENGTH(raw) > 0 AND sender IS NOT NULL", [acct, chat, id], |r| {
                    Ok((r.get::<_, Vec<u8>>(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .optional()?;
            let Some((raw, from, mine, at)) = row else { return Ok(None) };
            Ok(serde_json::from_slice(&raw).ok().map(|said| Original { said, from, mine, at }))
        })
    }

    /// The time a message goes by at the moment: that of its last edit, which is what the next
    /// change to it has to name.
    pub fn sg_latest(&self, acct: &str, id: &str) -> Result<i64> {
        self.with(|c| newest(c, acct, id))
    }

    /// Something I did in a group that didn't get to everybody.
    pub fn sg_missed(&self, acct: &str, me: &str, chat: &str, at: i64, text: String) -> Result<()> {
        self.with(|c| {
            let tx = begin(c, acct)?;
            happened(&tx, acct, chat, &format!("event:missed:{at}"), at, me, text)?;
            tx.commit()?;
            Ok(())
        })
    }

    /// How long what's written in a chat lasts, and since which change.
    pub fn sg_timer(&self, acct: &str, chat: &str) -> Result<Timer> {
        self.with(|c| {
            let found = c.query_row("SELECT vanish_secs, vanish_version FROM chats WHERE acct = ?1 AND id = ?2", [acct, chat], |r| Ok((r.get::<_, Option<u32>>(0)?, r.get::<_, Option<u32>>(1)?))).optional()?;
            let (lasts, version) = found.unwrap_or_default();
            Ok(Timer { lasts: lasts.unwrap_or(0), version: version.unwrap_or(0) })
        })
    }

    /// When something was put in the outbox: that's the time it's sent under, however often
    /// that's tried. To whoever has it already it's the same message.
    pub fn queued_at(&self, id: &str) -> Result<i64> {
        self.with(|c| Ok(c.query_row("SELECT at FROM outbox WHERE id = ?1", [id], |r| r.get(0))?))
    }

    /// People the phone has told us of whose name or number has these words.
    pub fn sg_people(&self, acct: &str, words: &str) -> Result<Vec<Person>> {
        let like = |w: &str| format!("%{}%", w.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let digits: String = words.chars().filter(char::is_ascii_digit).collect();
        self.with(|c| {
            let mut q = c.prepare_cached(
                "SELECT id, COALESCE(name, push_name, number), number, id = (SELECT id FROM me WHERE acct = ?1) FROM people p
                 WHERE acct = ?1 AND id NOT LIKE '%@group' AND NOT EXISTS (SELECT 1 FROM aliases WHERE acct = ?1 AND lid = p.id)
                   AND (name LIKE ?2 ESCAPE '\\' OR push_name LIKE ?2 ESCAPE '\\' OR (?3 <> '' AND number LIKE ?3) OR (id = (SELECT id FROM me WHERE acct = ?1) AND 'note to self' LIKE ?2 ESCAPE '\\'))
                 ORDER BY name IS NULL, COALESCE(name, push_name) COLLATE NOCASE LIMIT 20",
            )?;
            let number = if digits.len() >= 4 { like(&digits) } else { String::new() };
            let person = |r: &rusqlite::Row| {
                let me: bool = r.get::<_, Option<bool>>(3)?.unwrap_or(false);
                Ok(Person { id: Some(r.get(0)?), name: if me { "Note to Self".into() } else { r.get::<_, Option<String>>(1)?.unwrap_or_default() }, email: r.get(2)?, guest: false })
            };
            Ok(q.query_map(params![acct, like(words.trim()), number], person)?.collect::<rusqlite::Result<_>>()?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::wire::{File, Quoted, React, Reaction};
    use super::super::SERVICE;
    use super::*;
    use crate::chat::model::Chat;

    const ME: &str = "00000000-0000-4000-8000-000000000001@signal";
    const SAM: &str = "00000000-0000-4000-8000-000000000002@signal";
    const KIM: &str = "00000000-0000-4000-8000-000000000003@signal";
    const KIM_PNI: &str = "00000000-0000-4000-8000-00000000000a@pni";
    const CREW: &str = "abababababababababababababababababababababababababababababababab@group";
    const ACCT: &str = "signal:00000000-0000-4000-8000-000000000001";

    fn store() -> Store {
        let s = Store::beside(None);
        let id = s.new_link(SERVICE).unwrap();
        assert_eq!(s.sg_linked(id, ME, None, "+61400000001").unwrap(), None);
        s
    }
    fn now() -> i64 {
        crate::chat::now()
    }
    fn msg(chat: &str, from: &str, at: i64) -> Msg {
        Msg { chat: chat.into(), from: from.into(), at, ..Msg::default() }
    }
    fn says(chat: &str, from: &str, at: i64, text: &str) -> Msg {
        Msg { said: Some(Said { text: text.into(), ..Said::default() }), ..msg(chat, from, at) }
    }
    fn edits(chat: &str, from: &str, at: i64, of: i64, text: &str) -> Msg {
        Msg { edit: Some(Edit { at: of, new: Said { text: text.into(), ..Said::default() } }), ..msg(chat, from, at) }
    }
    fn deletes(chat: &str, from: &str, at: i64, whose: &str, of: i64, admin: bool) -> Msg {
        Msg { delete: Some(Target { from: whose.into(), at: of, admin }), ..msg(chat, from, at) }
    }
    fn reacts(chat: &str, from: &str, at: i64, whose: &str, of: i64, emoji: &str, remove: bool) -> Msg {
        Msg { react: Some(React { from: whose.into(), at: of, emoji: emoji.into(), remove }), ..msg(chat, from, at) }
    }
    fn get(s: &Store, all: &[Msg]) {
        for m in all {
            s.sg_receive(ACCT, ME, m).unwrap();
        }
    }
    fn shown(s: &Store, chat: &str) -> Vec<String> {
        s.window(ACCT, chat, None).unwrap().messages.into_iter().map(|m| m.event.unwrap_or(if m.deleted { "(deleted)".into() } else { m.html })).collect()
    }
    fn chat(s: &Store, id: &str) -> Chat {
        s.chat(ACCT, id).unwrap().unwrap()
    }
    fn reactions(s: &Store, chat: &str, id: &str) -> Vec<String> {
        s.message(ACCT, chat, id).unwrap().unwrap().reactions.into_iter().map(|r| format!("{} {}", r.emoji, r.names.join(","))).collect()
    }

    #[test]
    fn a_message_told_twice_is_there_once() {
        let s = store();
        let t = now();
        assert_eq!(s.sg_receive(ACCT, ME, &says(SAM, SAM, t, "hi")).unwrap().as_deref(), Some(SAM));
        assert_eq!(s.sg_receive(ACCT, ME, &says(SAM, SAM, t, "hi")).unwrap(), None);
        // The same moment, somebody else: another message.
        get(&s, &[says(CREW, SAM, t, "a"), says(CREW, KIM, t, "b")]);
        assert_eq!((shown(&s, SAM), shown(&s, CREW).len()), (vec!["hi".to_string()], 2));
        let c = chat(&s, SAM);
        assert_eq!((c.preview.as_str(), c.unread, c.done, c.title.as_str()), ("hi", true, false, "Someone on Signal"));
        // My own answer, from the phone, reads it.
        get(&s, &[says(SAM, ME, t + 1, "yes")]);
        assert!(!chat(&s, SAM).unread);
    }

    #[test]
    fn people_are_called_what_the_phone_calls_them() {
        let s = store();
        get(&s, &[says(SAM, SAM, now(), "hi"), says(ME, ME, now(), "buy milk")]);
        let named = |name: Option<&str>, profile: Option<&str>| Named { id: SAM.into(), name: name.map(Into::into), profile: profile.map(Into::into), number: Some("+61400000002".into()) };
        s.sg_call(ACCT, &[named(None, None)]).unwrap();
        assert_eq!(chat(&s, SAM).title, "+61400000002");
        s.sg_call(ACCT, &[named(None, Some("sammy"))]).unwrap();
        assert_eq!(chat(&s, SAM).title, "sammy");
        s.sg_call(ACCT, &[named(Some("Sam Carter"), Some("sammy2"))]).unwrap();
        assert_eq!(chat(&s, SAM).title, "Sam Carter");
        assert_eq!(chat(&s, ME).title, "Note to Self");
        let found = |q: &str| s.sg_people(ACCT, q).unwrap().into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!((found("carter"), found("0000002"), found("note")), (vec!["Sam Carter".to_string()], vec!["Sam Carter".to_string()], vec!["Note to Self".to_string()]));
        assert_eq!(s.sg_number(ACCT).unwrap(), "+61400000001");
    }

    #[test]
    fn an_edited_message_can_be_named_by_any_of_its_times() {
        let s = store();
        let t = now() - 1000;
        let id = id_of(SAM, t);
        get(&s, &[says(CREW, SAM, t, "one"), edits(CREW, SAM, t + 10, t, "two"), edits(CREW, SAM, t + 20, t + 10, "three")]);
        assert_eq!(shown(&s, CREW), ["three"]);
        assert!(s.message(ACCT, CREW, &id).unwrap().unwrap().edited);
        assert_eq!(s.sg_latest(ACCT, &id).unwrap(), t + 20);
        get(&s, &[reacts(CREW, KIM, t + 30, SAM, t + 20, "👍", false)]);
        assert_eq!(reactions(&s, CREW, &id), ["👍 Someone on Signal"]);
        let answer = Msg { said: Some(Said { text: "ok".into(), quote: Some(Quoted { from: SAM.into(), at: t + 20, text: "three".into(), ..Quoted::default() }), ..Said::default() }), ..msg(CREW, KIM, t + 40) };
        get(&s, &[answer]);
        assert_eq!(s.message(ACCT, CREW, &id_of(KIM, t + 40)).unwrap().unwrap().quotes[0].message_id, id);
        get(&s, &[deletes(CREW, SAM, t + 50, SAM, t + 20, false)]);
        assert_eq!(shown(&s, CREW), ["(deleted)", "ok"]);
        // A late copy of the original doesn't bring it back.
        get(&s, &[says(CREW, SAM, t, "one")]);
        assert_eq!(shown(&s, CREW), ["(deleted)", "ok"]);
        assert!(s.search(ACCT, "three", 5, None).unwrap().iter().all(|h| h.id != id));
    }

    #[test]
    fn nobody_can_change_what_somebody_else_said() {
        let s = store();
        let t = now() - 1000;
        get(&s, &[says(CREW, SAM, t, "mine")]);
        // Kim's edits are of Kim's messages, whatever time they name.
        get(&s, &[edits(CREW, KIM, t + 1, t, "changed"), deletes(CREW, KIM, t + 2, SAM, t, false), deletes(SAM, KIM, t + 3, SAM, t, true)]);
        assert_eq!(shown(&s, CREW), ["mine"]);
        get(&s, &[deletes(CREW, KIM, t + 4, SAM, t, true)]);
        assert_eq!(shown(&s, CREW), ["(deleted)"], "the program has made sure Kim runs the group");
    }

    #[test]
    fn what_overtakes_its_message_waits_for_it() {
        let s = store();
        let t = now() - 1000;
        get(&s, &[edits(SAM, SAM, t + 1, t, "new"), reacts(SAM, ME, t + 2, SAM, t, "🎉", false), deletes(SAM, SAM, t + 4, SAM, t + 3, false)]);
        assert!(s.chat(ACCT, SAM).unwrap().is_none());
        get(&s, &[says(SAM, SAM, t, "old"), says(SAM, SAM, t + 3, "never mind")]);
        assert_eq!(shown(&s, SAM), ["new", "(deleted)"]);
        assert_eq!(reactions(&s, SAM, &id_of(SAM, t)), ["🎉 You"]);
        assert_eq!(s.sg_latest(ACCT, &id_of(SAM, t)).unwrap(), t + 1);
    }

    #[test]
    fn a_reaction_is_one_per_person_and_can_be_taken_back() {
        let s = store();
        let t = now() - 1000;
        let id = id_of(SAM, t);
        get(&s, &[says(SAM, SAM, t, "hi"), reacts(SAM, SAM, t + 1, SAM, t, "👍", false), reacts(SAM, SAM, t + 3, SAM, t, "🎉", false), reacts(SAM, SAM, t + 2, SAM, t, "😮", false)]);
        assert_eq!(reactions(&s, SAM, &id), ["🎉 Someone on Signal"]);
        get(&s, &[reacts(SAM, SAM, t + 4, SAM, t, "🎉", true)]);
        assert!(reactions(&s, SAM, &id).is_empty());
    }

    #[test]
    fn what_disappears_starts_to_once_its_read() {
        let s = store();
        let t = now() - 10_000;
        let lasting = |from: &str, at: i64, lasts: u32, version: u32| Msg { said: Some(Said { text: "psst".into(), lasts, version, ..Said::default() }), ..msg(SAM, from, at) };
        get(&s, &[lasting(SAM, t, 5, 2)]);
        assert_eq!(s.sg_timer(ACCT, SAM).unwrap(), Timer { lasts: 5, version: 2 }, "and answers do the same");
        assert!(s.expire(now()).unwrap().is_empty(), "nobody has read it");
        s.set_unread(ACCT, SAM, false).unwrap();
        assert!(s.expire(now()).unwrap().is_empty());
        assert_eq!(s.expire(now() + 5001).unwrap(), [(ACCT.to_string(), SAM.to_string())]);
        assert!(shown(&s, SAM).is_empty());
        // Mine run from when they were sent: this one's time is up already.
        get(&s, &[lasting(ME, t, 5, 2)]);
        assert!(shown(&s, SAM).is_empty());
        // An older setting that comes late changes nothing.
        get(&s, &[Msg { timer: Some(Timer { lasts: 0, version: 1 }), ..msg(SAM, SAM, t + 1) }]);
        assert_eq!(s.sg_timer(ACCT, SAM).unwrap().lasts, 5);
        get(&s, &[Msg { timer: Some(Timer { lasts: 0, version: 3 }), ..msg(SAM, SAM, t + 2) }]);
        assert_eq!((s.sg_timer(ACCT, SAM).unwrap().lasts, shown(&s, SAM)), (0, vec!["Someone on Signal turned off disappearing messages".to_string()]));
    }

    fn past(messages: Vec<Msg>) -> Past {
        Past { chat: SAM.into(), messages, last: true, ..Past::default() }
    }

    #[test]
    fn the_history_comes_in_as_the_phone_left_it() {
        let s = store();
        let t = now() - 60_000;
        // The newest part first.
        let unread = |at: i64| Msg { unread: true, ..says(SAM, SAM, at, "new") };
        s.sg_past(ACCT, ME, &Past { last: false, ..past(vec![says(SAM, SAM, t + 3, "read"), unread(t + 4), unread(t + 5)]) }).unwrap();
        let old = Msg { edited: true, versions: vec![t + 1], reactions: vec![Reaction { from: ME.into(), emoji: "👍".into(), at: t + 1 }], ..says(SAM, SAM, t, "old") };
        s.sg_past(ACCT, ME, &Past { timer: Timer { lasts: 60, version: 4 }, muted_until: u64::MAX, ..past(vec![Msg { gone: true, ..msg(SAM, SAM, t - 100) }, old]) }).unwrap();
        assert_eq!(shown(&s, SAM), ["(deleted)", "old", "read", "new", "new"]);
        let c = chat(&s, SAM);
        assert!(c.unread && !c.done && c.muted);
        assert_eq!(c.read_at, Some(t + 3));
        assert_eq!(reactions(&s, SAM, &id_of(SAM, t)), ["👍 You"]);
        assert_eq!(s.sg_latest(ACCT, &id_of(SAM, t)).unwrap(), t + 1);
        assert_eq!(s.sg_timer(ACCT, SAM).unwrap(), Timer { lasts: 60, version: 4 });
        // Only what wasn't read there is told to have been read here.
        assert_eq!(s.unreceipted(ACCT, SAM).unwrap().0, [(SAM.to_string(), vec![id_of(SAM, t + 4), id_of(SAM, t + 5)])]);
        // Read there and answered: not in the inbox.
        s.sg_past(ACCT, ME, &Past { chat: KIM.into(), ..past(vec![says(KIM, KIM, t, "?"), says(KIM, ME, t + 1, "!")]) }).unwrap();
        let c = chat(&s, KIM);
        assert!(!c.unread && c.done);
        // Nothing in it: not listed.
        s.sg_past(ACCT, ME, &Past { chat: CREW.into(), ..past(vec![]) }).unwrap();
        assert!(s.chat(ACCT, CREW).unwrap().is_none());
    }

    #[test]
    fn whats_new_while_the_history_comes_stays_unread_and_on_top() {
        let s = store();
        let t = now() - 60_000;
        get(&s, &[says(SAM, SAM, t + 100, "live")]);
        s.sg_past(ACCT, ME, &past(vec![says(SAM, SAM, t, "old")])).unwrap();
        let c = chat(&s, SAM);
        assert_eq!((shown(&s, SAM), c.unread, c.done, c.preview.as_str()), (vec!["old".to_string(), "live".to_string()], true, false, "live"));
    }

    #[test]
    fn what_names_a_message_by_an_edit_that_waits_too_finds_it() {
        let s = store();
        let t = now() - 1000;
        // The original comes last, and everything else is about its edits.
        get(&s, &[deletes(SAM, SAM, t + 30, SAM, t + 10, false), edits(SAM, SAM, t + 10, t, "said too much")]);
        get(&s, &[edits(SAM, SAM, t + 11, t + 1, "two"), edits(SAM, SAM, t + 12, t + 11, "three"), reacts(SAM, ME, t + 13, SAM, t + 12, "👍", false)]);
        get(&s, &[says(SAM, SAM, t, "?"), says(SAM, SAM, t + 1, "one")]);
        assert_eq!(shown(&s, SAM), ["(deleted)", "three"]);
        assert_eq!(reactions(&s, SAM, &id_of(SAM, t + 1)), ["👍 You"]);
        // The original is here, and one that names an edit still comes before that.
        get(&s, &[says(SAM, SAM, t + 2, "a"), deletes(SAM, SAM, t + 40, SAM, t + 20, false), edits(SAM, SAM, t + 20, t + 2, "b")]);
        assert_eq!(shown(&s, SAM), ["(deleted)", "three", "(deleted)"]);
    }

    #[test]
    fn an_older_edit_doesnt_undo_a_newer_one() {
        let s = store();
        let t = now() - 1000;
        get(&s, &[says(SAM, SAM, t, "one"), edits(SAM, SAM, t + 20, t, "three"), edits(SAM, SAM, t + 10, t, "two")]);
        assert_eq!((shown(&s, SAM), s.sg_latest(ACCT, &id_of(SAM, t)).unwrap()), (vec!["three".to_string()], t + 20));
    }

    #[test]
    fn a_message_edited_here_and_in_the_history_is_one() {
        let s = store();
        let t = now() - 1000;
        let there = |versions: &[i64], text: &str| Msg { edited: true, versions: versions.to_vec(), ..says(SAM, SAM, t, text) };
        get(&s, &[says(SAM, SAM, t, "one"), edits(SAM, SAM, t + 10, t, "two")]);
        s.sg_past(ACCT, ME, &past(vec![there(&[t + 10], "two")])).unwrap();
        assert_eq!(shown(&s, SAM), ["two"]);
        // Changed again while this wasn't linked.
        s.sg_past(ACCT, ME, &past(vec![there(&[t + 20, t + 10], "three")])).unwrap();
        assert_eq!((shown(&s, SAM), s.sg_latest(ACCT, &id_of(SAM, t)).unwrap()), (vec!["three".to_string()], t + 20));
        s.sg_past(ACCT, ME, &past(vec![there(&[t + 10], "two")])).unwrap();
        assert_eq!(shown(&s, SAM), ["three"]);
        // Deleted there: it's named by its last change.
        s.sg_past(ACCT, ME, &past(vec![Msg { gone: true, ..msg(SAM, SAM, t + 20) }])).unwrap();
        assert_eq!(shown(&s, SAM), ["(deleted)"]);
    }

    #[test]
    fn what_was_read_on_the_phone_has_been_running_since() {
        let s = store();
        let t = now() - 60_000;
        let lasting = |at: i64| Msg { unread: true, said: Some(Said { text: "psst".into(), lasts: 30, ..Said::default() }), ..msg(SAM, SAM, at) };
        let read = |at: i64, when: i64| s.sg_read(ACCT, &[Target { from: SAM.into(), at, admin: false }], when).unwrap();
        get(&s, &[lasting(t)]);
        read(t, t + 100);
        s.expire(now()).unwrap();
        assert!(shown(&s, SAM).is_empty(), "its 30 seconds are over");
        // Read before it got here, live or from the history.
        read(t + 1, now() - 10_000);
        read(t + 2, now() - 10_000);
        get(&s, &[lasting(t + 1)]);
        assert!(!chat(&s, SAM).unread);
        s.sg_past(ACCT, ME, &past(vec![lasting(t + 2)])).unwrap();
        assert!(!chat(&s, SAM).unread);
        s.expire(now()).unwrap();
        assert_eq!(shown(&s, SAM).len(), 2);
        s.expire(now() + 21_000).unwrap();
        assert!(shown(&s, SAM).is_empty());
    }

    #[test]
    fn one_that_waited_to_be_sent_lasts_from_when_it_went() {
        let s = store();
        let t = now() - 60_000;
        let said = Said { text: "psst".into(), lasts: 30, ..Said::default() };
        get(&s, &[Msg { began: now(), said: Some(said), ..msg(SAM, ME, t) }]);
        assert_eq!(shown(&s, SAM), ["psst"]);
        s.expire(now() + 31_000).unwrap();
        assert_eq!((shown(&s, SAM).len(), chat(&s, SAM).preview.as_str()), (0, ""));
    }

    #[test]
    fn an_answer_that_was_begun_lets_go_of_what_disappeared() {
        let s = store();
        let t = now();
        get(&s, &[Msg { said: Some(Said { text: "psst".into(), lasts: 5, ..Said::default() }), ..msg(SAM, SAM, t) }]);
        s.set_draft(ACCT, SAM, Some(&serde_json::json!({ "text": "sure", "quote": { "messageId": id_of(SAM, t), "preview": "psst" } }))).unwrap();
        s.set_unread(ACCT, SAM, false).unwrap();
        s.expire(now()).unwrap();
        s.expire(now() + 6000).unwrap();
        let left = s.with(|c| Ok(c.query_row("SELECT json FROM drafts", [], |r| r.get::<_, String>(0))?)).unwrap();
        assert!(left.contains("sure") && !left.contains("psst"), "{left}");
    }

    #[test]
    fn an_answer_in_a_group_lasts_as_long_as_what_it_answers() {
        let s = store();
        let t = now() - 60_000;
        let group = |id: &str, lasts: u32| Group { id: id.into(), title: "Crew".into(), members: vec![ME.into(), SAM.into()], lasts };
        let lasting = |chat: &str, at: i64, lasts: u32| Msg { said: Some(Said { text: "psst".into(), lasts, ..Said::default() }), ..msg(chat, SAM, at) };
        let lasts = |chat: &str| s.sg_timer(ACCT, chat).unwrap().lasts;
        // Before anybody has said what the group is like.
        get(&s, &[lasting(CREW, t, 90)]);
        assert_eq!(lasts(CREW), 90);
        // Then it's the group that counts: anybody can write anything in a message.
        s.sg_group(ACCT, ME, &group(CREW, 60)).unwrap();
        get(&s, &[lasting(CREW, t + 1, 5), Msg { timer: Some(Timer { lasts: 0, version: 9 }), ..msg(CREW, SAM, t + 2) }]);
        assert_eq!((lasts(CREW), shown(&s, CREW).len()), (60, 2));
        // It was looked up before there was anything in it.
        let other = CREW.replace("ab", "cd");
        s.sg_group(ACCT, ME, &group(&other, 60)).unwrap();
        get(&s, &[says(&other, SAM, t, "hi")]);
        assert_eq!(lasts(&other), 60);
        // From the first part of its history on.
        let third = CREW.replace("ab", "ef");
        s.sg_past(ACCT, ME, &Past { chat: third.clone(), group: Some(group(&third, 60)), last: false, ..past(vec![says(&third, SAM, t, "hi")]) }).unwrap();
        assert_eq!(lasts(&third), 60);
    }

    #[test]
    fn what_comes_in_a_chat_thats_put_away_on_the_phone_brings_it_back() {
        let s = store();
        let t = now() - 60_000;
        get(&s, &[says(SAM, SAM, t + 100, "live")]);
        s.sg_past(ACCT, ME, &Past { archived: true, newest: t, ..past(vec![says(SAM, SAM, t, "old")]) }).unwrap();
        assert!(!chat(&s, SAM).done);
        s.sg_past(ACCT, ME, &Past { chat: KIM.into(), archived: true, newest: t, ..past(vec![says(KIM, KIM, t, "old")]) }).unwrap();
        assert!(chat(&s, KIM).done);
    }

    #[test]
    fn a_group_has_its_people_and_its_name() {
        let s = store();
        let t = now() - 1000;
        get(&s, &[says(CREW, SAM, t, "hi")]);
        assert_eq!(chat(&s, CREW).title, "Group");
        s.sg_group(ACCT, ME, &Group { id: CREW.into(), title: "Crew".into(), members: vec![ME.into(), SAM.into()], lasts: 0 }).unwrap();
        s.sg_call(ACCT, &[Named { id: SAM.into(), name: Some("Sam".into()), ..Named::default() }, Named { id: KIM.into(), name: Some("Kim".into()), ..Named::default() }]).unwrap();
        let c = chat(&s, CREW);
        assert_eq!((c.title.as_str(), c.kind.as_str(), c.members.len()), ("Crew", "group", 1));
        get(&s, &[Msg { group: Some(Changed { title: Some("Launch".into()), added: vec![KIM.into()], ..Changed::default() }), ..msg(CREW, SAM, t + 1) }]);
        get(&s, &[Msg { group: Some(Changed { removed: vec![SAM.into()], ..Changed::default() }), ..msg(CREW, SAM, t + 2) }]);
        assert_eq!(shown(&s, CREW)[1..], ["Sam renamed the group to Launch, and Sam added Kim", "Sam left"]);
        let c = chat(&s, CREW);
        assert_eq!((c.title.as_str(), c.members.iter().map(|m| m.name.as_str()).collect::<Vec<_>>()), ("Launch", vec!["Kim"]));
    }

    #[test]
    fn one_that_couldnt_be_read_makes_way_wherever_it_belongs() {
        let s = store();
        let t = now();
        let target = Target { from: SAM.into(), at: t, admin: false };
        assert!(s.sg_unreadable(ACCT, ME, &target).unwrap().is_some());
        assert!(shown(&s, SAM)[0].contains("Waiting"));
        assert!(s.sg_original(ACCT, SAM, &id_of(SAM, t)).unwrap().is_none());
        // It was in a group all along.
        get(&s, &[says(CREW, SAM, t, "here")]);
        assert_eq!(shown(&s, CREW), ["here"]);
        assert!(s.chat(ACCT, SAM).unwrap().is_none(), "no empty chat stays behind");
        assert!(s.sg_unreadable(ACCT, ME, &target).unwrap().is_none());
    }

    #[test]
    fn what_was_done_on_the_phone_doesnt_touch_what_came_after() {
        let s = store();
        let t = now() - 1000;
        get(&s, &[says(SAM, SAM, t, "1"), says(SAM, SAM, t + 1, "2"), says(SAM, SAM, t + 2, "3")]);
        let one = |at: i64| Target { from: SAM.into(), at, admin: false };
        assert_eq!(s.sg_read(ACCT, &[one(t + 1), one(t + 99)], t + 100).unwrap(), [SAM]);
        assert!(chat(&s, SAM).unread);
        s.sg_read(ACCT, &[one(t + 2)], t + 100).unwrap();
        assert!(!chat(&s, SAM).unread);
        s.sg_removed(ACCT, SAM, &[one(t + 2)]).unwrap();
        assert_eq!(shown(&s, SAM), ["1", "2"]);
        s.sg_cleared(ACCT, SAM, &[one(t)], true).unwrap();
        assert_eq!(shown(&s, SAM), ["2"], "it came after");
        // Neither comes back with the history.
        s.sg_past(ACCT, ME, &past(vec![says(SAM, SAM, t, "1"), says(SAM, SAM, t + 2, "3")])).unwrap();
        assert_eq!(shown(&s, SAM), ["2"]);
        s.sg_cleared(ACCT, SAM, &[one(t + 1)], true).unwrap();
        assert!(s.chat(ACCT, SAM).unwrap().is_none());
    }

    #[test]
    fn somebody_known_by_number_joins_the_account_they_turn_out_to_have() {
        let s = store();
        let t = now() - 1000;
        let picture = Said { files: vec![File { kind: "image".into(), pointer: "p".into(), ..File::default() }], ..Said::default() };
        get(&s, &[Msg { said: Some(picture), ..msg(KIM_PNI, ME, t) }]);
        s.save_hosted_picture(ACCT, &format!("signal:{KIM_PNI}/{}/0", id_of(ME, t)), (KIM_PNI, &id_of(ME, t)), "image/jpeg", b"x").unwrap();
        s.sg_same(ACCT, KIM_PNI, KIM).unwrap();
        get(&s, &[says(KIM, KIM, t + 1, "hi")]);
        assert!(s.chat(ACCT, KIM_PNI).unwrap().is_none());
        let url = format!("signal:{KIM}/{}/0", id_of(ME, t));
        assert_eq!(shown(&s, KIM), [format!(r#"<img data-hosted="{url}">"#), "hi".into()]);
        assert!(s.picture(ACCT, &url, t).unwrap().is_some());
        assert_eq!(s.chat_id_now(ACCT, KIM_PNI).unwrap(), KIM);
        // Its picture goes with it.
        get(&s, &[deletes(KIM, ME, t + 2, ME, t, false)]);
        assert!(s.picture(ACCT, &url, t).unwrap().is_none());
    }

    #[test]
    fn an_edit_of_the_words_keeps_the_picture() {
        let s = store();
        let t = now() - 1000;
        let said = Said { text: "old".into(), files: vec![File { kind: "image".into(), pointer: "p".into(), ..File::default() }], ..Said::default() };
        get(&s, &[Msg { said: Some(said), ..msg(SAM, SAM, t) }, edits(SAM, SAM, t + 1, t, "new")]);
        let html = shown(&s, SAM).remove(0);
        assert!(html.contains("<img") && html.ends_with("new"), "{html}");
        assert_eq!(s.sg_original(ACCT, SAM, &id_of(SAM, t)).unwrap().unwrap().said.files.len(), 1);
    }

    #[test]
    fn a_changed_safety_number_is_mentioned_where_theres_a_chat() {
        let s = store();
        assert_eq!(s.sg_new_keys(ACCT, SAM, now()).unwrap(), None);
        get(&s, &[says(SAM, SAM, now() - 5, "hi")]);
        assert!(s.sg_new_keys(ACCT, SAM, now()).unwrap().is_some());
        assert!(shown(&s, SAM)[1].contains("safety number"));
        assert!(chat(&s, SAM).unread, "it isn't something anybody said");
    }

    #[test]
    fn nothing_comes_in_for_an_account_thats_gone() {
        let s = store();
        get(&s, &[says(SAM, SAM, now(), "hi")]);
        let id = s.links(SERVICE).unwrap()[0].id;
        s.link_gone(id).unwrap();
        s.forget(ACCT).unwrap();
        assert!(s.sg_receive(ACCT, ME, &says(SAM, SAM, now(), "again")).is_err());
        assert!(s.sg_past(ACCT, ME, &past(vec![says(SAM, SAM, now(), "old")])).is_err());
        assert!(s.chats(ACCT).unwrap().is_empty());
    }

    #[test]
    fn linking_the_same_phone_again_carries_on() {
        let s = store();
        let t = now() - 1000;
        get(&s, &[says(SAM, SAM, t, "1")]);
        s.set_unread(ACCT, SAM, false).unwrap();
        s.receipted(ACCT, SAM, t).unwrap();
        let old = s.links(SERVICE).unwrap()[0].id;
        let new = s.new_link(SERVICE).unwrap();
        assert_eq!(s.sg_linked(new, ME, None, "+61400000001").unwrap(), Some(old));
        // What came while it wasn't linked is in the history, and new.
        s.sg_past(ACCT, ME, &past(vec![says(SAM, SAM, t, "1"), Msg { unread: true, ..says(SAM, SAM, t + 5, "2") }])).unwrap();
        assert_eq!((shown(&s, SAM).len(), chat(&s, SAM).unread), (2, true));
        // And read on the phone, the next time.
        s.sg_past(ACCT, ME, &past(vec![says(SAM, SAM, t + 5, "2"), says(SAM, SAM, t + 6, "3")])).unwrap();
        assert!(!chat(&s, SAM).unread && s.unreceipted(ACCT, SAM).unwrap().0.is_empty());
    }
}
