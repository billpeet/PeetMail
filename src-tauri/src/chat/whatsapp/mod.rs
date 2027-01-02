//! WhatsApp, as a linked device of the user's phone, through an unofficial library
//! (whatsapp-rust). WhatsApp doesn't allow for that and could restrict a number over it, so
//! PeetMail does only what a person at a keyboard would: see docs/CHAT.md. That library is in
//! bridge/whatsapp/, which the chat bridge has as well.
//!
//! Unlike Teams it hands messages over once and keeps none. What arrives (link.rs) is parsed
//! (parse.rs) and stored for good (db.rs) before WhatsApp hears it did, and everything the
//! window asks for comes from there. Only what the user does goes out.

use peetmail_whatsapp::built;

mod db;
pub(super) mod link;
pub(super) mod older;
pub(super) mod parse;
mod wire;

use std::sync::Arc;

use serde_json::Value;
use sha2::Digest;
use tauri::AppHandle;
use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::wacore::proto_helpers::MessageExt;
use whatsapp_rust::waproto::whatsapp as wa;

use db::Original;
use link::Session;
use peetmail_whatsapp::say::{changed, sent, Event, Incoming, Target};
use parse::{Me, PICTURE};
use wire::Wire;

use super::bridge;
use super::bridge::db::{About, From, Named};
use super::kept::Linked;
use super::live::{self, Phase};
use super::model::{Chat, Edited, Image, Message, Outgoing, Person};
use super::phone::{self, jpeg};
use super::provider::{AccountId, ChatAccount, Provider};
use crate::error::{AppError, Result};
use crate::state::AppState;

pub use link::{quit, start};

/// Its name in the store.
pub const SERVICE: &str = "whatsapp";

/// How long WhatsApp takes changes to a message for.
const EDITABLE_MS: i64 = 15 * 60_000;
/// Longer than anybody types, and what WhatsApp itself stops at.
const MAX_TEXT: usize = 65_536;
const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// The longest side of a picture as WhatsApp sends it.
const PICTURE_SIDE: u32 = 1600;
fn other(text: &str) -> AppError {
    AppError::Other(text.into())
}

pub(super) fn account(id: i64) -> AccountId {
    AccountId { provider: Provider::WhatsApp, id }
}

/// Every number that is or was linked. Those that aren't any more still show their messages.
pub fn accounts(state: &AppState) -> Result<Vec<ChatAccount>> {
    let one = |a: Linked| {
        let name = parse::number(a.acct.trim_start_matches("whatsapp:"));
        Ok(ChatAccount { id: account(a.id), provider: Provider::WhatsApp, name, connected: true, unlinked: !a.linked, unread: state.chats.unread(&a.acct)?, bridged: a.bridge.is_some(), bridgeable: a.bridge.is_none() && a.linked && bridge::on() })
    };
    state.chats.links(SERVICE)?.into_iter().map(one).collect()
}

pub fn key_of(state: &AppState, id: i64) -> Result<String> {
    Ok(state.chats.link(SERVICE, id)?.ok_or_else(|| other("that WhatsApp account isn't here any more"))?.acct)
}

/// Starts linking a phone: to the chat bridge, if there is one.
pub fn link(app: &AppHandle) -> Result<i64> {
    bridge::link_instead(app, Provider::WhatsApp)?.map_or_else(|| link::link(app), Ok)
}

