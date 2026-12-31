//! WhatsApp, as a linked device of the user's phone, through an unofficial library
//! (whatsapp-rust). WhatsApp doesn't allow for that and could restrict a number over it, so
//! PeetMail does only what a person at a keyboard would: see wire.rs, and docs/CHAT.md.
//!
//! Unlike Teams it hands messages over once and keeps none. What arrives (link.rs) is parsed
//! (parse.rs) and stored for good (db.rs) before WhatsApp hears it did, and everything the
//! window asks for comes from there. Only what the user does goes out.

/// A protobuf with these fields set. They can't be written out as structs: WhatsApp adds
/// fields all the time.
macro_rules! built {
    ($t:ty { $($field:ident: $value:expr),* $(,)? }) => {{
        #[allow(unused_mut)]
        let mut m = <$t>::default();
        $(m.$field = $value;)*
        m
    }};
}

mod db;
#[cfg(debug_assertions)]
mod fake;
mod keys;
mod link;
mod parse;
mod wire;

use std::sync::Arc;

use base64::Engine;
use sha2::Digest;
use tauri::{AppHandle, Manager, State};
use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::wacore::proto_helpers::MessageExt;
use whatsapp_rust::waproto::whatsapp as wa;

use db::{Incoming, Original};
use link::Session;
use parse::{Me, PICTURE};
use wire::{Target, Wire};

use super::live::{self, Phase};
use super::model::{Chat, Edited, Image, Message, Outgoing, Person};
use super::provider::{AccountId, ChatAccount, Provider};
use crate::error::{AppError, Result};
use crate::state::AppState;

pub use link::{quit, start};

/// How long WhatsApp takes changes to a message for.
const EDITABLE_MS: i64 = 15 * 60_000;
/// Longer than anybody types, and what WhatsApp itself stops at.
const MAX_TEXT: usize = 65_536;
const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// The longest side of a picture as WhatsApp sends it, and of the preview that goes along.
const PICTURE_SIDE: u32 = 1600;
const PREVIEW_SIDE: u32 = 72;

fn other(text: &str) -> AppError {
    AppError::Other(text.into())
}

fn account(id: i64) -> AccountId {
    AccountId { provider: Provider::WhatsApp, id }
}

/// Every number that is or was linked. Those that aren't any more still show their messages.
pub fn accounts(state: &AppState) -> Result<Vec<ChatAccount>> {
    let one = |a: db::Linked| {
        let name = parse::number(a.acct.trim_start_matches("whatsapp:"));
        Ok(ChatAccount { id: account(a.id), provider: Provider::WhatsApp, name, connected: true, unlinked: !a.linked, unread: state.chats.unread(&a.acct)? })
    };
    state.chats.wa_accounts()?.into_iter().map(one).collect()
}

pub fn key_of(state: &AppState, id: i64) -> Result<String> {
    Ok(state.chats.wa_account(id)?.ok_or_else(|| other("that WhatsApp account isn't here any more"))?.acct)
}

/// Links a phone. `chat-link` events say how it goes: the code to scan, then the account.
#[tauri::command]
pub async fn chat_whatsapp_link(app: AppHandle) -> Result<i64> {
    link::link(&app)
}

#[tauri::command]
pub async fn chat_whatsapp_cancel(id: i64) -> Result<()> {
    link::cancel_link(id);
    Ok(())
}

/// Takes PeetMail off the phone's list of linked devices, and with `forget` its messages off
/// this PC. Returns what the user still has to do, if anything.
#[tauri::command]
pub async fn chat_whatsapp_unlink(app: AppHandle, state: State<'_, AppState>, account_id: AccountId, forget: bool) -> Result<Option<String>> {
    let acct = account_id.key(&state)?;
    if account_id.provider != Provider::WhatsApp {
        return Err(other("that isn't a WhatsApp account"));
    }
    let id = account_id.id;
    let was_linked = state.chats.wa_account(id)?.is_some_and(|a| a.linked);
    let mut confirmed = !was_linked;
    if let Some(s) = link::session(id) {
        if let Some(wire) = s.wire() {
            confirmed = wire.unlink().await;
        }
        s.end();
    } else {
        let files = app.clone();
        tauri::async_runtime::spawn(async move { link::delete_file(&files, id).await });
    }
    if forget {
        // The row first: without it nothing more can be stored under the account.
        state.chats.wa_gone(id)?;
        state.chats.forget(&acct)?;
        live::set_status(&app, account_id, Phase::Off, None);
    } else {
        state.chats.wa_stopped(id, false, Some(("unlinked", link::UNLINKED)))?;
        live::set_status(&app, account_id, Phase::Problem, Some(link::UNLINKED.into()));
    }
    Ok((!confirmed).then(|| "WhatsApp didn't confirm it. On your phone, look under Settings → Linked devices, and log PeetMail out if it's still there.".into()))
}

/// Connects again after it stopped. Once the phone has let go of it that takes linking anew,
/// which is `chat_whatsapp_link`.
pub fn connect(app: &AppHandle, state: &AppState, id: i64) -> Result<()> {
    if !state.chats.wa_account(id)?.is_some_and(|a| a.linked) {
        return Err(other(link::UNLINKED));
    }
    link::connect(app, id);
    Ok(())
}

