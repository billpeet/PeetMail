//! WhatsApp in `chat.db`. A message comes once, and only counts as received once it's here:
//! everything below can be told the same thing twice and keeps the first.

use rusqlite::{params, Connection, OptionalExtension};
use whatsapp_rust::protobuf::Message as _;
use whatsapp_rust::wacore::proto_helpers::MessageExt;
use whatsapp_rust::waproto::whatsapp as wa;

use super::parse::{self, bare, Content, Me, Said};
use crate::chat::kept::{self, *};
use crate::chat::model::{Chat, Message, Person};
use crate::chat::names::token;
use crate::chat::store::{search_text, Store};
use crate::error::Result;

/// Messages stored at a time while the history comes in, so the window isn't kept waiting.
const BATCH: usize = 300;
/// How long a change to a message that isn't here is kept, in case it comes.
const EARLY_SECS: i64 = 30 * 86_400;

/// The account's name in the store, from the user's own number.
pub fn acct_of(pn: &str) -> String {
    format!("whatsapp:{}", pn.split('@').next().unwrap_or_default())
}

/// A message on its way in, from the phone's history, from somebody, or from here.
#[derive(Debug, Clone, Default)]
pub struct Incoming {
    /// As WhatsApp addressed them.
    pub chat: String,
    pub sender: String,
    pub from_me: bool,
    pub id: String,
    /// Seconds since 1970, which is all WhatsApp says.
    pub at: i64,
    /// What the sender calls themselves.
    pub push_name: Option<String>,
    pub message: wa::Message,
    /// Ids that turned out to be a number: (lid, pn).
    pub aliases: Vec<(String, String)>,
    /// It disappears after so many seconds.
    pub vanish: Option<u32>,
    /// WhatsApp says an administrator of the group is behind this.
    pub by_admin: bool,
}

/// What's known of a group.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Group {
    pub id: String,
    pub subject: Option<String>,
    /// Everyone in it, me included; None when that isn't known.
    pub people: Option<Vec<String>>,
    pub vanish: Option<u32>,
}

/// A message as answering, reacting to, changing or downloading it needs it.
#[derive(Debug, Clone)]
pub struct Original {
    pub message: wa::Message,
    /// As WhatsApp addressed the sender.
    pub author: String,
    pub mine: bool,
    pub at: i64,
}

/// The id somebody goes by here, whichever way WhatsApp addresses them.
fn canon(c: &Connection, acct: &str, id: &str) -> Result<String> {
    let id = bare(id).unwrap_or_else(|| id.to_string());
    if id.ends_with("@lid") { kept::canon(c, acct, &id) } else { Ok(id) }
}

/// A hidden id turned out to be a number.
fn learn(c: &Connection, acct: &str, lid: &str, pn: &str) -> Result<()> {
    let (Some(lid), Some(pn)) = (bare(lid), bare(pn)) else { return Ok(()) };
    if !lid.ends_with("@lid") || !pn.ends_with("@s.whatsapp.net") {
        return Ok(());
    }
    same_person(c, acct, &lid, &pn)
}

fn call(c: &Connection, acct: &str, who: &Called) -> Result<()> {
    let Some(id) = bare(&who.id) else { return Ok(()) };
    kept::call(c, acct, &Called { id, ..who.clone() })
}

fn happened(c: &Connection, acct: &str, chat: &str, id: &str, second: i64, who: &str, text: String) -> Result<bool> {
    if is_gone(c, acct, chat, id, second * 1000)? {
        return Ok(false);
    }
    kept::happened(c, acct, chat, id, moment(c, acct, chat, second)?, who, text)
}

/// A time within the second WhatsApp gives, after what's already there: messages come in the
/// order they were written, and have to stay in it.
fn moment(c: &Connection, acct: &str, chat: &str, second: i64) -> Result<i64> {
    let from = second * 1000;
    let last: Option<i64> = c.prepare_cached("SELECT MAX(at) FROM messages WHERE acct = ?1 AND chat_id = ?2 AND at BETWEEN ?3 AND ?3 + 998")?.query_row(params![acct, chat, from], |r| r.get(0))?;
    Ok(last.map_or(from, |l| l + 1))
}

/// Puts one message where it belongs. Returns its chat if that changed.
fn receive(c: &Connection, acct: &str, me: &Me, m: &Incoming) -> Result<Option<String>> {
    for (lid, pn) in &m.aliases {
        learn(c, acct, lid, pn)?;
    }
    let Some(address) = bare(&m.chat) else { return Ok(None) };
    let chat = canon(c, acct, &address)?;
    let author = bare(&m.sender).filter(|a| !m.from_me || me.is(a)).unwrap_or_else(|| if m.from_me { me.pn.clone() } else { m.sender.clone() });
    let sender = if m.from_me { me.pn.clone() } else { canon(c, acct, &author)? };
    if !m.from_me {
        call(c, acct, &Called { id: sender.clone(), saved: None, push: m.push_name.clone(), number: None })?;
    }
    let said = parse::read(&m.message, &format!("{chat}/{}", m.id), me);
    let vanish = m.vanish.or_else(|| m.message.get_ephemeral_expiration()).filter(|s| *s > 0);
    let expires_at = vanish.map(|s| (m.at + i64::from(s)) * 1000);
    let shows = matches!(said, Said::Content(_)) && expires_at.is_none_or(|at| at > crate::chat::now());
    // Something was shown in its place, and it turns out there's nothing to show.
    let waited = !shows && c.prepare_cached("DELETE FROM messages WHERE acct = ?1 AND chat_id = ?2 AND id = ?3 AND sender = ?4 AND raw IS NULL")?.execute([acct, &chat, &m.id, &sender])? > 0;
    let gone = waited.then(|| chat.clone());
    match said {
        Said::Nothing => return Ok(gone),
        Said::Content(content) => {
            if !shows || is_gone(c, acct, &chat, &m.id, m.at * 1000)? {
                return Ok(gone);
            }
            list(c, acct, &chat, &address)?;
            let at = moment(c, acct, &chat, m.at)?;
            let message = parse::message(*content, m.id.clone(), &sender, m.from_me, at);
            let raw = m.message.encode_to_vec();
            if !insert(c, acct, &Row { chat: &chat, message: &message, at, who: Some((&sender, &author)), raw: Some(&raw), expires_at, lasts: None })? {
                return Ok(None);
            }
            overtaken(c, acct, me, &chat, &m.id, &sender)?;
        }
        Said::Edit { ref id, .. } | Said::Revoke { ref id } => {
            let id = id.clone();
            let revoke = matches!(said, Said::Revoke { .. });
            // An administrator can remove what others in the group wrote.
            let any = m.by_admin && revoke && chat.ends_with("@g.us");
            match amend(c, acct, me, &chat, &sender, any, said)? {
                Amended::Yes => {}
                Amended::No => return Ok(gone),
                Amended::NotHere => {
                    c.execute("DELETE FROM early WHERE at < ?1", [crate::chat::now() / 1000 - EARLY_SECS])?;
                    c.prepare_cached(
                        "INSERT INTO early (acct, chat_id, message_id, sender, by_admin, revoke, raw, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                         ON CONFLICT DO UPDATE SET by_admin = excluded.by_admin, revoke = excluded.revoke, raw = excluded.raw, at = excluded.at
                         WHERE NOT revoke AND (excluded.revoke OR excluded.at >= at)",
                    )?
                    .execute(params![acct, chat, id, sender, any, revoke, m.message.encode_to_vec(), m.at])?;
                    return Ok(gone);
                }
            }
        }
        Said::React { id, emoji, at } => {
            react(c, acct, &chat, &id, &sender, &emoji, at.unwrap_or(m.at * 1000))?;
            return Ok(Some(chat));
        }
        Said::Vanish(seconds) => {
            list(c, acct, &chat, &address)?;
            c.execute("UPDATE chats SET vanish_secs = ?3 WHERE acct = ?1 AND id = ?2", params![acct, chat, seconds])?;
            let text = format!("{} {}", token(&sender), vanishing(seconds));
            happened(c, acct, &chat, &m.id, m.at, &sender, text)?;
        }
    }
    Ok(Some(chat))
}

enum Amended {
    Yes,
    /// It isn't theirs to change, or it's deleted.
    No,
    /// Its message isn't here, or can't be read yet.
    NotHere,
}

