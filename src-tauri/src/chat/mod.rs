//! Chat (experimental), in a window of its own (`/chat`): Teams (teams/), WhatsApp (whatsapp/)
//! and Signal (signal/), through an interface any other service would fit (provider.rs).
//!
//! The window shows what's in `chat.db` (store.rs), so it never waits for the network; the
//! service only brings that up to date (`chat_refresh`, `chat_sync`) and carries what the user
//! does. Sends go through an outbox there, so closing the window doesn't lose one.

#[cfg(desktop)]
pub mod bridge;
#[cfg(desktop)]
mod content;
#[cfg(desktop)]
mod kept;
pub mod live;
mod model;
// Only services that hand messages over once store names this way, and none is on phones.
#[cfg_attr(mobile, allow(dead_code))]
mod names;
#[cfg(desktop)]
pub mod phone;
mod provider;
#[cfg(desktop)]
pub mod signal;
pub mod store;
pub mod teams;
#[cfg(desktop)]
pub mod whatsapp;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock};

use base64::Engine;
use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State};

use crate::context::Core;
use crate::error::{AppError, Result};
use crate::state::AppState;

pub use model::Chat;
#[cfg(desktop)]
pub use content::concealed;
#[cfg(desktop)]
pub use model::{millis, Message, Outgoing, Quote};
#[cfg(mobile)]
use model::Outgoing;
use model::{Edited, Person};
pub use provider::AccountId;
#[cfg(desktop)]
pub use provider::accounts;
use provider::ChatAccount;
use store::{Before, Hit, Start, Window};

/// The most a picture from a message may weigh.
const MAX_FETCHED_BYTES: usize = 20 * 1024 * 1024;

/// A message left the outbox, or couldn't: `{accountId, chatId, id, message?, error?}`.
const EVENT_SENT: &str = "chat-sent";

/// Inbox chats whose new messages are fetched before they're opened.
const AHEAD: usize = 12;
const AHEAD_AT_ONCE: usize = 3;

