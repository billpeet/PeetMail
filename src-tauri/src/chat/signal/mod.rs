//! Signal, as a linked device of the user's phone. A program of its own (signal-helper/) does
//! the talking, because Signal's library and the client around it are AGPL-3.0; PeetMail
//! starts it and speaks to it in lines of JSON (wire.rs). See docs/CHAT.md.
//!
//! Like WhatsApp it hands messages over once and keeps none. What arrives (link.rs) is stored
//! for good (db.rs) before Signal hears it did, and everything the window asks for comes from
//! there. Only what the user does goes out.

mod db;
pub(super) mod link;
pub(super) mod parse;
pub(super) mod wire;

use std::sync::Arc;

use base64::Engine;
use serde_json::{json, Value};
use tauri::AppHandle;

use db::Original;
use link::Session;
use parse::{id_of, PICTURE};
use wire::{Edit, File, Msg, Quoted, Said, Target};

use super::bridge;
use super::kept::Linked;
use super::live::{self, Phase};
use super::model::{Chat, Edited, Message, Outgoing, Person};
use super::phone::{self, jpeg};
use super::provider::{AccountId, ChatAccount, Provider};
use crate::error::{AppError, Result};
use crate::state::AppState;

pub use link::start;

/// Its name in the store.
pub const SERVICE: &str = "signal";

/// How long Signal's apps take changes to a message for.
const EDITABLE_MS: i64 = 24 * 3_600_000;
const DELETABLE_MS: i64 = 24 * 3_600_000;
/// In UTF-8, as the program counts too.
const MAX_TEXT: usize = 64 * 1024;
const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const PICTURE_SIDE: u32 = 2048;
/// The most a file in a message may weigh, on its way here: what Signal's apps stop at.
const MAX_FILE: u64 = 105 * 1024 * 1024;

fn other(text: &str) -> AppError {
    AppError::Other(text.into())
}

pub(super) fn account(id: i64) -> AccountId {
    AccountId { provider: Provider::Signal, id }
}

/// Every phone that is or was linked. Those that aren't any more still show their messages.
pub fn accounts(state: &AppState) -> Result<Vec<ChatAccount>> {
    let one = |a: Linked| {
        let name = state.chats.sg_number(&a.acct)?;
        Ok(ChatAccount { id: account(a.id), provider: Provider::Signal, name, connected: true, unlinked: !a.linked, unread: state.chats.unread(&a.acct)?, bridged: a.bridge.is_some(), bridgeable: a.bridge.is_none() && a.linked && bridge::on() })
    };
    state.chats.links(SERVICE)?.into_iter().map(one).collect()
}

pub fn key_of(state: &AppState, id: i64) -> Result<String> {
    Ok(state.chats.link(SERVICE, id)?.ok_or_else(|| other("that Signal account isn't here any more"))?.acct)
}

/// Whether a phone can be linked: to a chat bridge, or with the program that talks to Signal,
/// which not every copy of PeetMail comes with.
pub fn offered() -> bool {
    bridge::on() || link::helper().is_some()
}

/// Starts linking a phone: to the chat bridge, if there is one.
pub fn link(app: &AppHandle) -> Result<i64> {
    if bridge::on() { bridge::link(app, Provider::Signal) } else { link::link(app) }
}

pub fn cancel(id: i64) {
    link::cancel_link(id);
    bridge::cancel_link(id);
}

