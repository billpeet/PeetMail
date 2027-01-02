//! Mail for agents: finding it, and reading it as text. Nothing here changes any.

use std::time::Duration;

use peetmail_cli::{at_most, Code, Drafts, Failure, Mailbox, People, Search, Thread};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use tokio::task::JoinSet;

use super::access::{Access, Message};
use super::{text, Answered};
use crate::context::Core;
use crate::db::{self, Cursor, MessageRow, Scope};
use crate::drafts::{self, DraftDoc, SavedDraft};
use crate::error::{AppError, Result};
use crate::query;
use crate::state::AppState;

/// The most of a message's text in one answer, and when it's the only one (`start_of`).
pub(super) const TEXT: usize = 8_000;
pub(super) const TEXT_ALONE: usize = 20_000;
/// Messages in one answer, at most.
const MESSAGES: usize = 10;
/// Drafts in one answer.
const DRAFTS: usize = 30;
/// The longest line of addresses, or a subject, and the most files of one.
pub(super) const LINE: usize = 1_000;
pub(super) const FILES: usize = 15;
/// How much of each one's text is listed.
const DRAFT_TEXT: usize = 700;
/// Recipients that are listed.
const RECIPIENTS: usize = 10;
/// How long fetching messages that aren't on this PC yet may take, altogether.
const FETCH: Duration = Duration::from_secs(45);
/// How long looking for hidden text behind previews may take, altogether.
const CHECK: Duration = Duration::from_secs(5);
/// About how long Outlook's and Gmail's previews are.
const PREVIEW: usize = 200;

fn message_id(id: i64) -> String {
    format!("msg:{id}")
}

fn account_id(id: i64) -> String {
    format!("mail:{id}")
}

/// The mail on this PC goes back to this day.
fn since(state: &AppState) -> Result<String> {
    Ok((chrono::Local::now() - chrono::Duration::days(state.cache_limits()?.cache_days)).format("%Y-%m-%d").to_string())
}

/// The accounts, and how far back their mail goes.
pub fn accounts(state: &AppState, access: &Access) -> Result<(Vec<Value>, String)> {
    let all = state.db.with(|c| {
        let mut all = Vec::new();
        for a in db::list_accounts(c)?.into_iter().filter(|a| access.allows_mail(a.id)) {
            let (_, unread) = db::count_threads(c, Scope::Inbox, &query::only_accounts(query::compile(""), &[a.id]))?;
            let checked: Option<String> = c.query_row("SELECT mail_checked_at FROM accounts WHERE id = ?1", [a.id], |r| r.get(0)).optional()?.flatten();
            all.push(json!({
                "account": account_id(a.id), "address": a.email, "name": a.display_name, "signedIn": a.signed_in, "shared": a.shared_via.is_some(),
                "unreadInInbox": unread, "checkedAt": checked,
            }));
        }
        Ok(all)
    })?;
    Ok((all, since(state)?))
}

fn mailbox(m: Mailbox) -> db::Mailbox {
    match m {
        Mailbox::Inbox => db::Mailbox::Inbox,
        Mailbox::Done => db::Mailbox::Done,
        Mailbox::Sent => db::Mailbox::Sent,
        Mailbox::Snoozed => db::Mailbox::Snoozed,
        Mailbox::All => db::Mailbox::All,
        Mailbox::Trash => db::Mailbox::Trash,
        Mailbox::Junk => db::Mailbox::Junk,
    }
}