pub fn cancel(id: i64) {
    link::cancel_link(id);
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
    bridge::recount();
    Ok((!confirmed).then(|| "WhatsApp didn't confirm it. On your phone, look under Settings → Linked devices, and log PeetMail out if it's still there.".into()))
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

/// The message that something the chat bridge wrote down is about. None for what names it and
/// holds none of it.
pub fn about(v: &Value) -> Option<About> {
    let named = |chat: &str, from: From, id: String, itself| Some(About { of: Named::In { chat: parse::bare(chat)?, from, id }, itself });
    let them = |who: &str| parse::bare(who).map_or(From::Unsaid, From::Them);
    match serde_json::from_value::<Event>(v.clone()).ok()? {
        Event::Message { message: m } => {
            let from = if m.from_me { From::Me } else { them(&m.sender) };
            match parse::read(&m.message, "", &Me::default()) {
                parse::Said::Content(_) => named(&m.chat, from, m.id, true),
                // Only whoever wrote it can change it.
                parse::Said::Edit { id, .. } => named(&m.chat, from, id, false),
                parse::Said::React { id, .. } => named(&m.chat, From::Unsaid, id, false),
                _ => None,
            }
        }
        Event::Past { past, .. } => {
            let m = past.messages.into_iter().next().filter(|m| m.message.message.is_set())?;
            let key = m.message.key.as_option()?;
            let who = key.participant.as_deref().or(m.message.participant.as_deref()).filter(|p| !p.is_empty()).unwrap_or(&m.chat);
            let from = if key.from_me == Some(true) { From::Me } else { them(who) };
            named(&m.chat, from, m.id, true)
        }
        _ => None,
    }
}

/// The connection, for something the user wants done now.
fn online(state: &AppState, id: i64) -> Result<(Arc<Session>, Wire)> {
    let s = link::session(id).filter(|_| live::status(state, account(id)).state == Phase::Live);
    let found = s.and_then(|s| s.wire().cloned().map(|w| (s, w)));
    found.ok_or_else(|| other("PeetMail isn't connected to WhatsApp at the moment."))
}

/// A chat is always as up to date as it gets. Opening a group is the moment to find out what
/// it's called, if that's still not known.
pub async fn fetch(state: &AppState, id: i64, chat_id: &str) -> Result<()> {
    if chat_id.ends_with("@g.us") && let Ok((s, _)) = online(state, id) {
        let acct = key_of(state, id)?;
        if state.chats.wa_nameless(&acct)?.iter().any(|g| g == chat_id) {
            let chat = chat_id.to_string();
            tauri::async_runtime::spawn(async move { s.look_at_group(&chat).await });
        }
    }
    Ok(())
}

pub fn check(message: &Outgoing) -> Result<()> {
    if message.text.chars().count() > MAX_TEXT {
        return Err(other("That's too long for one WhatsApp message."));
    }
    if message.images.iter().map(|i| i.data.len() / 4 * 3).sum::<usize>() > MAX_IMAGE_BYTES {
        return Err(other("Those pictures are too big to send: 16 MB at most in one message."));
    }
    Ok(())
}

/// WhatsApp's id for a message, always the same for one in the outbox: sent again after an
/// answer got lost, it's the same message to whoever has it already.
fn message_id(outbox: &str, n: usize) -> String {
    let hash = sha2::Sha256::digest(format!("{outbox}/{n}").as_bytes());
    let hex: String = hash.iter().take(9).map(|b| format!("{b:02X}")).collect();
    format!("3EB0{hex}")
}

/// What goes around a message: whose message it answers, and who's named in it.
struct Around {
    quote: Option<(String, String, wa::Message)>,
    /// (as typed, as WhatsApp has them)
    mentions: Vec<(String, String)>,
}

impl Around {
    fn context(&self) -> Option<wa::ContextInfo> {
        if self.quote.is_none() && self.mentions.is_empty() {
            return None;
        }
        let mut cx = built!(wa::ContextInfo { mentioned_jid: self.mentions.iter().map(|m| m.1.clone()).collect() });
        if let Some((id, author, message)) = &self.quote {
            cx.stanza_id = Some(id.clone());
            cx.participant = Some(author.clone());
            cx.quoted_message = MessageField::some(*message.prepare_for_quote());
        }
        Some(cx)
    }

    /// "@Sam Carter" goes out as "@61400…", which every app shows as the name it has.
    fn text(&self, text: &str) -> String {
        let mut names: Vec<&(String, String)> = self.mentions.iter().collect();
        // Longest first, so "@Sam Carter" isn't taken for "@Sam".
        names.sort_by_key(|m| std::cmp::Reverse(m.0.len()));
        let mut out = text.trim().replace("\r\n", "\n");
        for (name, id) in names {
            out = out.replace(&format!("@{name}"), &format!("@{}", id.split('@').next().unwrap_or_default()));
        }
        out
    }
}

fn text_message(text: String, around: &Around) -> wa::Message {
    match around.context() {
        None => built!(wa::Message { conversation: Some(text) }),
        Some(cx) => {
            let extended = built!(wa::message::ExtendedTextMessage { text: Some(text), context_info: MessageField::some(cx) });
            built!(wa::Message { extended_text_message: MessageField::some(extended) })
        }
    }
}

/// Hands a picture over, and makes the message for it. The words go under the first one.
async fn picture_message(wire: &Wire, image: &Image, words: Option<(&str, &Around)>) -> Result<wa::Message> {
    let image = image.clone();
    let j = tokio::task::spawn_blocking(move || jpeg(&image, PICTURE_SIDE)).await.map_err(|e| AppError::Other(e.to_string()))??;
    let (width, height, preview) = (j.width, j.height, j.preview);
    let up = wire.upload(j.data).await?;
    let picture = built!(wa::message::ImageMessage {
        url: Some(up.url),
        direct_path: Some(up.direct_path),
        media_key: Some(up.media_key),
        media_key_timestamp: Some(up.media_key_timestamp),
        file_enc_sha256: Some(up.file_enc_sha256),
        file_sha256: Some(up.file_sha256),
        file_length: Some(up.file_length),
        mimetype: Some("image/jpeg".into()),
        width: Some(width),
        height: Some(height),
        jpeg_thumbnail: Some(preview),
        caption: words.map(|w| w.0.to_string()).filter(|t| !t.is_empty()),
        context_info: words.and_then(|w| w.1.context()).map_or_else(MessageField::none, MessageField::some) });
    Ok(built!(wa::Message { image_message: MessageField::some(picture) }))
}

pub async fn post(state: &AppState, id: i64, chat_id: &str, outbox: &str, out: &Outgoing) -> Result<Message> {
    let (session, wire) = online(state, id)?;
    let done = deliver(state, id, &session, &wire, chat_id, outbox, out).await;
    // Each picture is a message of its own, and the window is only told of the first. When one
    // didn't go, those before it have.
    if out.images.len() > 1 {
        session.tell(&[state.chats.chat_id_now(&key_of(state, id)?, chat_id)?]);
    }
    done
}

async fn deliver(state: &AppState, id: i64, session: &Session, wire: &Wire, chat_id: &str, outbox: &str, out: &Outgoing) -> Result<Message> {
    let acct = key_of(state, id)?;
    let me = state.chats.wa_me(&acct)?;
    let chat_id = &state.chats.chat_id_now(&acct, chat_id)?;
    let (address, vanish) = state.chats.wa_address(&acct, chat_id)?;
    if session.no_strangers() && !address.ends_with("@g.us") && state.chats.wa_unanswered(&acct, chat_id)? {
        return Err(other("WhatsApp doesn't let you write to people who haven't written to you at the moment. Trying anyway could make it worse, so PeetMail didn't send it."));
    }
    // A group that hides numbers mustn't hear one from here, mine or anybody's.
    let hides = if out.quote.is_some() || !out.mentions.is_empty() { wire.hides(&address).await? } else { None };
    let quote = match &out.quote {
        // Quoting one that's gone would only be possible with words nobody can check.
        Some(q) => {
            let o = state.chats.wa_original(&acct, chat_id, &q.message_id)?.ok_or_else(|| other("The message you're answering isn't there any more. Take the quote off and send again."))?;
            let author = if o.mine {
                state.chats.wa_self_in(&acct, &me, chat_id, &address, hides)?.ok_or_else(|| other("This chat hides phone numbers, and quoting yourself here would show yours. Take the quote off and send again."))?
            } else {
                o.author
            };
            Some((q.message_id.clone(), author, o.message))
        }
        None => None,
    };
    let mut mentions = Vec::new();
    for m in out.mentions.iter().filter(|m| out.text.contains(&format!("@{}", m.name))) {
        let known_as = state.chats.wa_author(&acct, chat_id, &m.id, hides)?;
        mentions.push((m.name.clone(), known_as.ok_or_else(|| other(&format!("This group hides phone numbers, and naming {} would show theirs. Take the @ off and send again.", m.name)))?));
    }
    let around = Around { quote, mentions };
    let text = around.text(&out.text);

    let mut shown = None;
    for n in 0..out.images.len().max(1) {
        let sent_id = message_id(outbox, n);
        // An earlier try got this far.
        if let Some(there) = state.chats.message(&acct, chat_id, &sent_id)? {
            shown.get_or_insert(there);
            continue;
        }
        let message = match out.images.get(n) {
            None => text_message(text.clone(), &around),
            Some(image) => picture_message(wire, image, (n == 0).then_some((text.as_str(), &around))).await?,
        };
        // By WhatsApp's clock, as the answers to it are.
        let at = wire.send(&address, &sent_id, message.clone(), vanish).await?.unwrap_or(super::now() / 1000);
        let incoming = sent(&me, &address, &sent_id, at, message, Some(vanish));
        // It has gone, whatever happens here.
        if let Err(e) = state.chats.wa_receive(&acct, &me, std::slice::from_ref(&incoming)) {
            log::error!("WhatsApp: a sent message wasn't stored: {e}");
        }
        if shown.is_none() {
            shown = state.chats.message(&acct, chat_id, &sent_id)?.or_else(|| as_sent(&incoming, &me));
        }
    }
    shown.ok_or_else(|| other("WhatsApp took the message, but PeetMail couldn't keep it. It's on your phone."))
}

/// A sent message that couldn't be stored, to show all the same.
fn as_sent(m: &Incoming, me: &Me) -> Option<Message> {
    match parse::read(&m.message, "", me) {
        parse::Said::Content(c) => Some(Message { from_name: "You".into(), ..parse::message(*c, m.id.clone(), &me.pn, true, m.at * 1000) }),
        _ => None,
    }
}

/// One of my messages, to change or delete, and as it was.
fn own(state: &AppState, acct: &str, chat_id: &str, message_id: &str) -> Result<(Target, Original)> {
    let o = state.chats.wa_original(acct, chat_id, message_id)?.filter(|o| o.mine).ok_or_else(|| other("That message can't be changed."))?;
    let (chat, _) = state.chats.wa_address(acct, chat_id)?;
    Ok((Target { chat, id: message_id.into(), author: o.author.clone(), mine: true }, o))
}

/// What the other side will hear, told to the store as well: a change, or with None that it's gone.
fn take(state: &AppState, acct: &str, t: &Target, new: Option<wa::Message>) -> Result<()> {
    let me = state.chats.wa_me(acct)?;
    state.chats.wa_receive(acct, &me, &[changed(&me, t, new, super::now() / 1000)]).map(|_| ())
}

pub async fn edit(state: &AppState, id: i64, chat_id: &str, message_id: &str, text: &str) -> Result<Edited> {
    let (_, wire) = online(state, id)?;
    let acct = key_of(state, id)?;
    let chat_id = &state.chats.chat_id_now(&acct, chat_id)?;
    let (target, original) = own(state, &acct, chat_id, message_id)?;
    if original.at < super::now() - EDITABLE_MS {
        return Err(other("WhatsApp only lets you change a message in the first 15 minutes."));
    }
    let new = built!(wa::Message { conversation: Some(text.trim().into()) });
    wire.edit(&target, new.clone()).await?;
    take(state, &acct, &target, Some(new))?;
    let me = state.chats.wa_me(&acct)?;
    Ok(Edited { html: parse::rich(text, &[], &me), edit_text: Some(text.trim().into()) })
}

/// Deletes one of my messages for everyone. WhatsApp has no way back from that.
pub async fn delete(state: &AppState, id: i64, chat_id: &str, message_id: &str, undo: bool) -> Result<()> {
    if undo {
        return Err(other("WhatsApp can't bring back a deleted message."));
    }
    let (_, wire) = online(state, id)?;
    let acct = key_of(state, id)?;
    let chat_id = &state.chats.chat_id_now(&acct, chat_id)?;
    let (target, _) = own(state, &acct, chat_id, message_id)?;
    wire.revoke(&target).await?;
    take(state, &acct, &target, None)
}

/// A person has one reaction to a message: another takes its place.
pub async fn react(state: &AppState, id: i64, chat_id: &str, message_id: &str, emoji: &str, on: bool) -> Result<()> {
    let (_, wire) = online(state, id)?;
    let acct = key_of(state, id)?;
    let chat_id = &state.chats.chat_id_now(&acct, chat_id)?;
    let o = state.chats.wa_original(&acct, chat_id, message_id)?.ok_or_else(|| other("That message can't be reacted to."))?;
    let (chat, _) = state.chats.wa_address(&acct, chat_id)?;
    let emoji = if on { emoji } else { "" };
    let at = wire.react(&Target { chat, id: message_id.into(), author: o.author, mine: o.mine }, emoji).await?;
    state.chats.react_here(&acct, chat_id, message_id, emoji, at.map(|s| s * 1000))
}

/// Read: the people who wrote hear it, as they would from the phone. Unread: only the user's
/// own devices do.
pub async fn mark(state: &AppState, id: i64, chat_id: &str, unread: bool) -> Result<()> {
    // Not connected: it's read here, and the others hear along with the next one.
    let Ok((_, wire)) = online(state, id) else { return Ok(()) };
    let acct = key_of(state, id)?;
    let chat_id = &state.chats.chat_id_now(&acct, chat_id)?;
    let (chat, _) = state.chats.wa_address(&acct, chat_id)?;
    if unread {
        return wire.flag(&chat, true).await;
    }
    let (waiting, through) = state.chats.unreceipted(&acct, chat_id)?;
    if waiting.is_empty() {
        return wire.flag(&chat, false).await;
    }
    for (author, ids) in waiting {
        wire.read(&chat, &author, &ids).await?;
    }
    state.chats.receipted(&acct, chat_id, through)
}

/// People the phone has told of, and anybody by their number. Local: nobody is looked up
/// while the user types.
pub async fn people(state: &AppState, id: i64, query: &str) -> Result<Vec<Person>> {
    if query.trim().is_empty() {
        return Ok(vec![]);
    }
    let mut found = state.chats.wa_people(&key_of(state, id)?, query)?;
    if let Some(number) = phone::typed_number(query) {
        let jid = format!("{number}@s.whatsapp.net");
        if found.iter().all(|p| p.id.as_deref() != Some(jid.as_str())) {
            found.push(Person { name: parse::number(&jid), id: Some(jid), email: None, guest: false });
        }
    }
    Ok(found)
}

pub async fn create(state: &AppState, id: i64, people: Vec<Person>, _: Option<&str>) -> Result<Chat> {
    let [person] = people.as_slice() else { return Err(other("Make a new group on your phone; it shows here once somebody writes in it.")) };
    let acct = key_of(state, id)?;
    let mut who = person.id.clone().ok_or_else(|| other("Choose someone to chat with."))?;
    let known = state.chats.chat(&acct, &who)?.is_some() || !state.chats.wa_people(&acct, &person.name)?.iter().all(|p| p.id.as_ref() != Some(&who));
    if !known {
        // A number that was typed: ask once whether anybody's there.
        let number = who.split('@').next().unwrap_or_default().to_string();
        let (_, wire) = online(state, id)?;
        who = wire.look_up(&number).await?.ok_or_else(|| AppError::Other(format!("{} isn't on WhatsApp.", parse::number(&number))))?;
    }
    let chat = state.chats.open_with(&acct, &who)?;
    state.chats.chat(&acct, &chat)?.ok_or_else(|| other("That chat couldn't be opened."))
}

pub fn keeps_picture(url: &str) -> bool {
    url.starts_with(PICTURE)
}

fn original(state: &AppState, id: i64, chat_id: &str, message_id: &str) -> Result<Original> {
    state.chats.wa_original(&key_of(state, id)?, chat_id, message_id)?.ok_or_else(|| other("That message isn't there any more."))
}

/// The picture in a message, from WhatsApp the first time. When it's gone there, the little
/// one that came with the message.
pub async fn picture(state: &AppState, id: i64, url: &str) -> Result<Vec<u8>> {
    let (chat_id, message_id) = url.strip_prefix(PICTURE).and_then(|u| u.split_once('/')).ok_or_else(|| other("that isn't a picture on WhatsApp"))?;
    // Also one that WhatsApp no longer has.
    if let Some(data) = bridge::picture(state, &key_of(state, id)?, url).await? {
        return Ok(data);
    }
    let o = original(state, id, chat_id, message_id)?;
    let (_, wire) = online(state, id)?;
    if let Some(bytes) = wire.download(&o.message, message_id).await? {
        return Ok(bytes);
    }
    let m = o.message.get_base_message();
    let small = m.image_message.as_option().and_then(|i| i.jpeg_thumbnail.as_ref()).or(m.sticker_message.as_option().and_then(|s| s.png_thumbnail.as_ref()));
    small.map(|b| b.to_vec()).filter(|b| !b.is_empty()).ok_or_else(|| other("WhatsApp doesn't have this picture any more. It may still be on your phone."))
}

pub fn keep_picture(state: &AppState, acct: &str, url: &str, kind: &str, data: &[u8]) -> Result<()> {
    let Some((chat, id)) = url.strip_prefix(PICTURE).and_then(|u| u.split_once('/')) else { return Ok(()) };
    state.chats.save_hosted_picture(acct, url, (chat, id), kind, data)
}

pub fn file_name(state: &AppState, id: i64, chat_id: &str, message_id: &str) -> Result<String> {
    name_of(&original(state, id, chat_id, message_id)?.message).ok_or_else(|| other("There's no file in that message."))
}

/// What to call a file. Only documents have a name of their own.
fn name_of(m: &wa::Message) -> Option<String> {
    let m = m.get_base_message();
    let ending = |mime: Option<&str>, otherwise: &str| {
        let kind = mime.unwrap_or_default().split(';').next().unwrap_or_default().trim().to_string();
        match kind.as_str() {
            "audio/ogg" => "ogg",
            "audio/mpeg" => "mp3",
            "audio/mp4" | "audio/x-m4a" | "audio/aac" => "m4a",
            "video/3gpp" => "3gp",
            "video/quicktime" => "mov",
            _ => otherwise,
        }
        .to_string()
    };
    if let Some(d) = m.document_message.as_option() {
        return d.file_name.clone().or(d.title.clone()).filter(|n| !n.trim().is_empty()).or(Some("Document".into()));
    }
    if let Some(a) = m.audio_message.as_option() {
        return Some(format!("{}.{}", if a.ptt == Some(true) { "Voice message" } else { "Audio" }, ending(a.mimetype.as_deref(), "ogg")));
    }
    let v = m.video_message.as_option().or(m.ptv_message.as_option())?;
    Some(format!("Video.{}", ending(v.mimetype.as_deref(), "mp4")))
}

pub async fn file(state: &AppState, id: i64, chat_id: &str, message_id: &str) -> Result<Vec<u8>> {
    let o = original(state, id, chat_id, message_id)?;
    let (_, wire) = online(state, id)?;
    wire.download(&o.message, message_id).await?.ok_or_else(|| other("WhatsApp doesn't have this file any more. It may still be on your phone."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_message_has_the_same_id_however_often_its_sent() {
        assert_eq!(message_id("a", 0), message_id("a", 0));
        assert_ne!(message_id("a", 0), message_id("a", 1));
        assert_ne!(message_id("a", 0), message_id("b", 0));
        let id = message_id("a", 0);
        assert!(id.len() == 22 && id.starts_with("3EB0") && id.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase()), "{id}");
    }

    #[test]
    fn mentions_go_out_as_numbers_and_quotes_with_what_they_quote() {
        let around = Around {
            quote: Some(("Q1".into(), "777@lid".into(), built!(wa::Message { conversation: Some("Lunch?".into()) }))),
            mentions: vec![("Sam".into(), "61400000002@s.whatsapp.net".into()), ("Sam Carter".into(), "777@lid".into())],
        };
        let text = around.text(" @Sam Carter and @Sam ");
        assert_eq!(text, "@777 and @61400000002");
        let m = text_message(text, &around);
        let cx = m.context_info().unwrap();
        assert_eq!((cx.stanza_id.as_deref(), cx.participant.as_deref(), cx.mentioned_jid.len()), (Some("Q1"), Some("777@lid"), 2));
        assert_eq!(cx.quoted_message.as_option().unwrap().text_content(), Some("Lunch?"));
        // With nothing around it, it's the plainest there is.
        let plain = text_message("hi".into(), &Around { quote: None, mentions: vec![] });
        assert_eq!(plain, built!(wa::Message { conversation: Some("hi".into()) }));
    }

    #[test]
    fn files_have_names_that_open() {
        let voice = built!(wa::message::AudioMessage { ptt: Some(true), mimetype: Some("audio/ogg; codecs=opus".into()) });
        assert_eq!(name_of(&built!(wa::Message { audio_message: MessageField::some(voice) })).as_deref(), Some("Voice message.ogg"));
        assert_eq!(name_of(&wa::Message::default()), None);
    }
}