/// Takes PeetMail off the phone's list of linked devices, and with `forget` its messages off
/// this PC. Returns what the user still has to do, if anything.
pub async fn unlink(app: &AppHandle, state: &AppState, id: i64, forget: bool) -> Result<Option<String>> {
    // Not while it's being changed over to the chat bridge: what's deleted here would come back.
    let _one = bridge::settling().await;
    let acct = key_of(state, id)?;
    let was_linked = state.chats.link(SERVICE, id)?.is_some_and(|a| a.linked);
    let bridged = bridge::of(state, id).is_some();
    let mut confirmed = !was_linked;
    if let Some(s) = link::session(id) {
        confirmed = s.unlink().await;
        s.end();
    } else {
        let files = app.clone();
        tauri::async_runtime::spawn(async move { phone::delete_file(&files, SERVICE, id).await });
    }
    if forget {
        // Or they'd all come back from the chat bridge, if that has the same phone.
        state.chats.ignore_logs(&acct, true)?;
        // The row first: without it nothing more can be stored under the account.
        state.chats.link_gone(id)?;
        state.chats.forget(&acct)?;
        live::set_status(app, account(id), Phase::Off, None);
    } else {
        state.chats.link_stopped(id, false, Some(("unlinked", link::UNLINKED)))?;
        live::set_status(app, account(id), Phase::Problem, Some(link::UNLINKED.into()));
        if !bridged {
            // If the chat bridge has that phone too, it goes on from there.
            bridge::refresh();
        }
    }
    Ok((!confirmed).then(|| "Signal didn't confirm it. On your phone, look under Settings → Linked devices, and unlink PeetMail if it's still there.".into()))
}

/// Connects again after it stopped. Once the phone has let go of it that takes linking anew.
pub async fn connect(app: &AppHandle, state: &AppState, id: i64) -> Result<()> {
    if !state.chats.link(SERVICE, id)?.is_some_and(|a| a.linked) {
        return Err(other(link::UNLINKED));
    }
    if let Some(acct) = bridge::of(state, id) {
        return bridge::connect(&acct).await;
    }
    link::connect(app, id);
    Ok(())
}

/// The connection, for something the user wants done now.
fn online(state: &AppState, id: i64) -> Result<Arc<Session>> {
    link::session(id).filter(|_| live::status(state, account(id)).state == Phase::Live).ok_or_else(|| other("PeetMail isn't connected to Signal at the moment."))
}

pub fn check(message: &Outgoing) -> Result<()> {
    if message.text.len() > MAX_TEXT {
        return Err(other("That's too long for one Signal message."));
    }
    if message.images.iter().map(|i| i.data.len() / 4 * 3).sum::<usize>() > MAX_IMAGE_BYTES {
        return Err(other("Those pictures are too big to send: 16 MB at most in one message."));
    }
    Ok(())
}

/// Text as it goes out, and as it's kept: with the people named in it.
fn written(out: &Outgoing) -> Said {
    let people: Vec<(String, String)> = out.mentions.iter().map(|m| (m.name.clone(), m.id.clone())).collect();
    let (text, ranges) = parse::mentions(&out.text.trim().replace("\r\n", "\n"), &people);
    Said { text, ranges, ..Said::default() }
}

/// What a message being answered looks like above the answer.
fn quoted(o: &Original, at: i64) -> Quoted {
    // As much as Signal's own apps bring along; they have the message itself.
    let text: String = o.said.text.chars().take(1000).collect();
    let end = text.encode_utf16().count();
    let ranges = o.said.ranges.iter().filter(|r| r.start.saturating_add(r.length) <= end).cloned().collect();
    Quoted { from: o.from.clone(), at, text, ranges, kind: o.said.files.first().map(|f| f.kind.clone()).unwrap_or_default() }
}