pub async fn search(state: &AppState, access: &Access, r: &Search) -> Answered {
    let accounts = access.mail(r.account.as_ref())?;
    let limit = at_most(r.limit, 20, 100);
    let cursor = match &r.cursor {
        None => None,
        Some(c) => Some(c.split_once('|').and_then(|(at, id)| Some(Cursor { sort_at: at.into(), message_id: id.parse().ok()? })).ok_or_else(|| Failure::new(Code::Usage, "That cursor isn't one from an earlier answer's `next`."))?),
    };
    let mailbox = mailbox(r.mailbox);
    let filter = query::only_accounts(query::compile(&r.query), &accounts);
    let (mut found, places, more, bodies) = state.db.with(|c| {
        // One more, to see whether there is.
        let mut rows = db::list_threads(c, mailbox.scope(), &filter, cursor.as_ref(), limit as i64 + 1)?;
        let more = rows.len() > limit;
        rows.truncate(limit);
        let places: Vec<String> = rows.iter().map(|t| format!("{}|{}", t.sort_at, t.message_id)).collect();
        let ids: Vec<i64> = rows.iter().map(|t| t.message_id).collect();
        let found = rows.into_iter().map(|t| {
            let newest = db::newest_message(c, t.account_id, &t.conversation_id, Some(mailbox))?.unwrap_or(t.message_id);
            let mut row = json!({
                "message": message_id(t.message_id), "newest": message_id(newest), "account": account_id(t.account_id), "subject": super::start_of(&t.subject, LINE),
                "from": person(t.from_name, t.from_address), "at": t.received_at, "preview": t.preview,
                "unread": t.unread_count > 0, "flagged": t.is_flagged, "attachments": t.has_attachments,
            });
            if let Some(to) = t.sent_to {
                row["to"] = to.into();
            }
            if t.no_reply {
                row["nobodyReplied"] = true.into();
            }
            Ok(row)
        });
        let found = found.collect::<Result<Vec<_>>>()?;
        // Not `get_body`, which keeps what it's asked for longer.
        let mut body = c.prepare_cached("SELECT html FROM message_bodies WHERE message_id = ?1")?;
        let bodies = ids.iter().map(|id| Ok(body.query_row([id], |r| r.get::<_, String>(0)).optional()?)).collect::<Result<Vec<_>>>()?;
        Ok((found, places, more, bodies))
    })?;
    check_previews(&mut found, bodies).await;
    // After that: it can make them longer.
    let more = super::fit(&mut found) || more;
    let next = places.into_iter().nth(found.len().saturating_sub(1)).filter(|_| more);
    Ok(json!({ "conversations": found, "next": next, "since": since(state)? }))
}

/// A preview is Outlook's or Gmail's own, and can have text in it that's hidden in the message.
/// Where the message is on this PC that's looked into, and the preview made from what shows.
/// The others say that nobody looked.
async fn check_previews(found: &mut [Value], bodies: Vec<Option<String>>) {
    let mut reading = JoinSet::new();
    for (i, html) in bodies.into_iter().enumerate() {
        found[i]["previewUnchecked"] = true.into();
        if let Some(html) = html {
            reading.spawn_blocking(move || (i, text::read(&html, false)));
        }
    }
    // One that takes longer than that keeps saying so.
    let _ = tokio::time::timeout(CHECK, async {
        while let Some(done) = reading.join_next().await {
            let Ok((i, t)) = done else { continue };
            if let Some(row) = found[i].as_object_mut() {
                row.remove("previewUnchecked");
            }
            if t.hidden || t.unsure {
                let shows = t.text.split_whitespace().collect::<Vec<_>>().join(" ");
                found[i]["preview"] = shows.chars().take(PREVIEW).collect::<String>().into();
            }
            if t.hidden {
                found[i]["hiddenTextLeftOut"] = true.into();
            }
            if t.unsure {
                found[i]["mayHaveHiddenText"] = true.into();
            }
        }
    })
    .await;
}

fn person(name: Option<String>, address: Option<String>) -> Value {
    json!({ "name": name, "address": address })
}

pub async fn thread(core: &Core, access: &Access, r: &Thread) -> Answered {
    let state = core.state();
    let (at, mut messages, newest) = state.db.with(|c| Ok(conversation(c, access, r)))??;
    let last = messages.last().map(|m| m.subject.clone()).unwrap_or_default();
    let mut earlier = messages.len() > MESSAGES;
    messages.drain(..messages.len().saturating_sub(MESSAGES));
    // What's passed on with a message isn't in the conversation already.
    let ids = messages.iter().map(|m| (m.id, r.quotes || text::is_forward(&m.subject))).collect();
    let mut bodies = bodies(core, ids).await;

    // The newest first, for as long as there's room.
    let (mut shown, mut room) = (Vec::new(), super::ROOM);
    while let Some(m) = messages.pop() {
        let most = if r.only { TEXT_ALONE } else { TEXT };
        let body = bodies.iter().position(|(id, _)| *id == m.id).map(|i| bodies.swap_remove(i).1);
        let message = Value::Object(message(m, body, r, most));
        let long = super::length(&message);
        if long > room && !shown.is_empty() {
            earlier = true;
            break;
        }
        room = room.saturating_sub(long);
        shown.push(message);
    }
    shown.reverse();
    Ok(json!({ "account": account_id(at.account), "subject": super::start_of(&last, LINE), "newest": message_id(newest), "earlier": earlier && !r.only, "messages": shown }))
}