/// An account by the store's key, and a chat by the id it has there now: the window may still
/// know it by the one before.
fn here(state: &AppState, account_id: AccountId, chat_id: &str) -> Result<(String, String)> {
    let acct = account_id.key(state)?;
    let now = account_id.now(state, &acct, chat_id)?;
    Ok((acct, now))
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The accounts there are, at any service. Local: no network.
#[tauri::command]
pub async fn chat_accounts(state: State<'_, AppState>) -> Result<Vec<ChatAccount>> {
    provider::accounts(&state).await
}

/// The accounts that come from a phone.
#[cfg(desktop)]
pub fn linked(state: &AppState) -> Result<Vec<AccountId>> {
    let mut all = Vec::new();
    for (service, provider) in [(whatsapp::SERVICE, provider::Provider::WhatsApp), (signal::SERVICE, provider::Provider::Signal)] {
        all.extend(state.chats.links(service)?.into_iter().map(|a| AccountId { provider, id: a.id }));
    }
    Ok(all)
}

/// The same, with what they're called.
#[cfg(desktop)]
pub fn phone_accounts(state: &AppState) -> Result<Vec<ChatAccount>> {
    Ok(whatsapp::accounts(state)?.into_iter().chain(signal::accounts(state)?).collect())
}

/// Nobody has used chat on this PC, and looking would make the file for it.
#[cfg(desktop)]
pub fn nothing_here(state: &AppState) -> bool {
    state.chats.unused()
}

/// Asks the user to give PeetMail access to an account's chats.
#[tauri::command]
pub async fn chat_connect(app: AppHandle, state: State<'_, AppState>, account_id: AccountId) -> Result<()> {
    account_id.connect(app, state).await
}

/// What's here already: chats, drafts and unsent messages. No network.
#[tauri::command]
pub async fn chat_start(state: State<'_, AppState>, account_id: AccountId) -> Result<Start> {
    state.chats.start(&account_id.key(&state)?)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatList {
    chats: Vec<Chat>,
    /// Where older chats than those are.
    next: Option<String>,
}

/// Brings the list of chats up to date, then fetches what's new in the inbox's ahead of
/// their being opened.
#[tauri::command]
pub async fn chat_refresh(app: AppHandle, state: State<'_, AppState>, account_id: AccountId) -> Result<ChatList> {
    // Looked up before the network, here and below: the account can be signed out meanwhile,
    // and its number go to another.
    let acct = account_id.key(&state)?;
    let next = account_id.refresh(&state).await?;
    let cutoff = now() - state.cache_limits()?.cache_days * 86_400_000;
    state.chats.prune(cutoff)?;
    let chats = state.chats.chats(&acct)?;
    tauri::async_runtime::spawn(fetch_ahead(app, account_id));
    Ok(ChatList { chats, next })
}

/// Chats further back.
#[tauri::command]
pub async fn chat_list_more(state: State<'_, AppState>, account_id: AccountId, next: String) -> Result<ChatList> {
    let acct = account_id.key(&state)?;
    let next = account_id.more_chats(&state, &next).await?;
    Ok(ChatList { chats: state.chats.chats(&acct)?, next })
}

async fn fetch_ahead(app: AppHandle, account_id: AccountId) {
    let state = app.state::<AppState>();
    let ids = match account_id.key(&state).and_then(|key| state.chats.stale(&key, AHEAD)) {
        Ok(ids) => ids,
        Err(e) => return log::warn!("chats to fetch ahead: {e}"),
    };
    let queue = Arc::new(std::sync::Mutex::new(VecDeque::from(ids)));
    for _ in 0..AHEAD_AT_ONCE {
        let (app, queue) = (app.clone(), queue.clone());
        tauri::async_runtime::spawn(async move {
            let next = || queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
            while let Some(id) = next() {
                // Opening the chat tries again and says what's wrong.
                if let Err(e) = account_id.fetch(&app.state::<AppState>(), &id).await {
                    log::warn!("fetching a chat ahead: {e}");
                    queue.lock().unwrap_or_else(|e| e.into_inner()).clear();
                }
            }
        });
    }
}

/// A chat as it's cached: its newest page, far enough back to show the message `around`, or
/// everything since the oldest message on screen (`from`). No network.
#[tauri::command]
pub async fn chat_cached(state: State<'_, AppState>, account_id: AccountId, chat_id: String, around: Option<String>, from: Option<String>) -> Result<Window> {
    let acct = account_id.key(&state)?;
    match around {
        Some(id) => state.chats.around(&acct, &chat_id, &id),
        None => on_screen(&state, &acct, &chat_id, from),
    }
}

fn on_screen(state: &AppState, acct: &str, chat_id: &str, from: Option<String>) -> Result<Window> {
    let window = state.chats.window(acct, chat_id, from.as_deref())?;
    // More than a page: the cache started over, and what was on screen may lie before it.
    if window.messages.is_empty() { state.chats.window(acct, chat_id, None) } else { Ok(window) }
}

/// Messages on this PC with these words. No network.
#[tauri::command]
pub async fn chat_search(state: State<'_, AppState>, account_id: AccountId, query: String) -> Result<Vec<Hit>> {
    state.chats.search(&account_id.key(&state)?, &query, 20, None)
}

/// A chat brought up to date, from the oldest message on screen (`from`) on.
#[tauri::command]
pub async fn chat_sync(state: State<'_, AppState>, account_id: AccountId, chat_id: String, from: Option<String>) -> Result<Window> {
    let acct = account_id.key(&state)?;
    account_id.fetch(&state, &chat_id).await?;
    on_screen(&state, &acct, &chat_id, from)
}

/// The page before a message: from the store, else from the service.
#[tauri::command]
pub async fn chat_older(state: State<'_, AppState>, account_id: AccountId, chat_id: String, before: Before) -> Result<Window> {
    let acct = account_id.key(&state)?;
    let cached = state.chats.older(&acct, &chat_id, &before)?;
    if !cached.messages.is_empty() || !cached.more {
        return Ok(cached);
    }
    account_id.fetch_older(&state, &chat_id, &before).await?;
    state.chats.older(&acct, &chat_id, &before)
}

/// Queues a message and returns: `chat-sent` says how it went, even to a window opened since.
#[tauri::command]
pub async fn chat_send(app: AppHandle, state: State<'_, AppState>, account_id: AccountId, chat_id: String, id: String, message: Outgoing) -> Result<()> {
    account_id.check(&message)?;
    let acct = account_id.key(&state)?;
    state.chats.queue(&acct, &account_id.now(&state, &acct, &chat_id)?, &id, &message, now())?;
    send_queued(&app, account_id);
    Ok(())
}

/// Sends one that failed again. False when it isn't in the outbox (saving it there failed).
#[tauri::command]
pub async fn chat_retry(app: AppHandle, state: State<'_, AppState>, account_id: AccountId, id: String) -> Result<bool> {
    let found = state.chats.retry(&account_id.key(&state)?, &id)?;
    #[cfg(desktop)]
    state.requests.went(&Core::from(&app), id.as_str(), crate::agent::requests::Went::Waiting);
    send_queued(&app, account_id);
    Ok(found)
}

#[tauri::command]
pub async fn chat_discard(app: AppHandle, state: State<'_, AppState>, account_id: AccountId, id: String) -> Result<()> {
    state.chats.discard(&account_id.key(&state)?, &id)?;
    #[cfg(desktop)]
    state.requests.went(&Core::from(&app), id.as_str(), crate::agent::requests::Went::TakenBack);
    #[cfg(mobile)]
    let _ = app;
    Ok(())
}

#[tauri::command]
pub async fn chat_draft(state: State<'_, AppState>, account_id: AccountId, chat_id: String, draft: Option<Value>) -> Result<()> {
    let (acct, chat_id) = here(&state, account_id, &chat_id)?;
    state.chats.set_draft(&acct, &chat_id, draft.as_ref())
}

/// Held while an account's messages are on their way out. One service being slow doesn't
/// hold up another.
static SENDING: LazyLock<std::sync::Mutex<HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>> = LazyLock::new(Default::default);

pub(crate) fn sending(account_id: AccountId) -> Arc<tokio::sync::Mutex<()>> {
    SENDING.lock().unwrap_or_else(|e| e.into_inner()).entry(account_id).or_default().clone()
}

/// Starts sending what's queued. In the desktop's unit tests that's only noted (`Core::told`).
pub fn send_queued(app: impl Into<Core>, account_id: AccountId) {
    let core = app.into();
    #[cfg(all(test, desktop))]
    core.note("chat-kick", json!(account_id));
    #[cfg(not(all(test, desktop)))]
    tauri::async_runtime::spawn(async move { drain(&core, account_id).await });
}

/// Sends what's queued, one at a time so messages arrive in the order they were written.
pub(crate) async fn drain(core: &Core, account_id: AccountId) {
    let turn = sending(account_id);
    let _turn = turn.lock().await;
    let state = core.state();
    let Ok(acct) = account_id.key(state) else { return };
    loop {
        let p = match state.chats.take_queued(&acct) {
            Ok(Some(p)) => p,
            Ok(None) => return,
            Err(e) => return log::error!("chat outbox: {e}"),
        };
        let mut said = json!({ "accountId": account_id, "chatId": p.chat_id, "id": p.id });
        let sent = match account_id.post(state, &p.chat_id, &p.id, &p.out).await {
            // It has gone, whatever the store says next.
            Ok(m) => state.chats.sent(&acct, &account_id.now(state, &acct, &p.chat_id).unwrap_or_else(|_| p.chat_id.clone()), &p.id, &m, &model::sent_preview(&p.out.text)).map(|_| m),
            Err(e) => state.chats.failed(&p.id, &e.to_string()).and(Err(e)),
        };
        #[cfg(desktop)]
        {
            use crate::agent::requests::Went;
            state.requests.went(core, p.id.as_str(), sent.as_ref().map_or_else(|e| Went::Failed(e.to_string()), |_| Went::Sent));
        }
        match sent {
            Ok(m) => said["message"] = serde_json::to_value(m).unwrap_or_default(),
            Err(e) => said["error"] = e.to_string().into(),
        }
        let _ = core.emit(EVENT_SENT, said);
    }
}

#[tauri::command]
pub async fn chat_edit(state: State<'_, AppState>, account_id: AccountId, chat_id: String, message_id: String, text: String) -> Result<Edited> {
    let acct = account_id.key(&state)?;
    let now = account_id.edit(&state, &chat_id, &message_id, &text).await?;
    state.chats.edit_message(&acct, &chat_id, &message_id, |m| {
        m.html = now.html.clone();
        m.edit_text = now.edit_text.clone();
        m.edited = true;
    })?;
    Ok(now)
}

/// Deletes one of my messages for everyone, or brings it back.
#[tauri::command]
pub async fn chat_delete(state: State<'_, AppState>, account_id: AccountId, chat_id: String, message_id: String, undo: bool) -> Result<()> {
    let acct = account_id.key(&state)?;
    account_id.delete(&state, &chat_id, &message_id, undo).await?;
    // Its content stays until the service's own copy of the deleted message replaces it, for undo.
    state.chats.edit_message(&acct, &chat_id, &message_id, |m| m.deleted = !undo)
}

#[tauri::command]
pub async fn chat_react(state: State<'_, AppState>, account_id: AccountId, chat_id: String, message_id: String, emoji: String, on: bool) -> Result<()> {
    react(&state, account_id, &chat_id, &message_id, &emoji, on).await
}

/// Puts one of my reactions on a message or takes it off, at the service and here.
pub async fn react(state: &AppState, account_id: AccountId, chat_id: &str, message_id: &str, emoji: &str, on: bool) -> Result<()> {
    let acct = account_id.key(state)?;
    account_id.react(state, chat_id, message_id, emoji, on).await?;
    state.chats.edit_message(&acct, chat_id, message_id, |m| model::react(&mut m.reactions, emoji, on))
}

/// Marks a chat read or unread, here and at the service.
#[tauri::command]
pub async fn chat_mark(state: State<'_, AppState>, account_id: AccountId, chat_id: String, unread: bool) -> Result<()> {
    mark(&state, account_id, &chat_id, unread).await
}

pub async fn mark(state: &AppState, account_id: AccountId, chat_id: &str, unread: bool) -> Result<()> {
    let (acct, chat_id) = here(state, account_id, chat_id)?;
    // Here first, so a list on its way from the service doesn't undo it.
    state.chats.set_unread(&acct, &chat_id, unread)?;
    if let Err(e) = account_id.mark(state, &chat_id, unread).await {
        state.chats.set_unread(&acct, &chat_id, !unread)?;
        return Err(e);
    }
    Ok(())
}

/// Puts a chat away until somebody writes in it, or back in the inbox. Only here: no
/// service has such a thing.
#[tauri::command]
pub async fn chat_done(state: State<'_, AppState>, account_id: AccountId, chat_id: String, done: bool) -> Result<()> {
    let (acct, chat_id) = here(&state, account_id, &chat_id)?;
    state.chats.set_done(&acct, &chat_id, done)
}

/// Puts a chat away until `wake_at` (milliseconds since 1970), or until somebody writes in it.
#[tauri::command]
pub async fn chat_snooze(state: State<'_, AppState>, account_id: AccountId, chat_id: String, wake_at: i64) -> Result<()> {
    let (acct, chat_id) = here(&state, account_id, &chat_id)?;
    state.chats.snooze(&acct, &chat_id, wake_at)
}

/// People whose name or address starts with `query`.
#[tauri::command]
pub async fn chat_people(state: State<'_, AppState>, account_id: AccountId, query: String) -> Result<Vec<Person>> {
    account_id.people(&state, &query).await
}

/// Starts a chat. With one person it's the chat you already have with them, if there is one.
#[tauri::command]
pub async fn chat_create(state: State<'_, AppState>, account_id: AccountId, people: Vec<Person>, topic: Option<String>) -> Result<Chat> {
    account_id.create(&state, people, topic.as_deref()).await
}

/// The image type from its first bytes. SVG (which can carry script) isn't one of them.
fn sniff(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

/// A picture in a message, as a data URI. One the service keeps comes from there; anything
/// else is fetched as any web page would.
#[tauri::command]
pub async fn chat_image(state: State<'_, AppState>, account_id: AccountId, url: String) -> Result<String> {
    let kept = account_id.keeps_picture(&url);
    let acct = account_id.key(&state)?;
    // A service's pictures never change under one address.
    let cached = if kept { state.chats.picture(&acct, &url, now())? } else { None };
    let (kind, bytes) = match cached {
        Some(found) => found,
        None => {
            let (kind, bytes) = if kept {
                let bytes = account_id.picture(&state, &url).await?;
                (sniff(&bytes).ok_or_else(|| AppError::Other("not a picture PeetMail can show".into()))?.to_string(), bytes)
            } else {
                crate::mail::fetch_image(&state.http, &url).await?
            };
            if bytes.len() > MAX_FETCHED_BYTES {
                return Err(AppError::Other("that picture is too big to show".into()));
            }
            if kept {
                account_id.keep_picture(&state, &acct, &url, &kind, &bytes)?;
            }
            (kind, bytes)
        }
    };
    Ok(format!("data:{kind};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

/// Opens the nth file in a message in its default app, from a copy in PeetMail's temp folder.
#[tauri::command]
pub async fn chat_file(app: AppHandle, state: State<'_, AppState>, account_id: AccountId, chat_id: String, message_id: String, n: usize) -> Result<()> {
    let name = account_id.file_name(&state, &chat_id, &message_id, n)?;
    if let Some(ext) = crate::mail::risky_extension(&name) {
        return Err(AppError::Other(format!("PeetMail doesn't open .{ext} files from chats, because they can run programs.")));
    }
    let dir = crate::commands::attachments_dir(&app)?.join("chat");
    let key = format!("{}/{chat_id}/{message_id}/{n}", account_id.key(&state)?);
    let folder = crate::mail::folder_for_opening(&dir, &key);
    account_id.opened(&state, &chat_id, &message_id, &folder)?;
    let path = crate::mail::copy_for_opening(&dir, &key, &name, account_id.file(&state, &chat_id, &message_id, n)).await?;
    // Again: the message can have gone while its file was coming, and then this must too. With
    // the account gone as well there's nobody left to clear it up.
    if let Err(e) = account_id.opened(&state, &chat_id, &message_id, &folder) {
        let _ = std::fs::remove_dir_all(&folder);
        return Err(e);
    }
    crate::commands::open_file(&app, &path, &name).await
}

/// The services a phone can be linked for. Local: no network.
#[cfg(desktop)]
#[tauri::command]
pub async fn chat_linkable() -> Result<Vec<provider::Provider>> {
    Ok(provider::linkable())
}

/// Links a phone. `chat-link` events with the number this returns say how it goes: the code to
/// scan, then the account.
#[cfg(desktop)]
#[tauri::command]
pub async fn chat_link(app: AppHandle, provider: provider::Provider) -> Result<i64> {
    provider::link(&app, provider)
}

#[cfg(desktop)]
#[tauri::command]
pub async fn chat_link_cancel(id: i64) -> Result<()> {
    provider::cancel_link(id);
    Ok(())
}

/// Takes PeetMail off the phone's list of linked devices, and with `forget` the account's
/// messages off this PC. Returns what the user still has to do, if anything.
#[cfg(desktop)]
#[tauri::command]
pub async fn chat_unlink(app: AppHandle, state: State<'_, AppState>, account_id: AccountId, forget: bool) -> Result<Option<String>> {
    account_id.unlink(&app, &state, forget).await
}

/// Where a chat is now, if it went by another id when the window learned of it.
#[tauri::command]
pub async fn chat_now(state: State<'_, AppState>, account_id: AccountId, chat_id: String) -> Result<String> {
    Ok(here(&state, account_id, &chat_id)?.1)
}

/// Opens the chat window, or brings it to the front. Async: making a window from a sync
/// command deadlocks on Windows.
#[tauri::command]
pub async fn open_chat(app: AppHandle) -> Result<()> {
    #[cfg(desktop)]
    return crate::show_chat_window(&app).map_err(|e| AppError::Other(format!("couldn't open the chat window: {e}")));
    #[cfg(mobile)]
    {
        let _ = app;
        Err(AppError::Other("Chat isn't available on phones yet.".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_recognised_by_their_content() {
        assert_eq!(sniff(b"\x89PNG\r\n"), Some("image/png"));
        assert_eq!(sniff(b"<svg onload=x()>"), None);
    }
}