pub async fn post(state: &AppState, id: i64, chat_id: &str, outbox: &str, out: &Outgoing) -> Result<Message> {
    let session = online(state, id)?;
    let acct = key_of(state, id)?;
    let me = state.chats.sg_me(&acct)?;
    let chat_id = state.chats.chat_id_now(&acct, chat_id)?;
    let at = state.chats.queued_at(outbox)?;
    let sent_id = id_of(&me, at);
    // An earlier try got this far.
    if let Some(there) = state.chats.message(&acct, &chat_id, &sent_id)? {
        return Ok(there);
    }
    let timer = state.chats.sg_timer(&acct, &chat_id)?;
    let mut said = Said { lasts: timer.lasts, version: timer.version, ..written(out) };
    if let Some(q) = &out.quote {
        // Quoting one that's gone would only be possible with words nobody can check.
        let o = state.chats.sg_original(&acct, &chat_id, &q.message_id)?.ok_or_else(|| other("The message you're answering isn't there any more. Take the quote off and send again."))?;
        said.quote = Some(quoted(&o, state.chats.sg_latest(&acct, &q.message_id)?));
    }
    let mut images = Vec::new();
    for i in &out.images {
        let i = i.clone();
        let j = tokio::task::spawn_blocking(move || jpeg(&i, PICTURE_SIDE)).await.map_err(|e| AppError::Other(e.to_string()))??;
        images.push(json!({ "data": base64::engine::general_purpose::STANDARD.encode(j.data), "type": "image/jpeg", "width": j.width, "height": j.height }));
    }
    let sent = session.line.wants("send", json!({ "chat": chat_id, "at": at, "text": said.text, "ranges": said.ranges, "quote": said.quote, "images": images, "timer": timer })).await?;
    said.files = serde_json::from_value(sent["files"].clone()).unwrap_or_default();
    // It may have waited in the outbox for longer than it lasts: that counts from now.
    let m = Msg { chat: chat_id.clone(), from: me.clone(), at, said: Some(said), began: super::now(), ..Msg::default() };
    if let Err(e) = state.chats.sg_receive(&acct, &me, &m) {
        log::error!("Signal: a sent message wasn't stored: {e}");
        // Nobody gets it twice: it goes by the same time.
        return Err(other("It was sent, but PeetMail couldn't save it here. Try again to keep it: nobody gets it twice."));
    }
    missed(state, &session, &acct, &me, (&chat_id, at), &sent, "The last message");
    if let Some(shown) = state.chats.message(&acct, &chat_id, &sent_id)? {
        return Ok(shown);
    }
    let content = parse::read(m.said.as_ref().unwrap_or(&Said::default()), &format!("{PICTURE}{chat_id}/{sent_id}"), &me);
    Ok(Message { from_name: "You".into(), ..super::content::message(content, sent_id, &me, true, at) })
}

/// Says so in the group when something didn't get to everybody in it. It isn't sent again by
/// itself: most have it.
fn missed(state: &AppState, session: &Session, acct: &str, me: &str, (chat, at): (&str, i64), got: &Value, what: &str) {
    let text = match got["missed"].as_u64().unwrap_or_default() {
        0 => return,
        1 => format!("{what} didn't reach one person in this group"),
        n => format!("{what} didn't reach {n} people in this group"),
    };
    match state.chats.sg_missed(acct, me, chat, at, text) {
        Ok(()) => session.tell(&[chat.to_string()]),
        Err(e) => log::error!("Signal: {e}"),
    }
}

/// One of my messages, to change or delete, and the time it goes by.
fn own(state: &AppState, acct: &str, chat_id: &str, message_id: &str) -> Result<(Original, i64)> {
    let o = state.chats.sg_original(acct, chat_id, message_id)?.filter(|o| o.mine).ok_or_else(|| other("That message can't be changed."))?;
    let latest = state.chats.sg_latest(acct, message_id)?;
    Ok((o, latest))
}

pub async fn edit(state: &AppState, id: i64, chat_id: &str, message_id: &str, text: &str) -> Result<Edited> {
    let session = online(state, id)?;
    let acct = key_of(state, id)?;
    let me = state.chats.sg_me(&acct)?;
    let chat_id = state.chats.chat_id_now(&acct, chat_id)?;
    let (o, latest) = own(state, &acct, &chat_id, message_id)?;
    if o.at < super::now() - EDITABLE_MS {
        return Err(other("Signal only lets you change a message in the first 24 hours."));
    }
    // After the last change, also when the phone that made it is ahead.
    let (at, text) = (super::now().max(latest + 1), text.trim().replace("\r\n", "\n"));
    let new = Said { text: text.clone(), lasts: o.said.lasts, version: o.said.version, ..Said::default() };
    let target = Target { from: me.clone(), at: latest, admin: false };
    let sent = session.line.wants("edit", json!({ "chat": chat_id, "at": at, "target": target, "text": text, "timer": { "lasts": new.lasts, "version": new.version } })).await?;
    state.chats.sg_receive(&acct, &me, &Msg { chat: chat_id.clone(), from: me.clone(), at, edit: Some(Edit { at: latest, new }), ..Msg::default() })?;
    missed(state, &session, &acct, &me, (&chat_id, at), &sent, "The change to a message");
    Ok(Edited { html: parse::rich(&text, &[], &me), edit_text: Some(text) })
}