/// Trash or Junk, if that's the role of this folder.
pub fn hidden_mailbox(role: Option<&str>) -> Option<db::Mailbox> {
    match role {
        Some("deleteditems") => Some(db::Mailbox::Trash),
        Some(db::JUNK_ROLE) => Some(db::Mailbox::Junk),
        _ => None,
    }
}

/// The messages a request is about, oldest first, and the newest one of the conversation.
fn conversation(c: &Connection, access: &Access, r: &Thread) -> std::result::Result<(Message, Vec<MessageRow>, i64), Failure> {
    let at = access.message(c, &r.message)?;
    // As the view it's in shows it: with what's in Trash or Junk, if that's where it is.
    let from = hidden_mailbox(at.folder.as_deref());
    let mut messages = db::get_thread(c, at.account, &at.conversation, from)?;
    let newest = messages.last().map_or(at.id, |m| m.id);
    if r.only {
        messages.retain(|m| m.id == at.id);
    } else if let Some(before) = &r.before {
        let before = access.message(c, before)?.id;
        let end = messages.iter().position(|m| m.id == before).ok_or_else(|| Failure::new(Code::NotFound, "The message given with --before isn't in that conversation."))?;
        messages.truncate(end);
    }
    Ok((at, messages, newest))
}

type Body = (i64, Result<text::Text>);

/// The messages' text, from this PC or their server. Fetching it there doesn't mark them read,
/// and pictures on the web aren't loaded.
async fn bodies(core: &Core, ids: Vec<(i64, bool)>) -> Vec<Body> {
    let mut fetching = JoinSet::new();
    for (id, quotes) in ids {
        let core = core.clone();
        fetching.spawn(async move {
            let text = match crate::mail::message_body(core.state(), id).await {
                // Not where other things wait for it: a huge message takes a while.
                Ok(html) => tokio::task::spawn_blocking(move || text::read(&html, quotes)).await.map_err(|_| AppError::Other("it can't be read".into())),
                Err(e) => Err(e),
            };
            (id, text)
        });
    }
    let mut all = Vec::new();
    // What isn't here by then is left out, and says so.
    let _ = tokio::time::timeout(FETCH, async {
        while let Some(done) = fetching.join_next().await {
            all.extend(done);
        }
    })
    .await;
    all
}

fn message(m: MessageRow, body: Option<Result<text::Text>>, r: &Thread, most: usize) -> Map<String, Value> {
    let mut out = Map::new();
    let mut put = |key: &str, value: Value| out.insert(key.into(), value);
    put("message", message_id(m.id).into());
    put("at", m.received_at.into());
    put("from", person(m.from_name, m.from_address));
    for (key, people) in [("to", m.to), ("cc", m.cc)] {
        let all = people.as_array().cloned().unwrap_or_default();
        if all.len() > RECIPIENTS {
            put(&format!("{key}Count"), all.len().into());
        }
        if key == "to" || !all.is_empty() {
            put(key, all.into_iter().take(RECIPIENTS).collect());
        }
    }
    put("subject", super::start_of(&m.subject, LINE).into());
    put("in", (if m.folder_role.is_empty() { "folder" } else { &m.folder_role }).into());
    put("unread", (!m.is_read).into());
    put("flagged", m.is_flagged.into());
    put("attachments", m.has_attachments.into());
    match body {
        Some(Ok(text)) => put_text(&mut out, text, if r.only { r.offset } else { 0 }, most),
        other => {
            let why = other.map_or_else(|| "it took too long".into(), |e| e.err().map_or_else(String::new, |e| e.to_string()));
            put("preview", m.preview.into());
            put("mayHaveHiddenText", true.into());
            put("problem", format!("Its text couldn't be fetched: {why}").into());
        }
    }
    out
}

/// A part of a text, where the next one starts, and what was left out.
pub(super) fn put_text(out: &mut Map<String, Value>, t: text::Text, offset: u32, most: usize) {
    let from = t.text.char_indices().nth(offset as usize).map_or(t.text.len(), |(i, _)| i);
    let part = super::start_of(&t.text[from..], most);
    let (long, end) = (t.text.chars().count(), (offset as usize).saturating_add(part.chars().count()));
    out.insert("text".into(), part.into());
    if from + part.len() < t.text.len() {
        out.insert("nextOffset".into(), end.into());
        out.insert("length".into(), long.into());
    }
    if t.quotes {
        out.insert("quotesLeftOut".into(), true.into());
    }
    if t.hidden {
        out.insert("hiddenTextLeftOut".into(), true.into());
    }
    if t.unsure {
        out.insert("mayHaveHiddenText".into(), true.into());
    }
}