/// Where a chat is now, if it went by another id when the window learned of it.
#[tauri::command]
pub async fn chat_whatsapp_now(state: State<'_, AppState>, account_id: AccountId, chat_id: String) -> Result<String> {
    state.chats.wa_chat_id(&account_id.key(&state)?, &chat_id)
}

/// Deletes the copies made to open files whose message is gone. One that's open in its app
/// may not let go; then it's for the next time.
fn tidy(app: &AppHandle, state: &AppState) {
    let left = state.chats.wa_leftovers().unwrap_or_default();
    if left.is_empty() {
        return;
    }
    let Ok(ours) = crate::commands::attachments_dir(app).map(|d| d.join("chat")) else { return };
    for dir in left {
        let path = std::path::Path::new(&dir);
        let gone = path.parent() != Some(ours.as_path()) || std::fs::remove_dir_all(path).err().is_none_or(|e| e.kind() == std::io::ErrorKind::NotFound);
        if gone {
            let _ = state.chats.wa_cleared(&dir);
        }
    }
}

/// Lets go of messages that were meant to disappear, and of files left from messages that
/// are gone. Local and cheap: run every second.
pub fn expire(app: &AppHandle) {
    let state = app.state::<AppState>();
    tidy(app, &state);
    let gone = match state.chats.wa_expire(super::now()) {
        Ok(gone) if gone.is_empty() => return,
        Ok(gone) => gone,
        Err(e) => return log::error!("disappearing messages: {e}"),
    };
    for a in state.chats.wa_accounts().unwrap_or_default() {
        let changed: Vec<String> = gone.iter().filter(|(acct, _)| *acct == a.acct).map(|(_, chat)| chat.clone()).collect();
        if !changed.is_empty() {
            live::tell_window(app, account(a.id), state.chats.chats(&a.acct).unwrap_or_default(), &changed);
        }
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

/// A picture as WhatsApp's own apps send it: a JPEG of a moderate size, and a tiny one to show
/// until that has loaded.
struct Jpeg {
    data: Vec<u8>,
    preview: Vec<u8>,
    width: u32,
    height: u32,
}

fn jpeg(i: &Image) -> Result<Jpeg> {
    let unreadable = || other("That picture can't be read. WhatsApp takes PNG, JPEG, GIF and WebP.");
    let bytes = base64::engine::general_purpose::STANDARD.decode(&i.data).map_err(|_| unreadable())?;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    reader.limits(limits);
    let picture = reader.decode().map_err(|_| unreadable())?;
    let fitted = if picture.width().max(picture.height()) > PICTURE_SIDE { picture.resize(PICTURE_SIDE, PICTURE_SIDE, image::imageops::FilterType::Triangle) } else { picture };
    // JPEG has no transparency: what's see-through goes on white, as on a page.
    let mut flat = image::RgbImage::from_pixel(fitted.width(), fitted.height(), image::Rgb([255; 3]));
    for (to, from) in flat.pixels_mut().zip(fitted.to_rgba8().pixels()) {
        let a = u32::from(from[3]);
        for c in 0..3 {
            to[c] = u8::try_from((u32::from(from[c]) * a + 255 * (255 - a)) / 255).unwrap_or(255);
        }
    }
    let encode = |p: &image::DynamicImage, quality| {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode_image(p).map(|()| out).map_err(|_| unreadable())
    };
    let flat = image::DynamicImage::ImageRgb8(flat);
    Ok(Jpeg { data: encode(&flat, 85)?, preview: encode(&flat.thumbnail(PREVIEW_SIDE, PREVIEW_SIDE), 60)?, width: flat.width(), height: flat.height() })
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
    let j = tokio::task::spawn_blocking(move || jpeg(&image)).await.map_err(|e| AppError::Other(e.to_string()))??;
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
        session.tell(&[state.chats.wa_chat_id(&key_of(state, id)?, chat_id)?]);
    }
    done
}

async fn deliver(state: &AppState, id: i64, session: &Session, wire: &Wire, chat_id: &str, outbox: &str, out: &Outgoing) -> Result<Message> {
    let acct = key_of(state, id)?;
    let me = state.chats.wa_me(&acct)?;
    let chat_id = &state.chats.wa_chat_id(&acct, chat_id)?;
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
        let incoming = Incoming { chat: address.clone(), sender: me.pn.clone(), from_me: true, id: sent_id.clone(), at, message, vanish: Some(vanish), ..Incoming::default() };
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

/// What the other side will hear, told to the store as well.
fn take(state: &AppState, acct: &str, t: &Target, mut protocol: wa::message::ProtocolMessage) -> Result<()> {
    let me = state.chats.wa_me(acct)?;
    protocol.key = MessageField::some(built!(wa::MessageKey { id: Some(t.id.clone()), from_me: Some(true) }));
    let message = built!(wa::Message { protocol_message: MessageField::some(protocol) });
    let m = Incoming { chat: t.chat.clone(), sender: me.pn.clone(), from_me: true, id: String::new(), at: super::now() / 1000, message, ..Incoming::default() };
    state.chats.wa_receive(acct, &me, &[m]).map(|_| ())
}

pub async fn edit(state: &AppState, id: i64, chat_id: &str, message_id: &str, text: &str) -> Result<Edited> {
    use wa::message::protocol_message::Type;
    let (_, wire) = online(state, id)?;
    let acct = key_of(state, id)?;
    let chat_id = &state.chats.wa_chat_id(&acct, chat_id)?;
    let (target, original) = own(state, &acct, chat_id, message_id)?;
    if original.at < super::now() - EDITABLE_MS {
        return Err(other("WhatsApp only lets you change a message in the first 15 minutes."));
    }
    let new = built!(wa::Message { conversation: Some(text.trim().into()) });
    wire.edit(&target, new.clone()).await?;
    take(state, &acct, &target, built!(wa::message::ProtocolMessage { r#type: Some(Type::MESSAGE_EDIT), edited_message: MessageField::some(new) }))?;
    let me = state.chats.wa_me(&acct)?;
    Ok(Edited { html: parse::rich(text, &[], &me), edit_text: Some(text.trim().into()) })
}

/// Deletes one of my messages for everyone. WhatsApp has no way back from that.
pub async fn delete(state: &AppState, id: i64, chat_id: &str, message_id: &str, undo: bool) -> Result<()> {
    use wa::message::protocol_message::Type;
    if undo {
        return Err(other("WhatsApp can't bring back a deleted message."));
    }
    let (_, wire) = online(state, id)?;
    let acct = key_of(state, id)?;
    let chat_id = &state.chats.wa_chat_id(&acct, chat_id)?;
    let (target, _) = own(state, &acct, chat_id, message_id)?;
    wire.revoke(&target).await?;
    take(state, &acct, &target, built!(wa::message::ProtocolMessage { r#type: Some(Type::REVOKE) }))
}

/// A person has one reaction to a message: another takes its place.
pub async fn react(state: &AppState, id: i64, chat_id: &str, message_id: &str, emoji: &str, on: bool) -> Result<()> {
    let (_, wire) = online(state, id)?;
    let acct = key_of(state, id)?;
    let chat_id = &state.chats.wa_chat_id(&acct, chat_id)?;
    let o = state.chats.wa_original(&acct, chat_id, message_id)?.ok_or_else(|| other("That message can't be reacted to."))?;
    let (chat, _) = state.chats.wa_address(&acct, chat_id)?;
    let emoji = if on { emoji } else { "" };
    let at = wire.react(&Target { chat, id: message_id.into(), author: o.author, mine: o.mine }, emoji).await?;
    state.chats.wa_react(&acct, chat_id, message_id, emoji, at)
}

/// Read: the people who wrote hear it, as they would from the phone. Unread: only the user's
/// own devices do.
pub async fn mark(state: &AppState, id: i64, chat_id: &str, unread: bool) -> Result<()> {
    // Not connected: it's read here, and the others hear along with the next one.
    let Ok((_, wire)) = online(state, id) else { return Ok(()) };
    let acct = key_of(state, id)?;
    let chat_id = &state.chats.wa_chat_id(&acct, chat_id)?;
    let (chat, _) = state.chats.wa_address(&acct, chat_id)?;
    if unread {
        return wire.flag(&chat, true).await;
    }
    let (waiting, through) = state.chats.wa_unreceipted(&acct, chat_id)?;
    if waiting.is_empty() {
        return wire.flag(&chat, false).await;
    }
    for (author, ids) in waiting {
        wire.read(&chat, &author, &ids).await?;
    }
    state.chats.wa_receipted(&acct, chat_id, through)
}

/// People the phone has told of, and anybody by their number. Local: nobody is looked up
/// while the user types.
pub async fn people(state: &AppState, id: i64, query: &str) -> Result<Vec<Person>> {
    if query.trim().is_empty() {
        return Ok(vec![]);
    }
    let mut found = state.chats.wa_people(&key_of(state, id)?, query)?;
    if let Some(number) = parse::typed_number(query) {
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
    let chat = state.chats.wa_open(&acct, &who)?;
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
    state.chats.wa_save_picture(acct, chat, id, kind, data)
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
    fn a_picture_goes_out_as_a_jpeg_on_white_with_a_preview() {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(3200, 100, image::Rgba([0, 0, 0, 0])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let j = jpeg(&Image { content_type: "image/png".into(), data: base64::engine::general_purpose::STANDARD.encode(png) }).unwrap();
        assert_eq!((j.width, j.height), (1600, 50));
        assert!(j.data.starts_with(&[0xFF, 0xD8, 0xFF]) && j.preview.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert!(image::load_from_memory(&j.data).unwrap().to_rgb8().get_pixel(5, 5).0.iter().all(|c| *c > 250));
        assert!(jpeg(&Image { content_type: "image/png".into(), data: "bm90IGEgcGljdHVyZQ==".into() }).is_err());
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