/// Deletes one of my messages for everyone. Signal has no way back from that.
pub async fn delete(state: &AppState, id: i64, chat_id: &str, message_id: &str, undo: bool) -> Result<()> {
    if undo {
        return Err(other("Signal can't bring back a deleted message."));
    }
    let session = online(state, id)?;
    let acct = key_of(state, id)?;
    let me = state.chats.sg_me(&acct)?;
    let chat_id = state.chats.chat_id_now(&acct, chat_id)?;
    let (o, latest) = own(state, &acct, &chat_id, message_id)?;
    if o.at < super::now() - DELETABLE_MS && chat_id != me {
        return Err(other("Signal only lets you delete a message for everyone in the first 24 hours. You can still delete it for yourself on your phone."));
    }
    let (at, target) = (super::now(), Target { from: me.clone(), at: latest, admin: false });
    let sent = session.line.wants("delete", json!({ "chat": chat_id, "at": at, "target": target })).await?;
    state.chats.sg_receive(&acct, &me, &Msg { chat: chat_id.clone(), from: me.clone(), at, delete: Some(target), ..Msg::default() })?;
    missed(state, &session, &acct, &me, (&chat_id, at), &sent, "Deleting a message");
    Ok(())
}

/// A person has one reaction to a message: another takes its place.
pub async fn react(state: &AppState, id: i64, chat_id: &str, message_id: &str, emoji: &str, on: bool) -> Result<()> {
    let session = online(state, id)?;
    let acct = key_of(state, id)?;
    let chat_id = state.chats.chat_id_now(&acct, chat_id)?;
    let o = state.chats.sg_original(&acct, &chat_id, message_id)?.ok_or_else(|| other("That message can't be reacted to."))?;
    let (at, latest) = (super::now(), state.chats.sg_latest(&acct, message_id)?);
    let target = Target { from: o.from.clone(), at: latest, admin: false };
    session.line.wants("react", json!({ "chat": chat_id, "at": at, "target": target, "emoji": emoji, "remove": !on })).await?;
    // The one it replaces may have been put on by a phone whose clock is ahead.
    state.chats.react_here(&acct, &chat_id, message_id, if on { emoji } else { "" }, Some(at))
}

/// Read: the people who wrote hear it if the user has that on in Signal, and the user's other
/// devices do either way. There's no such thing as unread there, so that's only here. When it
/// can't be told, it's still read; they hear along with the next one.
pub async fn mark(state: &AppState, id: i64, chat_id: &str, unread: bool) -> Result<()> {
    // Not connected: it's read here, and the others hear along with the next one.
    let (false, Ok(session)) = (unread, online(state, id)) else { return Ok(()) };
    let acct = key_of(state, id)?;
    let chat_id = state.chats.chat_id_now(&acct, chat_id)?;
    let (waiting, through) = state.chats.unreceipted(&acct, &chat_id)?;
    if waiting.is_empty() {
        return Ok(());
    }
    for (author, ids) in waiting {
        let at: Vec<i64> = ids.iter().filter(|i| !session.receipted(i)).filter_map(|i| parse::target(i)).map(|t| t.1).collect();
        if at.is_empty() {
            continue;
        }
        match session.line.try_ask("read", json!({ "from": author, "at": at }), wire::WANTS).await {
            Ok(_) => {}
            // There's nobody to hear it any more.
            Err(code) if code == "unregistered" => {}
            Err(_) => return Ok(()),
        }
        session.set_receipted(ids);
    }
    state.chats.receipted(&acct, &chat_id, through)
}

/// People the phone has told of, and anybody by their number. Local: nobody is looked up
/// while the user types.
pub async fn people(state: &AppState, id: i64, query: &str) -> Result<Vec<Person>> {
    if query.trim().is_empty() {
        return Ok(vec![]);
    }
    let mut found = state.chats.sg_people(&key_of(state, id)?, query)?;
    if let Some(number) = phone::typed_number(query) {
        let number = format!("+{number}");
        if found.iter().all(|p| p.email.as_deref() != Some(number.as_str())) {
            found.push(Person { name: number.clone(), id: Some(number), email: None, guest: false });
        }
    }
    Ok(found)
}