pub fn drafts(state: &AppState, access: &Access, r: &Drafts) -> Answered {
    let accounts = access.mail(r.account.as_ref())?;
    let (mut found, more, places) = state.db.with(|c| {
        let one = match &r.draft {
            None => None,
            Some(id) => match access.draft(c, id) {
                Ok(id) => Some(id),
                Err(e) => return Ok(Err(e)),
            },
        };
        let mut all = drafts::list(c)?;
        all.retain(|d| accounts.contains(&d.account_id) && one.is_none_or(|one| d.id == one));
        // By when they were saved: one that's sent or changed meanwhile doesn't move the others.
        all.retain(|d| r.cursor.is_none_or(|c| d.seq < c));
        let more = all.len() > DRAFTS;
        all.truncate(DRAFTS);
        let places: Vec<i64> = all.iter().map(|d| d.seq).collect();
        all.into_iter().map(|d| draft(c, access, d, one.map(|_| r.offset))).collect::<Result<Vec<_>>>().map(|d| Ok((d, more, places)))
    })??;
    let more = super::fit(&mut found) || more;
    Ok(json!({ "drafts": found, "next": places.get(found.len().saturating_sub(1)).filter(|_| more) }))
}

/// The one an agent has just written.
pub fn one_draft(c: &Connection, access: &Access, id: i64) -> Result<Value> {
    let d = drafts::list(c)?.into_iter().find(|d| d.id == id).ok_or_else(|| AppError::Other("the draft is gone".into()))?;
    draft(c, access, d, Some(0))
}

/// `alone`: it's the only one, from this far into its text.
fn draft(c: &Connection, access: &Access, d: SavedDraft, alone: Option<u32>) -> Result<Value> {
    let DraftDoc { kind, reference_message_id, to, cc, bcc, subject, body, html, attachments, imported, .. } = d.draft;
    // The one it answers can be in another account, when its From was changed.
    let answers = reference_message_id.and_then(|id| db::message_remote(c, id).transpose()).transpose()?.filter(|(account, _)| access.allows_mail(*account)).and(reference_message_id);
    let mut out = Map::new();
    let (files_in_all, attachments) = (attachments.len(), attachments.into_iter().take(FILES));
    let files: Vec<Value> = attachments.map(|f| json!({ "name": f.name, "size": f.size })).collect();
    for (key, value) in [
        ("draft", format!("draft:{}", d.id).into()),
        ("account", account_id(d.account_id).into()),
        ("kind", serde_json::to_value(kind)?),
        ("answers", answers.map(message_id).into()),
        ("savedAt", d.updated_at.into()),
        ("version", d.seq.into()),
        ("subject", super::start_of(&subject, LINE).into()),
        ("files", files.into()),
    ] {
        out.insert(key.into(), value);
    }
    for (key, people) in [("to", to), ("cc", cc), ("bcc", bcc)] {
        let shown = super::start_of(&people, LINE);
        out.insert(key.into(), shown.into());
        if shown.len() < people.len() {
            out.insert(format!("{key}Count"), people.split([',', ';']).filter(|p| !p.trim().is_empty()).count().into());
        }
    }
    if files_in_all > FILES {
        out.insert("filesCount".into(), files_in_all.into());
    }
    let (text, signature) = if html.is_empty() {
        (text::Text { text: body, ..text::Text::default() }, String::new())
    } else if imported {
        (text::read(&html, true), String::new())
    } else {
        super::drafts::without_signature(&html)
    };
    // By itself: an agent that changes the text gives all of it back, and it would be in there twice.
    if !signature.is_empty() {
        out.insert("signature".into(), super::start_of(&signature, DRAFT_TEXT).into());
    }
    let most = if alone.is_some() { TEXT_ALONE } else { DRAFT_TEXT };
    put_text(&mut out, text, alone.unwrap_or(0), most);
    Ok(out.into())
}

pub fn people(state: &AppState, access: &Access, r: &People) -> Answered {
    let accounts = access.mail(None)?;
    let found = state.db.with(|c| db::suggest_contacts(c, r.text.trim(), 20, Some(&accounts)))?;
    let found: Vec<Value> = found.into_iter().map(|p| json!({ "name": p.name, "address": p.address, "from": p.source })).collect();
    Ok(json!({ "people": found }))
}