/// Changes or takes back a message, for whoever wrote it, or for `any` of them.
fn amend(c: &Connection, acct: &str, me: &Me, chat: &str, sender: &str, any: bool, said: Said) -> Result<Amended> {
    let (id, new) = match said {
        Said::Edit { id, message } => (id, Some(*message)),
        Said::Revoke { id } => (id, None),
        _ => return Ok(Amended::No),
    };
    let found: Option<(String, Option<Vec<u8>>, Option<String>)> =
        c.prepare_cached("SELECT json, raw, sender FROM messages WHERE acct = ?1 AND chat_id = ?2 AND id = ?3")?.query_row([acct, chat, &id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    let Some((json, raw, wrote)) = found else { return Ok(Amended::NotHere) };
    if !any && wrote.as_deref() != Some(sender) {
        return Ok(Amended::No);
    }
    let mut old: Message = serde_json::from_str(&json)?;
    let Some(new) = new else {
        (old.deleted, old.html, old.edit_text) = (true, String::new(), None);
        old.quotes.clear();
        old.attachments.clear();
        // An empty original, so a late copy of the message doesn't bring it back.
        c.execute("UPDATE messages SET json = ?4, text = '', raw = x'' WHERE acct = ?1 AND chat_id = ?2 AND id = ?3", params![acct, chat, id, serde_json::to_string(&old)?])?;
        drop_picture(c, acct, chat, &id)?;
        return Ok(Amended::Yes);
    };
    let raw = match raw {
        None => return Ok(Amended::NotHere),
        Some(raw) if raw.is_empty() => return Ok(Amended::No),
        Some(raw) => raw,
    };
    let new = edited(&raw, new);
    if let Said::Content(content) = parse::read(&new, &format!("{chat}/{id}"), me) {
        let quoted = !old.quotes.is_empty();
        (old.html, old.attachments, old.edited) = (content.html, content.attachments, true);
        old.edit_text = content.typed.filter(|_| old.mine && !quoted);
    }
    c.execute("UPDATE messages SET json = ?4, text = ?5, raw = ?6 WHERE acct = ?1 AND chat_id = ?2 AND id = ?3", params![acct, chat, id, serde_json::to_string(&old)?, search_text(&old), new.encode_to_vec()])?;
    Ok(Amended::Yes)
}

/// Does to a message that has just come what was said about it before.
fn overtaken(c: &Connection, acct: &str, me: &Me, chat: &str, id: &str, sender: &str) -> Result<()> {
    let mut q = c.prepare_cached("DELETE FROM early WHERE acct = ?1 AND chat_id = ?2 AND message_id = ?3 RETURNING sender, by_admin, raw, revoke")?;
    let mut changes = q.query_map([acct, chat, id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?, r.get::<_, Vec<u8>>(2)?, r.get::<_, bool>(3)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    changes.sort_by_key(|c| c.3);
    for (who, any, raw, _) in changes {
        let Ok(message) = wa::Message::decode_from_slice(&raw) else { continue };
        if any || who == sender {
            amend(c, acct, me, chat, &who, any, parse::read(&message, "", me))?;
        }
    }
    Ok(())
}

/// What an edited message is now. An edit of a caption may bring only the words: the picture
/// or file they go with stays.
fn edited(raw: &[u8], new: wa::Message) -> wa::Message {
    let Ok(old) = wa::Message::decode_from_slice(raw) else { return new };
    let mut old = old.into_base_message();
    let words = new.text_content().or(new.get_caption()).unwrap_or_default().to_string();
    if let Some(i) = old.image_message.as_option_mut() {
        i.caption = Some(words);
    } else if let Some(v) = old.video_message.as_option_mut() {
        v.caption = Some(words);
    } else if let Some(d) = old.document_message.as_option_mut() {
        d.caption = Some(words);
    } else {
        return new;
    }
    old
}

fn seconds(t: Option<u64>) -> i64 {
    t.and_then(|t| i64::try_from(t).ok()).unwrap_or(0)
}

/// A time from WhatsApp in milliseconds: some come in seconds.
pub fn ms(t: i64) -> i64 {
    if t > 100_000_000_000 { t } else { t.saturating_mul(1000) }
}

/// Whether a chat is muted, and when that ends by itself. "Always" comes as nothing, as less
/// than nothing, or as further off than anyone will be around for.
pub fn muting(muted: bool, until: Option<i64>) -> (bool, Option<i64>) {
    let until = until.filter(|t| *t > 0).map(ms).filter(|t| *t < 100 * 365 * 86_400_000);
    (muted && until.is_none_or(|t| t > crate::chat::now()), until.filter(|_| muted))
}

/// One message out of the phone's history.
fn past(c: &Connection, acct: &str, me: &Me, chat: &str, address: &str, w: &wa::WebMessageInfo) -> Result<()> {
    let Some(key) = w.key.as_option() else { return Ok(()) };
    let (Some(id), at) = (key.id.clone(), seconds(w.message_timestamp)) else { return Ok(()) };
    if at == 0 {
        return Ok(());
    }
    let from_me = key.from_me == Some(true);
    let sender = if from_me { me.pn.clone() } else { key.participant.clone().or(w.participant.clone()).filter(|p| !p.is_empty()).unwrap_or_else(|| address.to_string()) };
    if let Some(m) = w.message.as_option() {
        let left = w.ephemeral_start_timestamp.zip(w.ephemeral_duration).filter(|(_, d)| *d > 0);
        // Its time runs from when the phone says it does.
        let vanish = left.map(|(start, secs)| u32::try_from((seconds(Some(start)) - at).max(0)).unwrap_or(0).saturating_add(secs));
        // Protocol messages in here were dealt with by the phone.
        if matches!(parse::read(m, "", me), Said::Content(_)) {
            receive(c, acct, me, &Incoming { chat: address.into(), sender, from_me, id: id.clone(), at, push_name: w.push_name.clone(), message: m.clone(), vanish, ..Incoming::default() })?;
        }
    } else if let Some(content) = parse::stub(w, &canon(c, acct, &sender)?) {
        match content.event {
            Some(text) => drop(happened(c, acct, chat, &id, at, &canon(c, acct, &sender)?, text)?),
            None => {
                // The phone has it as deleted: so it is, whatever's here.
                if matches!(amend(c, acct, me, chat, "", true, Said::Revoke { id: id.clone() })?, Amended::Yes) {
                    return Ok(());
                }
                if is_gone(c, acct, chat, &id, at * 1000)? {
                    return Ok(());
                }
                let (who, at) = (canon(c, acct, &sender)?, moment(c, acct, chat, at)?);
                let message = Message { deleted: true, ..parse::message(content, id.clone(), &who, from_me, at) };
                insert(c, acct, &Row { chat, message: &message, at, who: Some((&who, &sender)), raw: Some(&[]), expires_at: None, lasts: None })?;
            }
        }
    }
    for r in &w.reactions {
        let Some(k) = r.key.as_option() else { continue };
        let who = if k.from_me == Some(true) { me.pn.clone() } else { k.participant.clone().filter(|p| !p.is_empty()).unwrap_or_else(|| address.to_string()) };
        if let Some(emoji) = r.text.as_deref().filter(|t| !t.is_empty()) {
            react(c, acct, chat, &id, &canon(c, acct, &who)?, &crate::chat::names::plain(emoji), r.sender_timestamp_ms.unwrap_or(0))?;
        }
    }
    Ok(())
}

fn muted_there(h: &wa::Conversation) -> (bool, Option<i64>) {
    let until = h.mute_end_time.map(|t| i64::try_from(t).unwrap_or(i64::MAX)).filter(|t| *t > 0);
    muting(until.is_some(), until)
}

/// How the phone left a chat: read or not, put away, muted.
fn settle(c: &Connection, acct: &str, chat: &str, new: bool, h: &wa::Conversation) -> Result<()> {
    freshen(c, acct, chat)?;
    let unread = h.unread_count.unwrap_or(0);
    // The last one that was read there: receipts for older ones have gone out already.
    let read: Option<i64> = c.query_row(
        "SELECT MIN(at) - 1 FROM (SELECT at FROM messages WHERE acct = ?1 AND chat_id = ?2 AND sender <> COALESCE((SELECT id FROM me WHERE acct = ?1), '') ORDER BY at DESC LIMIT ?3)",
        params![acct, chat, unread],
        |r| r.get(0),
    )?;
    c.execute("UPDATE chats SET receipted_at = COALESCE(receipted_at, ?3, last_at) WHERE acct = ?1 AND id = ?2", params![acct, chat, read])?;
    if let Some(v) = h.ephemeral_expiration {
        c.execute("UPDATE chats SET vanish_secs = ?3 WHERE acct = ?1 AND id = ?2", params![acct, chat, v])?;
    }
    if !new {
        // Known from before, and something came while the phone wasn't linked.
        return if unread > 0 { mark_new(c, acct, chat, None) } else { Ok(()) };
    }
    let waiting = unread > 0 || h.marked_as_unread == Some(true);
    change_chat(c, acct, chat, |c| c.unread = waiting)?;
    let (muted, until) = muted_there(h);
    c.execute("UPDATE chats SET muted = ?3, muted_until = ?6, read_at = CASE WHEN ?4 THEN ?5 ELSE last_at END WHERE acct = ?1 AND id = ?2", params![acct, chat, muted, waiting, read, until])?;
    // Seen for the first time: read and answered, or read and old, isn't waiting for anything.
    let answered = "COALESCE(theirs_at, 0) < last_at OR last_at < ?4";
    c.execute(
        &format!("UPDATE chats SET done_at = last_at WHERE acct = ?1 AND id = ?2 AND (?3 OR (NOT ?5 AND ({answered})))"),
        params![acct, chat, h.archived == Some(true), crate::chat::now() - SETTLED_MS, waiting],
    )?;
    Ok(())
}

/// How far something done on the phone goes. WhatsApp's times are whole seconds, so for the
/// last one it names the messages.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Span {
    /// Everything up to and with this, in milliseconds.
    pub through: i64,
    /// And these, from the second after.
    pub with: Vec<String>,
}

impl Span {
    /// The last of its messages that's here, or the time it goes to.
    fn end(&self, c: &Connection, acct: &str, chat: &str) -> Result<i64> {
        let mut end = self.through;
        for id in &self.with {
            let at: Option<i64> = c.query_row("SELECT at FROM messages WHERE acct = ?1 AND chat_id = ?2 AND id = ?3", [acct, chat, id], |r| r.get(0)).optional()?;
            end = end.max(at.unwrap_or(0));
        }
        Ok(end)
    }
}

/// How far a chat was read on the phone.
pub enum Read {
    These(Vec<String>),
    Until(Span),
}

/// What tells one part of the history from another: chat, sender and id of its announcement.
pub type PartKey = (String, String, String);

impl Store {
    // ---------- accounts ----------

    /// The phone said yes. Returns the number the same account had before, if it was linked
    /// already: its messages are this one's now.
    pub fn wa_linked(&self, id: i64, me: &Me) -> Result<Option<i64>> {
        let acct = acct_of(&me.pn);
        self.with_care(|c| {
            let tx = c.transaction()?;
            let old = tx.query_row("SELECT id FROM links WHERE acct = ?1 AND id <> ?2", params![acct, id], |r| r.get(0)).optional()?;
            tx.execute("DELETE FROM links WHERE acct = ?1 AND id <> ?2", params![acct, id])?;
            // Given up in the meantime: nothing changes, and the old one stays.
            if tx.execute("UPDATE links SET acct = ?2, linked = 1, stopped = NULL, detail = NULL WHERE id = ?1", params![id, acct])? != 1 {
                return Err(crate::error::AppError::Other("linking was cancelled".into()));
            }
            tx.execute("DELETE FROM history_parts WHERE session NOT IN (SELECT id FROM links)", [])?;
            tx.execute("INSERT OR REPLACE INTO me (acct, id) VALUES (?1, ?2)", [&acct, &me.pn])?;
            if let Some(lid) = &me.lid {
                learn(&tx, &acct, lid, &me.pn)?;
            }
            tx.commit()?;
            Ok(old)
        })
    }

    pub fn wa_me(&self, acct: &str) -> Result<Me> {
        self.with(|c| {
            let pn: String = c.query_row("SELECT id FROM me WHERE acct = ?1", [acct], |r| r.get(0)).optional()?.unwrap_or_default();
            let lid = c.query_row("SELECT lid FROM aliases WHERE acct = ?1 AND pn = ?2", [acct, &pn], |r| r.get(0)).optional()?;
            Ok(Me { pn, lid })
        })
    }

    // ---------- what comes in ----------

    /// Messages as they arrive, or as they were sent from here. All or none; returns the chats
    /// that changed.
    pub fn wa_receive(&self, acct: &str, me: &Me, batch: &[Incoming]) -> Result<Vec<String>> {
        self.with_care(|c| {
            let tx = begin(c, acct)?;
            let mut changed: Vec<String> = Vec::new();
            for m in batch {
                let Some(chat) = receive(&tx, acct, me, m)? else { continue };
                freshen(&tx, acct, &chat)?;
                if matches!(parse::read(&m.message, "", me), Said::Content(_)) {
                    mark_new(&tx, acct, &chat, m.from_me.then_some(m.id.as_str()))?;
                    // What's answered here goes the way the chat does.
                    if let Some(v) = m.vanish.or_else(|| m.message.get_ephemeral_expiration()).filter(|v| *v > 0) {
                        tx.execute("UPDATE chats SET vanish_secs = ?3 WHERE acct = ?1 AND id = ?2", params![acct, chat, v])?;
                    }
                } else {
                    mark_read(&tx, acct, &chat)?;
                }
                if !changed.contains(&chat) {
                    changed.push(chat);
                }
            }
            tx.commit()?;
            Ok(changed)
        })
    }

    /// A part of the phone's history. What's in it won't be sent again.
    pub fn wa_history(&self, acct: &str, me: &Me, h: &wa::HistorySync) -> Result<Vec<String>> {
        self.with_care(|c| {
            let tx = begin(c, acct)?;
            for m in &h.phone_number_to_lid_mappings {
                if let (Some(lid), Some(pn)) = (&m.lid_jid, &m.pn_jid) {
                    learn(&tx, acct, lid, pn)?;
                }
            }
            for p in &h.pushnames {
                // "-" is WhatsApp's for "no name".
                if let (Some(id), Some(name)) = (&p.id, p.pushname.as_deref().filter(|n| *n != "-")) {
                    call(&tx, acct, &Called { id: id.clone(), saved: None, push: Some(name.into()), number: None })?;
                }
            }
            tx.commit()?;
            Ok(())
        })?;
        let mut changed = Vec::new();
        for conv in &h.conversations {
            let Some(address) = bare(&conv.id).filter(|a| a.parse().is_ok_and(|j| parse::is_chat(&j))) else { continue };
            let mut messages: Vec<&wa::WebMessageInfo> = conv.messages.iter().filter_map(|m| m.message.as_option()).collect();
            // Newest first, as phones send them; within a second that order is all there is.
            messages.reverse();
            messages.sort_by_key(|m| m.message_timestamp);
            let chat = self.with_care(|c| {
                let tx = begin(c, acct)?;
                let pair = if address.ends_with("@lid") { conv.pn_jid.as_deref().map(|pn| (address.as_str(), pn)) } else { conv.lid_jid.as_deref().map(|lid| (lid, address.as_str())) };
                if let Some((lid, pn)) = pair {
                    learn(&tx, acct, lid, pn)?;
                }
                let name = conv.name.clone().or(conv.display_name.clone());
                call(&tx, acct, &Called { id: address.clone(), saved: name, push: None, number: None })?;
                let chat = canon(&tx, acct, &address)?;
                let listed: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM chats WHERE acct = ?1 AND id = ?2)", [acct, &chat], |r| r.get(0))?;
                let (muting, vanish) = (muted_there(conv), conv.ephemeral_expiration.filter(|v| *v > 0));
                if !listed && messages.is_empty() && (muting.0 || vanish.is_some()) {
                    set_up(&tx, acct, &chat, muting, vanish)?;
                }
                tx.commit()?;
                Ok(chat)
            })?;
            // Most of what a phone lists has nothing in it.
            if messages.is_empty() {
                continue;
            }
            let mut new = None;
            for part in messages.chunks(BATCH) {
                self.with_care(|c| {
                    let tx = begin(c, acct)?;
                    let listed = list(&tx, acct, &chat, &address)?;
                    new.get_or_insert(listed);
                    for m in part {
                        past(&tx, acct, me, &chat, &address, m)?;
                    }
                    freshen(&tx, acct, &chat)?;
                    tx.commit()?;
                    Ok(())
                })?;
            }
            self.with_care(|c| {
                let tx = begin(c, acct)?;
                if !conv.participant.is_empty() {
                    let people: Vec<String> = conv.participant.iter().map(|p| p.user_jid.clone()).collect();
                    members(&tx, acct, me, &chat, &people)?;
                }
                let empty: bool = tx.query_row("SELECT NOT EXISTS (SELECT 1 FROM messages WHERE acct = ?1 AND chat_id = ?2)", [acct, &chat], |r| r.get(0))?;
                if empty {
                    // For when there is something in it.
                    let vanish = conv.ephemeral_expiration.filter(|v| *v > 0);
                    if muted_there(conv).0 || vanish.is_some() {
                        set_up(&tx, acct, &chat, muted_there(conv), vanish)?;
                    }
                    tx.execute("DELETE FROM chats WHERE acct = ?1 AND id = ?2", [acct, &chat])?;
                } else {
                    settle(&tx, acct, &chat, new == Some(true), conv)?;
                }
                tx.commit()?;
                Ok(())
            })?;
            changed.push(chat);
        }
        Ok(changed)
    }

    /// One that couldn't be read. WhatsApp asks for it again; meanwhile something shows.
    pub fn wa_unreadable(&self, acct: &str, me: &Me, m: &Incoming, once: bool) -> Result<Option<String>> {
        self.with_care(|c| {
            let tx = begin(c, acct)?;
            let Some(address) = bare(&m.chat) else { return Ok(None) };
            let (chat, author) = (canon(&tx, acct, &address)?, if m.from_me { me.pn.clone() } else { bare(&m.sender).unwrap_or_else(|| m.sender.clone()) });
            let who = canon(&tx, acct, &author)?;
            if is_gone(&tx, acct, &chat, &m.id, m.at * 1000)? {
                return Ok(None);
            }
            list(&tx, acct, &chat, &address)?;
            let at = moment(&tx, acct, &chat, m.at)?;
            let content = if once { Content::note(parse::VIEW_ONCE) } else { Content::note("Waiting for this message. It can take a while; it's on your phone.") };
            let message = parse::message(content, m.id.clone(), &who, m.from_me, at);
            if !insert(&tx, acct, &Row { chat: &chat, message: &message, at, who: Some((&who, &author)), raw: None, expires_at: None, lasts: None })? {
                return Ok(None);
            }
            freshen(&tx, acct, &chat)?;
            mark_new(&tx, acct, &chat, m.from_me.then_some(m.id.as_str()))?;
            tx.commit()?;
            Ok(Some(chat))
        })
    }

    pub fn wa_call(&self, acct: &str, people: &[Called], aliases: &[(String, String)]) -> Result<()> {
        self.with(|c| {
            let tx = begin(c, acct)?;
            for (lid, pn) in aliases {
                learn(&tx, acct, lid, pn)?;
            }
            for p in people {
                call(&tx, acct, p)?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// What a group is now called and who's in it.
    pub fn wa_group(&self, acct: &str, me: &Me, g: &Group) -> Result<()> {
        self.with(|c| {
            let tx = begin(c, acct)?;
            call(&tx, acct, &Called { id: g.id.clone(), saved: g.subject.clone(), push: None, number: None })?;
            if let Some(people) = &g.people {
                members(&tx, acct, me, &g.id, people)?;
            }
            if let Some(v) = g.vanish {
                tx.execute("UPDATE chats SET vanish_secs = ?3 WHERE acct = ?1 AND id = ?2", params![acct, g.id, v])?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// Something that happened in a group that's listed. `text` can name people by token.
    pub fn wa_event(&self, acct: &str, chat: &str, id: &str, at: i64, who: &str, text: String) -> Result<bool> {
        self.with(|c| {
            let tx = begin(c, acct)?;
            let listed: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM chats WHERE acct = ?1 AND id = ?2)", [acct, chat], |r| r.get(0))?;
            let new = listed && happened(&tx, acct, chat, id, at, who, text)?;
            if new {
                freshen(&tx, acct, chat)?;
            }
            tx.commit()?;
            Ok(new)
        })
    }

    /// Groups PeetMail has messages from but doesn't know the name of.
    pub fn wa_nameless(&self, acct: &str) -> Result<Vec<String>> {
        self.with(|c| {
            let sql = "SELECT id FROM chats WHERE acct = ?1 AND id LIKE '%@g.us' AND id NOT IN (SELECT id FROM people WHERE acct = ?1 AND name IS NOT NULL)";
            Ok(c.prepare_cached(sql)?.query_map([acct], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
        })
    }

    // ---------- done elsewhere ----------

    /// Read on the phone, through the latest of these messages, or up to a time.
    pub fn wa_read(&self, acct: &str, chat: &str, read: &Read) -> Result<Option<String>> {
        self.with(|c| {
            let chat = canon(c, acct, chat)?;
            let through = match read {
                Read::Until(span) => span.end(c, acct, &chat)?,
                Read::These(ids) => Span { through: 0, with: ids.clone() }.end(c, acct, &chat)?,
            };
            if through == 0 {
                return Ok(None);
            }
            c.execute("UPDATE chats SET read_at = MAX(COALESCE(read_at, 0), ?3), receipted_at = MAX(COALESCE(receipted_at, 0), ?3) WHERE acct = ?1 AND id = ?2", params![acct, chat, through])?;
            mark_read(c, acct, &chat)?;
            Ok(Some(chat))
        })
    }

    /// A chat emptied on the phone, or with `whole` deleted there. What came after that stays:
    /// this is the only copy.
    pub fn wa_clear(&self, acct: &str, chat: &str, span: &Span, whole: bool) -> Result<String> {
        self.with(|c| {
            let tx = begin(c, acct)?;
            let chat = canon(&tx, acct, chat)?;
            // Never into the future, by a phone whose clock is ahead: what's still to come isn't cleared.
            let through = span.through.min(crate::chat::now());
            forget_messages(&tx, "acct = ?1 AND chat_id = ?2 AND at <= ?3", params![acct, chat, through])?;
            tx.execute("INSERT INTO cleared (acct, chat_id, through) VALUES (?1, ?2, ?3) ON CONFLICT DO UPDATE SET through = MAX(through, excluded.through)", params![acct, chat, through])?;
            for id in &span.with {
                forget_messages(&tx, "acct = ?1 AND chat_id = ?2 AND id = ?3", params![acct, chat, id])?;
                tx.execute("INSERT OR IGNORE INTO removed (acct, chat_id, message_id) VALUES (?1, ?2, ?3)", [acct, &chat, id])?;
            }
            let left: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM messages WHERE acct = ?1 AND chat_id = ?2)", [acct, &chat], |r| r.get(0))?;
            if whole && !left {
                tx.execute("DELETE FROM chats WHERE acct = ?1 AND id = ?2", [acct, &chat])?;
                tx.execute("DELETE FROM drafts WHERE acct = ?1 AND chat_id = ?2", [acct, &chat])?;
            } else {
                freshen(&tx, acct, &chat)?;
            }
            tx.commit()?;
            crate::chat::store::erase(c);
            Ok(chat)
        })
    }

    /// Put away on the phone, as it was then.
    pub fn wa_archived(&self, acct: &str, chat: &str, span: &Span) -> Result<String> {
        self.with(|c| {
            let chat = canon(c, acct, chat)?;
            let until = span.end(c, acct, &chat)?;
            c.execute("UPDATE chats SET done_at = ?3, wake_at = NULL, woke = 0 WHERE acct = ?1 AND id = ?2", params![acct, chat, until])?;
            Ok(chat)
        })
    }

    /// People who came into a group or left it.
    pub fn wa_members(&self, acct: &str, me: &Me, chat: &str, came: &[String], left: &[String]) -> Result<()> {
        self.with(|c| {
            let tx = begin(c, acct)?;
            let json: Option<String> = tx.query_row("SELECT json FROM chats WHERE acct = ?1 AND id = ?2", [acct, chat], |r| r.get(0)).optional()?;
            let Some(now) = json.and_then(|j| serde_json::from_str::<Chat>(&j).ok()) else { return Ok(()) };
            let left = left.iter().map(|p| canon(&tx, acct, p)).collect::<Result<Vec<_>>>()?;
            let mut people: Vec<String> = now.members.into_iter().filter_map(|m| m.id).filter(|p| !left.contains(p)).collect();
            for p in came {
                let p = canon(&tx, acct, p)?;
                if !people.contains(&p) {
                    people.push(p);
                }
            }
            members(&tx, acct, me, chat, &people)?;
            tx.commit()?;
            Ok(())
        })
    }

    // ---------- parts of the history on their way ----------

    pub fn wa_part(&self, session: i64, k: &PartKey, data: &[u8]) -> Result<()> {
        self.with_care(|c| {
            c.execute("INSERT OR IGNORE INTO history_parts (session, chat, sender, id, data) SELECT ?1, ?2, ?3, ?4, ?5 WHERE EXISTS (SELECT 1 FROM links WHERE id = ?1)", params![session, k.0, k.1, k.2, data])?;
            // Saying yes means it's kept: not for a session that's gone, or another part by that name.
            let kept: bool = c.query_row("SELECT EXISTS (SELECT 1 FROM history_parts WHERE session = ?1 AND chat = ?2 AND sender = ?3 AND id = ?4 AND data = ?5)", params![session, k.0, k.1, k.2, data], |r| r.get(0))?;
            if kept { Ok(()) } else { Err(crate::error::AppError::Other("that part of the history can't be kept".into())) }
        })
    }

    pub fn wa_part_done(&self, session: i64, k: &PartKey) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM history_parts WHERE session = ?1 AND chat = ?2 AND sender = ?3 AND id = ?4", params![session, k.0, k.1, k.2])?;
            Ok(())
        })
    }

    /// Those that never got in, to try again.
    pub fn wa_parts(&self, session: i64) -> Result<Vec<(PartKey, Vec<u8>)>> {
        self.with(|c| {
            let mut q = c.prepare("SELECT chat, sender, id, data FROM history_parts WHERE session = ?1 ORDER BY rowid")?;
            let rows = q.query_map([session], |r| Ok(((r.get(0)?, r.get(1)?, r.get(2)?), r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
            Ok(rows)
        })
    }

    /// One is about to be tried again. False when that's been done often enough: what's wrong
    /// is the part, and it's given up. Counted first, in case it's what brings PeetMail down.
    pub fn wa_part_tried(&self, session: i64, k: &PartKey) -> Result<bool> {
        self.with(|c| {
            let key = params![session, k.0, k.1, k.2];
            c.execute("UPDATE history_parts SET tries = tries + 1 WHERE session = ?1 AND chat = ?2 AND sender = ?3 AND id = ?4", key)?;
            Ok(c.execute("DELETE FROM history_parts WHERE session = ?1 AND chat = ?2 AND sender = ?3 AND id = ?4 AND tries > 10", key)? == 0)
        })
    }

    // ---------- files ----------

    // ---------- what goes out ----------

    pub fn wa_original(&self, acct: &str, chat: &str, id: &str) -> Result<Option<Original>> {
        self.with(|c| {
            let row = c
                .query_row("SELECT raw, author, sender = (SELECT id FROM me WHERE acct = ?1), at FROM messages WHERE acct = ?1 AND chat_id = ?2 AND id = ?3 AND LENGTH(raw) > 0", [acct, chat, id], |r| {
                    Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<bool>>(2)?, r.get(3)?))
                })
                .optional()?;
            let Some((raw, author, mine, at)) = row else { return Ok(None) };
            let Ok(message) = wa::Message::decode_from_slice(&raw) else { return Ok(None) };
            Ok(Some(Original { message, author: author.unwrap_or_default(), mine: mine.unwrap_or(false), at }))
        })
    }

    /// How WhatsApp addresses a chat at the moment, and how long its messages last (0: always).
    pub fn wa_address(&self, acct: &str, chat: &str) -> Result<(String, u32)> {
        self.with(|c| {
            let found = c.query_row("SELECT address, vanish_secs FROM chats WHERE acct = ?1 AND id = ?2", [acct, chat], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<u32>>(1)?))).optional()?;
            let (address, vanish) = found.unwrap_or_default();
            Ok((address.unwrap_or_else(|| chat.to_string()), vanish.unwrap_or(0)))
        })
    }

    /// The id a group knows somebody by: some use numbers, newer ones hide them. `hides`: which
    /// this one is, if that's known. None when it hides them and there's only a number to go by.
    pub fn wa_author(&self, acct: &str, chat: &str, who: &str, hides: Option<bool>) -> Result<Option<String>> {
        self.with(|c| {
            if let Some(hides) = hides {
                if who.ends_with("@lid") || !hides {
                    return Ok(Some(who.to_string()));
                }
                return Ok(c.query_row("SELECT lid FROM aliases WHERE acct = ?1 AND pn = ?2", [acct, who], |r| r.get(0)).optional()?);
            }
            let own: Option<String> =
                c.query_row("SELECT author FROM messages WHERE acct = ?1 AND chat_id = ?2 AND sender = ?3 AND author IS NOT NULL ORDER BY at DESC LIMIT 1", [acct, chat, who], |r| r.get(0)).optional()?;
            if own.is_some() {
                return Ok(own);
            }
            let hides: bool = c.query_row("SELECT EXISTS (SELECT 1 FROM messages WHERE acct = ?1 AND chat_id = ?2 AND author LIKE '%@lid')", [acct, chat], |r| r.get(0))?;
            let lid = c.query_row("SELECT lid FROM aliases WHERE acct = ?1 AND pn = ?2", [acct, who], |r| r.get(0)).optional()?;
            Ok(Some(lid.filter(|_| hides).unwrap_or_else(|| who.to_string())))
        })
    }

    /// The id a chat knows me by. In a group that hides numbers, using mine would give it away:
    /// without `hides` it goes by how the others are addressed, and hides it when there's
    /// nothing to go by. None when it should be hidden and isn't known.
    pub fn wa_self_in(&self, acct: &str, me: &Me, chat: &str, address: &str, hides: Option<bool>) -> Result<Option<String>> {
        let hidden = |hides: bool| if hides { me.lid.clone() } else { Some(me.pn.clone()) };
        if !address.ends_with("@g.us") {
            return Ok(hidden(address.ends_with("@lid")));
        }
        if let Some(hides) = hides {
            return Ok(hidden(hides));
        }
        self.with(|c| {
            let other: Option<String> = c.query_row("SELECT author FROM messages WHERE acct = ?1 AND chat_id = ?2 AND sender <> ?3 AND author IS NOT NULL ORDER BY at DESC LIMIT 1", [acct, chat, &me.pn], |r| r.get(0)).optional()?;
            Ok(hidden(other.is_none_or(|o| o.ends_with("@lid"))))
        })
    }

    /// Whether nobody but me has written in a chat.
    pub fn wa_unanswered(&self, acct: &str, chat: &str) -> Result<bool> {
        self.with(|c| Ok(c.query_row("SELECT NOT EXISTS (SELECT 1 FROM messages WHERE acct = ?1 AND chat_id = ?2 AND sender <> COALESCE((SELECT id FROM me WHERE acct = ?1), ''))", [acct, chat], |r| r.get(0))?))
    }

    /// People the phone has told us of whose name or number has these words.
    pub fn wa_people(&self, acct: &str, words: &str) -> Result<Vec<Person>> {
        let like = |w: &str| format!("%{}%", w.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let digits: String = words.chars().filter(char::is_ascii_digit).collect();
        self.with(|c| {
            let mut q = c.prepare_cached(
                "SELECT id, COALESCE(name, push_name) FROM people WHERE acct = ?1 AND id NOT LIKE '%@g.us' AND id <> COALESCE((SELECT id FROM me WHERE acct = ?1), '')
                   AND (name LIKE ?2 ESCAPE '\\' OR push_name LIKE ?2 ESCAPE '\\' OR (?3 <> '' AND id LIKE ?3 || '@s.whatsapp.net'))
                 ORDER BY name IS NULL, COALESCE(name, push_name) COLLATE NOCASE LIMIT 20",
            )?;
            let number = if digits.len() >= 4 { like(&digits) } else { String::new() };
            let person = |r: &rusqlite::Row| {
                let id: String = r.get(0)?;
                let email = id.ends_with("@s.whatsapp.net").then(|| parse::number(&id));
                Ok(Person { name: r.get(1)?, id: Some(id), email, guest: false })
            };
            Ok(q.query_map(params![acct, like(words.trim()), number], person)?.collect::<rusqlite::Result<_>>()?)
        })
    }

}

fn members(c: &Connection, acct: &str, me: &Me, chat: &str, people: &[String]) -> Result<()> {
    let mut all = Vec::new();
    for p in people {
        let id = canon(c, acct, p)?;
        if !me.is(&id) {
            all.push(Person { name: token(&id), id: Some(id), email: None, guest: false });
        }
    }
    change_chat(c, acct, chat, |c| c.members = all)
}

#[cfg(test)]
mod tests {
    use super::super::SERVICE;
    use super::*;
    use whatsapp_rust::protobuf::MessageField;

    const ME: &str = "61400000001@s.whatsapp.net";
    const SAM: &str = "61400000002@s.whatsapp.net";
    const SAM_LID: &str = "222@lid";
    const KIM: &str = "61400000003@s.whatsapp.net";
    const CREW: &str = "120363000000000001@g.us";
    const ACCT: &str = "whatsapp:61400000001";

    fn me() -> Me {
        Me { pn: ME.into(), lid: Some("111@lid".into()) }
    }
    fn store() -> Store {
        let s = Store::beside(None);
        let id = s.new_link(SERVICE).unwrap();
        assert_eq!(s.wa_linked(id, &me()).unwrap(), None);
        s
    }
    fn now() -> i64 {
        crate::chat::now() / 1000
    }
    fn text(t: &str) -> wa::Message {
        built!(wa::Message { conversation: Some(t.into()) })
    }
    fn msg(chat: &str, from: &str, id: &str, at: i64, message: wa::Message) -> Incoming {
        Incoming { chat: chat.into(), sender: from.into(), from_me: from == ME, id: id.into(), at, message, ..Incoming::default() }
    }
    fn protocol(id: &str, t: wa::message::protocol_message::Type, new: Option<wa::Message>) -> wa::Message {
        let mut p = built!(wa::message::ProtocolMessage { key: MessageField::some(built!(wa::MessageKey { id: Some(id.into()) })), r#type: Some(t) });
        p.edited_message = new.map_or_else(MessageField::none, MessageField::some);
        built!(wa::Message { protocol_message: MessageField::some(p) })
    }
    fn edit(id: &str, t: &str) -> wa::Message {
        protocol(id, wa::message::protocol_message::Type::MESSAGE_EDIT, Some(text(t)))
    }
    fn revoke(id: &str) -> wa::Message {
        protocol(id, wa::message::protocol_message::Type::REVOKE, None)
    }
    fn react(id: &str, emoji: &str) -> wa::Message {
        let r = built!(wa::message::ReactionMessage { key: MessageField::some(built!(wa::MessageKey { id: Some(id.into()) })), text: Some(emoji.into()) });
        built!(wa::Message { reaction_message: MessageField::some(r) })
    }
    fn get(s: &Store, batch: &[Incoming]) -> Vec<String> {
        s.wa_receive(ACCT, &me(), batch).unwrap()
    }
    fn shown(s: &Store, chat: &str) -> Vec<String> {
        s.window(ACCT, chat, None).unwrap().messages.into_iter().map(|m| m.event.unwrap_or(if m.deleted { "(deleted)".into() } else { m.html })).collect()
    }
    fn chat(s: &Store, id: &str) -> Chat {
        s.chat(ACCT, id).unwrap().unwrap()
    }

    #[test]
    fn a_message_told_twice_is_there_once_and_in_order() {
        let s = store();
        let t = now();
        // All in one second, which is as exact as WhatsApp is.
        let batch: Vec<_> = ["c", "a", "b"].iter().map(|id| msg(SAM, SAM, id, t, text(id))).collect();
        assert_eq!(get(&s, &batch), [SAM]);
        assert_eq!(get(&s, &batch), Vec::<String>::new(), "nothing new the second time");
        assert_eq!(shown(&s, SAM), ["c", "a", "b"]);
        let c = chat(&s, SAM);
        assert_eq!((c.preview.as_str(), c.unread, c.done, c.title.as_str()), ("b", true, false, "+61400000002"));
    }

    #[test]
    fn nobody_can_put_words_in_somebody_elses_message() {
        let s = store();
        let t = now();
        get(&s, &[msg(CREW, SAM, "1", t, text("mine"))]);
        get(&s, &[msg(CREW, KIM, "1", t, text("same id, other person"))]);
        get(&s, &[msg(CREW, KIM, "2", t, edit("1", "changed")), msg(CREW, KIM, "3", t, revoke("1"))]);
        assert_eq!(shown(&s, CREW), ["mine"]);
        // Sam can, and so can an administrator when it's about removing.
        get(&s, &[msg(CREW, SAM, "4", t, edit("1", "changed"))]);
        let m = s.message(ACCT, CREW, "1").unwrap().unwrap();
        assert_eq!((m.html.as_str(), m.edited), ("changed", true));
        get(&s, &[Incoming { by_admin: true, ..msg(CREW, KIM, "5", t, revoke("1")) }]);
        assert_eq!(shown(&s, CREW), ["(deleted)"]);
        assert_eq!(chat(&s, CREW).preview, "Message deleted");
        // A late second copy of the original doesn't bring it back, and nor does searching.
        get(&s, &[msg(CREW, SAM, "1", t, text("mine"))]);
        assert_eq!(shown(&s, CREW), ["(deleted)"]);
        assert!(s.search(ACCT, "changed", 5).unwrap().is_empty());
    }

    #[test]
    fn an_edited_caption_keeps_its_picture() {
        let s = store();
        let picture = built!(wa::Message { image_message: MessageField::some(built!(wa::message::ImageMessage { caption: Some("old".into()), url: Some("https://a".into()) })) });
        get(&s, &[msg(SAM, SAM, "1", now(), picture), msg(SAM, SAM, "2", now(), edit("1", "new"))]);
        let html = shown(&s, SAM).remove(0);
        assert!(html.contains("data-hosted") && html.ends_with("new"), "{html}");
        assert!(s.wa_original(ACCT, SAM, "1").unwrap().unwrap().message.image_message.is_set());
    }

    #[test]
    fn each_person_has_one_reaction_and_can_take_it_back() {
        let s = store();
        let t = now();
        get(&s, &[msg(CREW, SAM, "1", t, text("hi"))]);
        get(&s, &[msg(CREW, KIM, "2", t, react("1", "👍")), msg(CREW, ME, "3", t, react("1", "👍")), msg(CREW, SAM, "4", t, react("1", "🎉"))]);
        let of = |s: &Store| s.message(ACCT, CREW, "1").unwrap().unwrap().reactions.into_iter().map(|r| (r.emoji, r.count, r.mine, r.names.join(","))).collect::<Vec<_>>();
        assert_eq!(of(&s), [("👍".into(), 2, true, "You,+61400000003".into()), ("🎉".to_string(), 1, false, "+61400000002".to_string())]);
        // Another in its place; an older one arriving late changes nothing.
        get(&s, &[msg(CREW, KIM, "5", t + 5, react("1", "🎉")), msg(CREW, KIM, "6", t + 1, react("1", "😮")), msg(CREW, SAM, "7", t + 6, react("1", ""))]);
        assert_eq!(of(&s), [("👍".into(), 1, true, "You".into()), ("🎉".to_string(), 1, false, "+61400000003".to_string())]);
    }

    #[test]
    fn people_are_called_what_the_phone_calls_them_whenever_that_comes() {
        let s = store();
        let t = now();
        let named = |name: &str| Incoming { push_name: Some(name.into()), ..msg(CREW, SAM, name, t, text("@61400000003 hi")) };
        get(&s, &[named("sammy")]);
        let from = |s: &Store| s.window(ACCT, CREW, None).unwrap().messages[0].from_name.clone();
        assert_eq!(from(&s), "sammy");
        s.wa_call(ACCT, &[Called { id: SAM.into(), saved: Some("Sam Carter".into()), push: None, number: None }], &[]).unwrap();
        assert_eq!((from(&s), chat(&s, CREW).preview_from.unwrap()), ("Sam Carter".into(), "Sam Carter".into()));
        // What they call themselves doesn't replace a saved contact.
        get(&s, &[named("someone else")]);
        assert_eq!(from(&s), "Sam Carter");
        // A group without a name goes by who's in it, until it has one.
        assert_eq!(s.wa_nameless(ACCT).unwrap(), [CREW]);
        s.wa_group(ACCT, &me(), &Group { id: CREW.into(), people: Some(vec![ME.into(), SAM.into(), KIM.into()]), ..Group::default() }).unwrap();
        assert_eq!(chat(&s, CREW).title, "Sam, +61400000003");
        s.wa_group(ACCT, &me(), &Group { id: CREW.into(), subject: Some("Crew".into()), ..Group::default() }).unwrap();
        assert_eq!((chat(&s, CREW).title, s.wa_nameless(ACCT).unwrap().len()), ("Crew".into(), 0));
    }

    #[test]
    fn a_chat_under_a_hidden_id_joins_the_one_under_the_number() {
        let s = store();
        let t = now();
        get(&s, &[msg(SAM_LID, SAM_LID, "1", t - 9, text("hidden")), msg(SAM_LID, SAM_LID, "both", t - 8, text("both"))]);
        assert_eq!(chat(&s, SAM_LID).title, "Unknown number");
        s.set_draft(ACCT, SAM_LID, Some(&serde_json::json!({ "text": "dr" }))).unwrap();
        s.set_unread(ACCT, SAM_LID, true).unwrap();
        // Nothing under the number yet: the chat just changes its id.
        let known = Incoming { aliases: vec![(SAM_LID.into(), SAM.into())], ..msg(SAM_LID, SAM_LID, "2", t, text("known")) };
        assert_eq!(get(&s, &[known]), [SAM]);
        assert_eq!(shown(&s, SAM), ["hidden", "both", "known"]);
        assert_eq!((s.chats(ACCT).unwrap().len(), chat(&s, SAM).title), (1, "+61400000002".into()));
        assert!(s.start(ACCT).unwrap().drafts.contains_key(SAM));
        // Answers still go to the id WhatsApp uses.
        assert_eq!(s.wa_address(ACCT, SAM).unwrap().0, SAM_LID);
        assert_eq!(s.unreceipted(ACCT, SAM).unwrap().0, [(SAM_LID.to_string(), vec!["1".to_string(), "both".into(), "2".into()])]);

        // Both there already: they become one.
        let s = store();
        get(&s, &[msg(SAM_LID, SAM_LID, "1", t - 9, text("hidden")), msg(SAM_LID, SAM_LID, "both", t - 8, text("both")), msg(SAM, SAM, "both", t - 8, text("both")), msg(SAM, SAM, "3", t, text("number"))]);
        assert_eq!(s.chats(ACCT).unwrap().len(), 2);
        s.wa_call(ACCT, &[], &[(SAM_LID.into(), SAM.into())]).unwrap();
        assert_eq!((s.chats(ACCT).unwrap().len(), shown(&s, SAM)), (1, vec!["hidden".into(), "both".into(), "number".into()]));
    }

    fn past(id: &str, from: Option<&str>, at: i64, message: wa::Message) -> wa::HistorySyncMsg {
        let key = built!(wa::MessageKey { id: Some(id.into()), from_me: Some(from.is_none()), participant: from.map(String::from) });
        let w = built!(wa::WebMessageInfo { key: MessageField::some(key), message: MessageField::some(message), message_timestamp: u64::try_from(at).ok() });
        built!(wa::HistorySyncMsg { message: MessageField::some(w) })
    }
    fn conversation(id: &str, unread: u32, mut messages: Vec<wa::HistorySyncMsg>) -> wa::Conversation {
        messages.reverse();
        built!(wa::Conversation { id: id.into(), unread_count: Some(unread), messages: messages })
    }

    #[test]
    fn the_history_comes_in_as_the_phone_left_it() {
        let s = store();
        let t = now();
        let old = t - 30 * 86_400;
        let mut group = conversation(CREW, 2, vec![past("g1", Some(SAM), t - 50, text("one")), past("g2", Some(KIM), t - 50, text("two")), past("g3", Some(SAM), t - 40, text("three"))]);
        group.name = Some("Crew".into());
        group.participant = [ME, SAM, KIM].map(|p| built!(wa::GroupParticipant { user_jid: p.into() })).to_vec();
        let mut archived = conversation(KIM, 0, vec![past("k1", Some(KIM), t - 5, text("put away"))]);
        (archived.archived, archived.mute_end_time) = (Some(true), Some(u64::MAX));
        let h = built!(wa::HistorySync {
            conversations: vec![group, archived, conversation(SAM, 0, vec![past("s1", Some(SAM), old, text("ages ago"))]), conversation("61400000009@s.whatsapp.net", 0, vec![]), conversation("status@broadcast", 0, vec![past("x", Some(SAM), t, text("story"))])],
            pushnames: vec![built!(wa::Pushname { id: Some(KIM.into()), pushname: Some("Kim".into()) })],
        });
        assert_eq!(s.wa_history(ACCT, &me(), &h).unwrap(), [CREW, KIM, SAM]);
        let list: Vec<_> = s.chats(ACCT).unwrap().into_iter().map(|c| (c.title, c.unread, c.done, c.muted)).collect();
        assert_eq!(list, [("Kim".to_string(), false, true, true), ("Crew".into(), true, false, false), ("+61400000002".into(), false, true, false)]);
        assert_eq!(shown(&s, CREW), ["one", "two", "three"]);
        assert!(!s.window(ACCT, CREW, None).unwrap().more, "there's no more to fetch than what came");
        // Opening it tells the others about the two that were unread, not the one read long ago.
        let (waiting, through) = s.unreceipted(ACCT, CREW).unwrap();
        assert_eq!(waiting, [(KIM.to_string(), vec!["g2".to_string()]), (SAM.to_string(), vec!["g3".into()])]);
        s.receipted(ACCT, CREW, through).unwrap();
        assert!(s.unreceipted(ACCT, CREW).unwrap().0.is_empty());

        // The same part again, after the user has moved on, changes nothing.
        s.set_unread(ACCT, CREW, false).unwrap();
        get(&s, &[msg(SAM, SAM, "s2", t, text("back")), msg(SAM, SAM, "s3", t, edit("s1", "changed since"))]);
        s.wa_history(ACCT, &me(), &h).unwrap();
        assert_eq!(shown(&s, SAM), ["changed since", "back"]);
        assert!(!chat(&s, CREW).unread && chat(&s, SAM).unread && !chat(&s, SAM).done);
    }

    #[test]
    fn reading_on_the_phone_or_answering_is_reading_here() {
        let s = store();
        let t = now();
        get(&s, &[msg(SAM, SAM, "1", t, text("a")), msg(SAM, SAM, "2", t + 1, text("b"))]);
        s.wa_read(ACCT, SAM, &Read::These(vec!["1".into()])).unwrap();
        assert!(chat(&s, SAM).unread, "one is left");
        s.wa_read(ACCT, SAM, &Read::These(vec!["2".into()])).unwrap();
        assert!(!chat(&s, SAM).unread && s.unreceipted(ACCT, SAM).unwrap().0.is_empty());
        get(&s, &[msg(SAM, SAM, "3", t + 2, text("c"))]);
        assert!(chat(&s, SAM).unread);
        get(&s, &[msg(SAM, ME, "4", t + 3, text("from the phone"))]);
        assert!(!chat(&s, SAM).unread && chat(&s, SAM).preview_mine);
    }

    #[test]
    fn only_new_messages_from_others_are_announced() {
        let s = store();
        let t = now();
        get(&s, &[msg(SAM, SAM, "1", t - 100, text("while PeetMail was closed"))]);
        let since = (t - 50) * 1000;
        assert!(s.tell(ACCT, since).unwrap().is_empty());
        get(&s, &[msg(SAM, SAM, "2", t, text("now")), msg(KIM, ME, "3", t, text("mine"))]);
        assert_eq!(s.tell(ACCT, since).unwrap().into_iter().map(|c| c.preview).collect::<Vec<_>>(), ["now"]);
        get(&s, &[msg(SAM, SAM, "2", t, text("now"))]);
        assert!(s.tell(ACCT, since).unwrap().is_empty(), "told once");
    }

    #[test]
    fn disappearing_messages_disappear_with_everything_about_them() {
        let s = store();
        let t = now();
        let m = |id: &str, secs| Incoming { vanish: Some(secs), ..msg(SAM, SAM, id, t, text("secret")) };
        get(&s, &[msg(SAM, SAM, "stays", t - 5, text("stays")), m("goes", 60), msg(SAM, KIM, "r", t, react("goes", "👍")), Incoming { at: t - 100, ..m("gone already", 60) }]);
        s.save_picture(ACCT, &format!("whatsapp:{SAM}/goes"), "image/png", &[1], 1).unwrap();
        assert_eq!(shown(&s, SAM), ["stays", "secret"]);
        assert!(s.expire((t + 59) * 1000).unwrap().is_empty());
        assert_eq!(s.expire((t + 60) * 1000).unwrap(), [(ACCT.to_string(), SAM.to_string())]);
        assert_eq!((shown(&s, SAM), chat(&s, SAM).preview), (vec!["stays".into()], "stays".into()));
        assert!(s.search(ACCT, "secret", 5).unwrap().is_empty());
        assert!(s.picture(ACCT, &format!("whatsapp:{SAM}/goes"), 1).unwrap().is_none());
    }

    #[test]
    fn what_disappears_or_is_forgotten_is_gone_from_the_files_too() {
        let dir = std::env::temp_dir().join(format!("peetmail-wa-gone-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = Store::beside(Some(&dir.join("peetmail.db")));
        let id = s.new_link(SERVICE).unwrap();
        s.wa_linked(id, &me()).unwrap();
        let t = now();
        let there = |what: &str| ["chat.db", "chat.db-wal"].iter().filter_map(|f| std::fs::read(dir.join(f)).ok()).any(|b| b.windows(what.len()).any(|w| w == what.as_bytes()));
        get(&s, &[Incoming { vanish: Some(60), ..msg(SAM, SAM, "1", t, text("vanishingtext")) }, msg(SAM, SAM, "2", t, text("ordinarytext"))]);
        assert!(there("vanishingtext") && there("ordinarytext"));
        s.expire((t + 60) * 1000).unwrap();
        assert!(!there("vanishingtext") && there("ordinarytext"));
        s.forget(ACCT).unwrap();
        assert!(!there("ordinarytext"));
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn one_that_cant_be_read_yet_makes_way_for_itself() {
        let s = store();
        let t = now();
        s.wa_unreadable(ACCT, &me(), &msg(SAM, SAM, "1", t, wa::Message::default()), false).unwrap();
        assert!(shown(&s, SAM)[0].contains("Waiting for this message"));
        get(&s, &[msg(SAM, SAM, "2", t + 1, text("next")), msg(SAM, SAM, "1", t, text("here now"))]);
        assert_eq!(shown(&s, SAM), ["here now", "next"]);
        // One that's here isn't made unreadable by another go at it.
        s.wa_unreadable(ACCT, &me(), &msg(SAM, SAM, "1", t, wa::Message::default()), false).unwrap();
        assert_eq!(shown(&s, SAM), ["here now", "next"]);
    }

    fn deleted_there(id: &str, from: &str, at: i64) -> wa::HistorySyncMsg {
        let mut m = past(id, Some(from), at, text(""));
        let w = m.message.as_option_mut().unwrap();
        (w.message, w.message_stub_type) = (MessageField::none(), Some(wa::web_message_info::StubType::REVOKE));
        m
    }

    #[test]
    fn a_change_that_overtakes_its_message_waits_for_it() {
        let s = store();
        let t = now();
        // By others too, and that has to count for nothing.
        get(&s, &[msg(CREW, SAM, "e", t, edit("1", "edited")), msg(CREW, KIM, "x", t, revoke("1")), msg(CREW, SAM, "r", t, revoke("2")), msg(CREW, SAM, "late", t + 9, edit("2", "too late"))]);
        get(&s, &[Incoming { by_admin: true, ..msg(CREW, KIM, "a", t, revoke("3")) }]);
        assert!(s.chats(ACCT).unwrap().is_empty(), "nothing to show yet");
        let h = built!(wa::HistorySync { conversations: vec![conversation(CREW, 0, ["1", "2", "3"].map(|id| past(id, Some(SAM), t - 5, text("as written"))).to_vec())] });
        s.wa_history(ACCT, &me(), &h).unwrap();
        assert_eq!(shown(&s, CREW), ["edited", "(deleted)", "(deleted)"]);
        // The same for one that was there, but not to be read.
        s.wa_unreadable(ACCT, &me(), &msg(SAM, SAM, "9", t, wa::Message::default()), false).unwrap();
        get(&s, &[msg(SAM, SAM, "8", t, edit("9", "at 6 instead"))]);
        get(&s, &[msg(SAM, SAM, "9", t, text("at 5"))]);
        assert_eq!(shown(&s, SAM), ["at 6 instead"]);
    }

    #[test]
    fn what_the_phone_has_as_deleted_is_deleted_here() {
        let s = store();
        let t = now();
        get(&s, &[msg(SAM, SAM, "1", t - 9, text("regretted")), msg(SAM, SAM, "2", t, text("fine"))]);
        s.save_picture(ACCT, &format!("whatsapp:{SAM}/1"), "image/png", &[1], 1).unwrap();
        s.wa_history(ACCT, &me(), &built!(wa::HistorySync { conversations: vec![conversation(SAM, 0, vec![deleted_there("1", SAM, t - 9), deleted_there("0", SAM, t - 99)])] })).unwrap();
        assert_eq!(shown(&s, SAM), ["(deleted)", "(deleted)", "fine"]);
        assert!(s.search(ACCT, "regretted", 5).unwrap().is_empty() && s.picture(ACCT, &format!("whatsapp:{SAM}/1"), 1).unwrap().is_none());
    }

    #[test]
    fn what_was_cleared_or_read_or_put_away_on_the_phone_doesnt_touch_what_came_after() {
        let s = store();
        let t = now();
        get(&s, &[msg(SAM, SAM, "1", t - 100, text("old")), msg(SAM, SAM, "2", t, text("new"))]);
        let until = (t - 100) * 1000 + 999;
        s.wa_read(ACCT, SAM, &Read::Until(Span { through: until, with: vec![] })).unwrap();
        s.wa_archived(ACCT, SAM, &Span { through: until, with: vec![] }).unwrap();
        assert!(chat(&s, SAM).unread && !chat(&s, SAM).done);
        s.wa_clear(ACCT, SAM, &Span { through: until, with: vec![] }, true).unwrap();
        assert_eq!((shown(&s, SAM), chat(&s, SAM).preview), (vec!["new".into()], "new".into()));
        s.wa_archived(ACCT, SAM, &Span { through: t * 1000 + 999, with: vec![] }).unwrap();
        assert!(chat(&s, SAM).done);
        s.wa_clear(ACCT, SAM, &Span { through: t * 1000 + 999, with: vec![] }, false).unwrap();
        assert_eq!((shown(&s, SAM).len(), chat(&s, SAM).preview), (0, String::new()), "emptied, and still listed");
        s.wa_clear(ACCT, SAM, &Span { through: t * 1000 + 999, with: vec![] }, true).unwrap();
        assert!(s.chats(ACCT).unwrap().is_empty());
    }

    #[test]
    fn a_reaction_thats_taken_back_stays_that_way() {
        let s = store();
        let t = now();
        get(&s, &[msg(SAM, SAM, "1", t, text("hi")), msg(SAM, SAM, "2", t + 3, react("1", "👍")), msg(SAM, SAM, "3", t + 6, react("1", ""))]);
        get(&s, &[msg(SAM, SAM, "2", t + 3, react("1", "👍"))]);
        assert!(s.message(ACCT, SAM, "1").unwrap().unwrap().reactions.is_empty());
        get(&s, &[msg(SAM, SAM, "4", t + 8, react("1", "🎉"))]);
        assert_eq!(s.message(ACCT, SAM, "1").unwrap().unwrap().reactions.len(), 1);
    }

    #[test]
    fn a_place_held_for_something_that_isnt_a_message_is_let_go() {
        let s = store();
        let t = now();
        get(&s, &[msg(SAM, SAM, "1", t, text("hi"))]);
        s.set_unread(ACCT, SAM, false).unwrap();
        s.wa_unreadable(ACCT, &me(), &msg(SAM, SAM, "2", t + 1, wa::Message::default()), false).unwrap();
        assert!(chat(&s, SAM).unread);
        assert_eq!(get(&s, &[msg(SAM, SAM, "2", t + 1, react("1", "👍"))]), [SAM]);
        assert_eq!(shown(&s, SAM), ["hi"]);
        assert!(!chat(&s, SAM).unread);
        s.wa_unreadable(ACCT, &me(), &msg(SAM, SAM, "3", t + 2, wa::Message::default()), true).unwrap();
        assert!(shown(&s, SAM)[1].contains("view once"));
    }

    #[test]
    fn a_mute_ends_when_the_phone_said_it_would() {
        let s = store();
        let t = now();
        get(&s, &[msg(SAM, SAM, "1", t, text("hi"))]);
        let hour = (t + 3600) * 1000;
        s.mute_until(ACCT, SAM, muting(true, Some(hour))).unwrap();
        assert!(chat(&s, SAM).muted && s.tell(ACCT, 0).unwrap().is_empty());
        // As it is once that hour is over.
        s.with(|c| Ok(c.execute("UPDATE chats SET muted_until = ?1", [t * 1000 - 1])?)).unwrap();
        assert!(!chat(&s, SAM).muted);
        get(&s, &[msg(SAM, SAM, "2", t + 1, text("anyone?"))]);
        assert_eq!(s.tell(ACCT, 0).unwrap().len(), 1);
        for (given, want) in [((true, None), (true, None)), ((true, Some(-1)), (true, None)), ((true, Some(i64::MAX)), (true, None)), ((true, Some(1)), (false, Some(1000))), ((false, Some(hour)), (false, None)), ((true, Some(hour / 1000)), (true, Some(hour)))] {
            assert_eq!(muting(given.0, given.1), want, "{given:?}");
        }
        // The user's own choice has no end.
        s.set_muted(ACCT, SAM, true).unwrap();
        assert!(chat(&s, SAM).muted);
    }

    #[test]
    fn a_chat_is_set_as_the_phone_has_it_before_theres_anything_in_it() {
        let s = store();
        let mut quiet = conversation(CREW, 0, vec![]);
        (quiet.mute_end_time, quiet.ephemeral_expiration) = (Some(u64::MAX), Some(86_400));
        s.wa_history(ACCT, &me(), &built!(wa::HistorySync { conversations: vec![quiet] })).unwrap();
        s.mute_until(ACCT, KIM, (true, None)).unwrap();
        assert!(s.chats(ACCT).unwrap().is_empty());
        get(&s, &[msg(CREW, SAM, "1", now(), text("hi")), msg(KIM, KIM, "2", now(), text("hi"))]);
        assert!(chat(&s, CREW).muted && chat(&s, KIM).muted && s.tell(ACCT, 0).unwrap().is_empty());
        assert_eq!(s.wa_address(ACCT, CREW).unwrap().1, 86_400);
        // One whose messages have all disappeared by now is as good as empty.
        let mut over = conversation("777@g.us", 0, vec![past("1", Some(SAM), now() - 900_000, text("gone"))]);
        let m = over.messages[0].message.as_option_mut().unwrap();
        (m.ephemeral_start_timestamp, m.ephemeral_duration) = (m.message_timestamp, Some(60));
        over.ephemeral_expiration = Some(3600);
        s.wa_history(ACCT, &me(), &built!(wa::HistorySync { conversations: vec![over] })).unwrap();
        assert_eq!(s.open_with(ACCT, "777@g.us").unwrap(), "777@g.us");
        assert_eq!(s.wa_address(ACCT, "777@g.us").unwrap().1, 3600);
        // A chat's timer is learned from what's written in it as well.
        get(&s, &[Incoming { vanish: Some(604_800), ..msg(SAM, SAM, "3", now(), text("hi")) }]);
        assert_eq!(s.wa_address(ACCT, SAM).unwrap().1, 604_800);
    }

    #[test]
    fn my_number_stays_out_of_groups_that_hide_them() {
        let s = store();
        let t = now();
        let own = |chat: &str| s.wa_self_in(ACCT, &me(), chat, chat, None).unwrap().unwrap();
        assert_eq!((own(CREW).as_str(), own(SAM).as_str(), own(SAM_LID).as_str()), ("111@lid", ME, "111@lid"));
        get(&s, &[msg(CREW, SAM, "1", t, text("hi"))]);
        assert_eq!(own(CREW), ME, "everybody goes by their number here");
        get(&s, &[msg(CREW, SAM_LID, "2", t + 1, text("hi")), Incoming { from_me: true, ..msg(CREW, "111@lid", "3", t + 2, text("mine")) }]);
        assert_eq!(own(CREW), "111@lid");
        let mine = s.wa_original(ACCT, CREW, "3").unwrap().unwrap();
        assert!(mine.mine && mine.author == "111@lid", "as it was sent");
        // What the group says of itself goes before what was written in it.
        assert_eq!(s.wa_self_in(ACCT, &me(), CREW, CREW, Some(false)).unwrap().unwrap(), ME);
        let nobody = Me { lid: None, ..me() };
        assert_eq!(s.wa_self_in(ACCT, &nobody, CREW, CREW, Some(true)).unwrap(), None, "rather not at all");
        assert_eq!(s.wa_author(ACCT, CREW, KIM, Some(true)).unwrap(), None);
        s.wa_call(ACCT, &[], &[("333@lid".into(), KIM.into())]).unwrap();
        assert_eq!(s.wa_author(ACCT, CREW, KIM, Some(true)).unwrap().unwrap(), "333@lid");
        assert_eq!(s.wa_author(ACCT, CREW, KIM, Some(false)).unwrap().unwrap(), KIM);
    }

    #[test]
    fn people_come_and_go_without_asking_who_is_there() {
        let s = store();
        get(&s, &[msg(CREW, SAM, "1", now(), text("hi"))]);
        s.wa_group(ACCT, &me(), &Group { id: CREW.into(), people: Some(vec![ME.into(), SAM.into()]), ..Group::default() }).unwrap();
        s.wa_members(ACCT, &me(), CREW, &[KIM.into(), KIM.into()], &[SAM.into()]).unwrap();
        assert_eq!(chat(&s, CREW).members.into_iter().filter_map(|m| m.id).collect::<Vec<_>>(), [KIM]);
    }

    #[test]
    fn a_file_or_picture_goes_with_its_message_even_one_still_on_its_way() {
        let s = store();
        get(&s, &[msg(SAM, SAM, "1", now(), text("a")), msg(SAM, SAM, "2", now(), text("b"))]);
        s.opened(ACCT, SAM, "1", "/x/1").unwrap();
        s.opened(ACCT, SAM, "2", "/x/2").unwrap();
        assert!(s.leftovers().unwrap().is_empty());
        get(&s, &[msg(SAM, SAM, "3", now(), revoke("1"))]);
        assert_eq!(s.leftovers().unwrap(), ["/x/1"]);
        s.tidied("/x/1").unwrap();
        for id in ["1", "2"] {
            s.save_hosted_picture(ACCT, &format!("whatsapp:{}/{}", SAM, id), (SAM, id), "image/png", &[1]).unwrap();
        }
        assert!(s.picture(ACCT, &format!("whatsapp:{SAM}/1"), 1).unwrap().is_none() && s.picture(ACCT, &format!("whatsapp:{SAM}/2"), 1).unwrap().is_some());
        s.forget(ACCT).unwrap();
        assert_eq!(s.leftovers().unwrap(), ["/x/2"]);
    }

    #[test]
    fn nothing_comes_in_for_an_account_that_was_deleted() {
        let s = store();
        let id = s.links(SERVICE).unwrap()[0].id;
        let h = built!(wa::HistorySync { conversations: vec![conversation(SAM, 1, vec![past("1", Some(SAM), now(), text("still coming in"))])], pushnames: vec![built!(wa::Pushname { id: Some(KIM.into()), pushname: Some("Kim".into()) })] });
        s.wa_part(id, &("c".into(), "s".into(), "i".into()), b"x").unwrap();
        s.link_gone(id).unwrap();
        s.forget(ACCT).unwrap();
        assert!(s.wa_history(ACCT, &me(), &h).is_err());
        assert!(s.wa_receive(ACCT, &me(), &[msg(SAM, SAM, "2", now(), text("late"))]).is_err());
        assert!(s.wa_part(id, &("c".into(), "s".into(), "j".into()), b"x").is_err());
        for table in ["chats", "messages", "people", "aliases", "early", "history_parts"] {
            let n: i64 = s.with(|c| Ok(c.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?)).unwrap();
            assert_eq!(n, 0, "{table}");
        }
    }

    #[test]
    fn a_link_given_up_as_the_phone_says_yes_leaves_the_old_one_alone() {
        let s = store();
        let before = s.links(SERVICE).unwrap();
        let new = s.new_link(SERVICE).unwrap();
        s.link_gone(new).unwrap();
        assert!(s.wa_linked(new, &me()).is_err());
        assert_eq!(s.links(SERVICE).unwrap(), before);
    }

    #[test]
    fn a_part_of_the_history_is_tried_again_until_its_in() {
        let s = store();
        let id = s.links(SERVICE).unwrap()[0].id;
        let key = |n: &str| ("c".to_string(), "s".to_string(), n.to_string());
        for n in ["1", "2"] {
            s.wa_part(id, &key(n), n.as_bytes()).unwrap();
        }
        s.wa_part_done(id, &key("1")).unwrap();
        // Starting up doesn't count, however often: only trying does.
        for _ in 0..20 {
            assert_eq!(s.wa_parts(id).unwrap(), [(key("2"), b"2".to_vec())]);
        }
        for _ in 0..10 {
            assert!(s.wa_part_tried(id, &key("2")).unwrap());
        }
        assert!(!s.wa_part_tried(id, &key("2")).unwrap() && s.wa_parts(id).unwrap().is_empty(), "not for ever");
    }

    #[test]
    fn a_part_of_the_history_isnt_accepted_unless_its_kept() {
        let s = store();
        let id = s.links(SERVICE).unwrap()[0].id;
        let key = ("c".to_string(), "s".to_string(), "1".to_string());
        s.wa_part(id, &key, b"one").unwrap();
        s.wa_part(id, &key, b"one").unwrap();
        assert!(s.wa_part(id, &key, b"another").is_err());
        assert!(s.wa_part(id + 1, &key, b"one").is_err(), "a session that's gone");
    }

    #[test]
    fn what_was_cleared_or_deleted_stays_gone_when_its_history_comes_after() {
        let s = store();
        let t = now();
        let all = |s: &Store| {
            let h = built!(wa::HistorySync { conversations: vec![conversation(SAM, 0, vec![past("1", None, t - 100, text("cleared")), past("2", None, t - 50, text("deleted")), past("3", None, t, text("stays"))])] });
            s.wa_history(ACCT, &me(), &h).unwrap();
        };
        // By the id it had then, too: the number comes later.
        s.wa_clear(ACCT, SAM_LID, &Span { through: (t - 100) * 1000 + 999, with: vec![] }, false).unwrap();
        s.remove_message(ACCT, SAM_LID, "2").unwrap();
        s.wa_call(ACCT, &[], &[(SAM_LID.into(), SAM.into())]).unwrap();
        all(&s);
        assert_eq!(shown(&s, SAM), ["stays"]);
        get(&s, &[msg(SAM, SAM, "1", t - 100, text("cleared")), msg(SAM, SAM, "4", t + 1, text("new"))]);
        assert_eq!(shown(&s, SAM), ["stays", "new"]);
        // Gone from here with the account, that as well.
        s.forget(ACCT).unwrap();
        all(&s);
        assert_eq!(shown(&s, SAM).len(), 3);
    }

    #[test]
    fn of_two_in_the_second_a_chat_was_cleared_only_the_one_meant_goes() {
        let s = store();
        let t = now();
        let meant = Span { through: t * 1000 - 1, with: vec!["1".into()] };
        get(&s, &[msg(SAM, SAM, "0", t - 5, text("before")), msg(SAM, SAM, "1", t, text("last seen")), msg(SAM, SAM, "2", t, text("a moment later"))]);
        s.wa_read(ACCT, SAM, &Read::Until(meant.clone())).unwrap();
        s.wa_archived(ACCT, SAM, &meant).unwrap();
        assert!(chat(&s, SAM).unread && !chat(&s, SAM).done);
        s.wa_clear(ACCT, SAM, &meant, true).unwrap();
        assert_eq!(shown(&s, SAM), ["a moment later"]);
        // The phone's clock is ten minutes fast.
        s.wa_clear(ACCT, SAM, &Span { through: (t + 600) * 1000, with: vec![] }, false).unwrap();
        get(&s, &[msg(SAM, SAM, "3", t + 5, text("just now"))]);
        assert_eq!(shown(&s, SAM), ["just now"]);
    }

    #[test]
    fn a_change_that_came_under_a_hidden_id_finds_its_message_under_the_number() {
        let s = store();
        let t = now();
        get(&s, &[msg(SAM_LID, SAM_LID, "r", t, revoke("1"))]);
        s.wa_call(ACCT, &[], &[(SAM_LID.into(), SAM.into())]).unwrap();
        get(&s, &[msg(SAM, SAM, "1", t - 5, text("regretted"))]);
        assert_eq!(shown(&s, SAM), ["(deleted)"]);
    }

    #[test]
    fn my_message_reads_what_came_before_it_and_not_after() {
        let s = store();
        let t = now();
        get(&s, &[msg(SAM, SAM, "1", t - 9, text("coming?")), msg(SAM, SAM, "3", t, text("hurry up"))]);
        // Confirmed late, or recovered from the phone.
        get(&s, &[msg(SAM, ME, "2", t - 5, text("yes"))]);
        assert_eq!((chat(&s, SAM).unread, chat(&s, SAM).preview.as_str()), (true, "hurry up"));
        let mine = s.message(ACCT, SAM, "2").unwrap().unwrap();
        s.sent(ACCT, SAM, "local", &mine, "yes").unwrap();
        assert_eq!((chat(&s, SAM).unread, chat(&s, SAM).preview.as_str()), (true, "hurry up"));
        get(&s, &[msg(SAM, ME, "4", t + 1, text("on my way"))]);
        assert!(!chat(&s, SAM).unread);
    }

    #[test]
    fn nothing_is_stored_for_an_account_thats_gone() {
        let s = store();
        let t = now();
        get(&s, &[msg(SAM, SAM, "1", t, text("hi"))]);
        let mine = s.message(ACCT, SAM, "1").unwrap().unwrap();
        let id = s.links(SERVICE).unwrap()[0].id;
        s.link_gone(id).unwrap();
        s.forget(ACCT).unwrap();
        // All of it was on its way when the user deleted everything.
        s.sent(ACCT, SAM, "local", &mine, "hi").unwrap();
        s.set_draft(ACCT, SAM, Some(&serde_json::json!({ "text": "hm" }))).unwrap();
        let out = serde_json::from_value(serde_json::json!({ "text": "x", "mentions": [], "images": [], "quote": null })).unwrap();
        assert!(s.queue(ACCT, SAM, "l", &out, 1).is_err());
        assert!(s.open_with(ACCT, SAM).is_err() && s.mute_until(ACCT, SAM, (true, None)).is_err() && s.react_here(ACCT, SAM, "1", "x", None).is_err());
        s.with(|c| {
            for table in ["messages", "chats", "drafts", "outbox", "set_up", "reactions"] {
                assert_eq!(c.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get::<_, i64>(0))?, 0, "{table}");
            }
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn whats_new_after_being_unlinked_a_while_is_unread() {
        let s = store();
        let t = now();
        get(&s, &[msg(SAM, SAM, "1", t - 100, text("old"))]);
        s.set_unread(ACCT, SAM, false).unwrap();
        s.wa_history(ACCT, &me(), &built!(wa::HistorySync { conversations: vec![conversation(SAM, 1, vec![past("1", Some(SAM), t - 100, text("old")), past("2", Some(SAM), t, text("missed"))])] })).unwrap();
        assert!(chat(&s, SAM).unread);
        // The same again, after it was read here.
        s.set_unread(ACCT, SAM, false).unwrap();
        s.wa_history(ACCT, &me(), &built!(wa::HistorySync { conversations: vec![conversation(SAM, 1, vec![past("2", Some(SAM), t, text("missed"))])] })).unwrap();
        assert!(!chat(&s, SAM).unread);
    }

    #[test]
    fn a_reaction_taken_back_within_the_second_stays_off() {
        let s = store();
        let t = now();
        let at = |emoji: &str, ms: i64| {
            let mut m = react("1", emoji);
            m.reaction_message.as_option_mut().unwrap().sender_timestamp_ms = Some(ms);
            msg(SAM, KIM, &format!("r{ms}"), ms / 1000, m)
        };
        let seen = |s: &Store| s.message(ACCT, SAM, "1").unwrap().unwrap().reactions.into_iter().map(|r| r.emoji).collect::<Vec<_>>();
        get(&s, &[msg(SAM, SAM, "1", t, text("hi")), at("👍", t * 1000 + 100), at("", t * 1000 + 700)]);
        get(&s, &[at("👍", t * 1000 + 100)]);
        assert!(seen(&s).is_empty());
        // Mine count as given, though this PC's clock runs behind.
        s.react_here(ACCT, SAM, "1", "❤️", Some((t + 50) * 1000)).unwrap();
        s.react_here(ACCT, SAM, "1", "😆", Some(t * 1000)).unwrap();
        assert_eq!(seen(&s), ["😆"]);
    }

    #[test]
    fn waiting_for_a_message_ends_when_its_time_was_up_before_it_came() {
        let s = store();
        let t = now();
        s.wa_unreadable(ACCT, &me(), &msg(SAM, SAM, "1", t - 100, wa::Message::default()), false).unwrap();
        assert_eq!(get(&s, &[Incoming { vanish: Some(60), ..msg(SAM, SAM, "1", t - 100, text("gone")) }]), [SAM]);
        assert!(shown(&s, SAM).is_empty());
    }

    #[test]
    fn linking_the_same_phone_again_carries_on() {
        let s = store();
        get(&s, &[msg(SAM, SAM, "1", now(), text("kept"))]);
        let first = s.links(SERVICE).unwrap()[0].id;
        s.save_link_keys(first, &[1]).unwrap();
        s.link_stopped(first, false, Some(("unlinked", "why"))).unwrap();
        assert_eq!((s.links(SERVICE).unwrap()[0].stopped.clone(), s.link_keys(first).unwrap()), (Some(("unlinked".into(), "why".into())), None));
        let again = s.new_link(SERVICE).unwrap();
        assert_eq!(s.links(SERVICE).unwrap().len(), 1, "one being linked isn't listed");
        assert_eq!(s.wa_linked(again, &me()).unwrap(), Some(first));
        assert_eq!(s.links(SERVICE).unwrap(), [Linked { id: again, acct: ACCT.into(), linked: true, stopped: None }]);
        assert_eq!(shown(&s, SAM), ["kept"]);
        // Given up halfway: cleared away at the next start.
        let abandoned = s.new_link(SERVICE).unwrap();
        assert_eq!(s.abandoned_links(SERVICE).unwrap(), [abandoned]);
        // Forgotten: nothing stays.
        s.forget(ACCT).unwrap();
        assert!(s.chats(ACCT).unwrap().is_empty() && s.search(ACCT, "kept", 5).unwrap().is_empty());
    }

    #[test]
    fn people_are_found_by_name_or_number() {
        let s = store();
        s.wa_call(
            ACCT,
            &[Called { id: SAM.into(), saved: Some("Sam Carter".into()), push: None, number: None }, Called { id: KIM.into(), saved: None, push: Some("Kim 100%".into()), number: None }, Called { id: ME.into(), saved: None, push: Some("Samuel me".into()), number: None }, Called { id: CREW.into(), saved: Some("Samba".into()), push: None, number: None }],
            &[],
        )
        .unwrap();
        let find = |q: &str| s.wa_people(ACCT, q).unwrap().into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!((find("sam"), find("00%"), find("%"), find("0003")), (vec!["Sam Carter".to_string()], vec!["Kim 100%".into()], vec!["Kim 100%".into()], vec!["Kim 100%".into()]));
        // Opening a chat twice is the same chat.
        assert_eq!((s.open_with(ACCT, SAM).unwrap(), s.open_with(ACCT, SAM).unwrap(), s.chats(ACCT).unwrap().len()), (SAM.into(), SAM.into(), 1));
        assert!(!chat(&s, SAM).done);
    }

    #[test]
    fn nothing_is_accepted_that_wouldnt_last() {
        assert!(!store().durable(), "in memory");
        let dir = std::env::temp_dir().join(format!("peetmail-wa-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mail = dir.join("peetmail.db");
        assert!(Store::beside(Some(&mail)).durable());
        // From a newer PeetMail: chat works from memory, and this file isn't touched.
        rusqlite::Connection::open(dir.join("chat.db")).unwrap().pragma_update(None, "user_version", 99).unwrap();
        assert!(!Store::beside(Some(&mail)).durable());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