pub async fn create(state: &AppState, id: i64, people: Vec<Person>, _: Option<&str>) -> Result<Chat> {
    let [person] = people.as_slice() else { return Err(other("Make a new group on your phone; it shows here once somebody writes in it.")) };
    let acct = key_of(state, id)?;
    let mut who = person.id.clone().ok_or_else(|| other("Choose someone to chat with."))?;
    if who.starts_with('+') {
        // A number that was typed: ask once whether anybody's there.
        let found: Option<wire::Named> = serde_json::from_value(online(state, id)?.line.wants("lookUp", json!({ "number": who })).await?)?;
        let found = found.ok_or_else(|| AppError::Other(format!("{who} isn't on Signal, or doesn't want to be found by their number.")))?;
        state.chats.sg_call(&acct, std::slice::from_ref(&found))?;
        who = found.id;
    }
    let chat = state.chats.open_with(&acct, &who)?;
    state.chats.chat(&acct, &chat)?.ok_or_else(|| other("That chat couldn't be opened."))
}

pub fn keeps_picture(url: &str) -> bool {
    url.starts_with(PICTURE)
}

/// The chat, message and place in it that a picture's address names.
fn place(url: &str) -> Option<(&str, &str, usize)> {
    let mut parts = url.strip_prefix(PICTURE)?.split('/');
    Some((parts.next()?, parts.next()?, parts.next()?.parse().ok()?))
}

fn original(state: &AppState, id: i64, chat_id: &str, message_id: &str) -> Result<Original> {
    state.chats.sg_original(&key_of(state, id)?, chat_id, message_id)?.ok_or_else(|| other("That message isn't there any more."))
}

async fn download(state: &AppState, id: i64, f: &File) -> Result<Vec<u8>> {
    if f.size > MAX_FILE {
        return Err(other("That file is too big for PeetMail. Open it on your phone."));
    }
    if f.pointer.is_empty() {
        return Err(other("Signal doesn't have this file any more. It may still be on your phone."));
    }
    let got: Value = online(state, id)?.line.wants("download", json!({ "file": f })).await?;
    base64::engine::general_purpose::STANDARD.decode(got["data"].as_str().unwrap_or_default()).map_err(|_| other("That file came through damaged. Try again."))
}

pub async fn picture(state: &AppState, id: i64, url: &str) -> Result<Vec<u8>> {
    let (chat_id, message_id, n) = place(url).ok_or_else(|| other("that isn't a picture on Signal"))?;
    // Also one that Signal no longer has.
    if let Some(data) = bridge::picture(state, &key_of(state, id)?, url).await? {
        return Ok(data);
    }
    let o = original(state, id, chat_id, message_id)?;
    download(state, id, o.said.files.get(n).ok_or_else(|| other("That picture isn't there any more."))?).await
}

pub fn keep_picture(state: &AppState, acct: &str, url: &str, kind: &str, data: &[u8]) -> Result<()> {
    let Some((chat, id, _)) = place(url) else { return Ok(()) };
    state.chats.save_hosted_picture(acct, url, (chat, id), kind, data)
}

/// The file behind the nth attachment: pictures show in the message itself and aren't counted.
fn nth(o: &Original, n: usize) -> Result<&File> {
    o.said.files.iter().filter(|f| !matches!(f.kind.as_str(), "image" | "sticker")).nth(n).ok_or_else(|| other("There's no such file in that message."))
}

pub fn file_name(state: &AppState, id: i64, chat_id: &str, message_id: &str, n: usize) -> Result<String> {
    Ok(parse::file_name(nth(&original(state, id, chat_id, message_id)?, n)?))
}

pub async fn file(state: &AppState, id: i64, chat_id: &str, message_id: &str, n: usize) -> Result<Vec<u8>> {
    let o = original(state, id, chat_id, message_id)?;
    download(state, id, nth(&o, n)?).await
}
