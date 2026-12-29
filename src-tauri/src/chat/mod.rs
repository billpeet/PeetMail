//! Teams chat (experimental): one-on-one, group and meeting chats of a work or school
//! account, through Microsoft Graph, in a window of its own (`/chat`).
//!
//! The window shows what's in `chat.db` (store.rs), so it never waits for the network;
//! Teams only brings that up to date (`chat_refresh`, `chat_sync`) and carries what the user
//! does. Sends go through an outbox there, so closing the window doesn't lose one.
//!
//! **No polling.** Microsoft allows checking a Teams resource for changes once a day; more
//! than that breaks the API's terms and can get PeetMail's app registration suspended, which
//! mail sign-in uses too. So nothing here runs on a timer. The window reloads when the user
//! does something: opens it, comes back to it, opens a chat or presses Ctrl+R. With a sync
//! server PeetMail is told when something arrives, and fetches just that (live.rs).

mod html;
pub mod live;
mod parse;
pub mod store;

use std::collections::VecDeque;
use std::sync::Arc;

use base64::Engine;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::auth;
use crate::db;
use crate::error::{AppError, Result};
use crate::graph;
use crate::mail::graph_call;
use crate::state::AppState;

use html::{Image, Mention};
use parse::{Chat, Message, Person, Quote};
use store::{Before, Hit, Known, Start, Window, PAGE};

/// Reads, sends, edits, reacts and creates chats. Users can consent to it themselves, unless
/// their organisation turned that off.
const SCOPE_CHAT: &str = "Chat.ReadWrite";

/// Graph takes about 4 MB per request, and base64 adds a third.
const MAX_IMAGE_BYTES: usize = 3 * 1024 * 1024;
/// The most a picture from a message may weigh.
const MAX_FETCHED_BYTES: usize = 20 * 1024 * 1024;

/// A message left the outbox, or couldn't: `{accountId, chatId, id, message?, error?}`.
const EVENT_SENT: &str = "chat-sent";

/// Inbox chats whose new messages are fetched before they're opened.
const AHEAD: usize = 12;
const AHEAD_AT_ONCE: usize = 3;
/// The first look at an account's chats goes back this far; later ones to what's known.
const FIRST_LOOK_MS: i64 = 7 * 86_400_000;
/// What's asked of the list of chats: who's in them and their last message, latest first.
const CHATS_QUERY: &str = "$expand=members,lastMessagePreview&$orderby=lastMessagePreview/createdDateTime desc";
/// Pages of chats one refresh reads at most (25 chats each).
const LIST_PAGES: usize = 10;

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// A URL under the Graph base, with each part encoded as one path segment.
fn url(parts: &[&str]) -> Result<url::Url> {
    let mut u = url::Url::parse(graph::base()).map_err(|e| AppError::Other(e.to_string()))?;
    u.path_segments_mut().map_err(|_| AppError::Other("bad Graph address".into()))?.extend(parts);
    Ok(u)
}

/// A link Graph gave for a next page. It comes back through the page, and the account's
/// token goes with the request, so it has to point at Graph.
fn next_page(link: &str) -> Result<String> {
    let u = url::Url::parse(link).map_err(|_| AppError::Other("bad page link".into()))?;
    if !u.as_str().starts_with(&format!("{}/", graph::base())) {
        return Err(AppError::Other("that page link isn't Graph's".into()));
    }
    Ok(u.into())
}

async fn get(state: &AppState, account_id: i64, url: &str) -> Result<Value> {
    graph_call(state, account_id, Method::GET, url, None, &[]).await
}

async fn write(state: &AppState, account_id: i64, method: Method, parts: &[&str], body: &Value) -> Result<Value> {
    graph_call(state, account_id, method, url(parts)?.as_str(), Some(body), &[]).await
}

fn account(state: &AppState, account_id: i64) -> Result<db::Account> {
    let accounts = state.db.with(|c| db::list_accounts(c))?;
    accounts.into_iter().find(|a| a.id == account_id).ok_or_else(|| AppError::Other("no such account".into()))
}

/// How the store knows an account.
fn acct(email: &str) -> String {
    email.to_lowercase()
}

/// Whose chats: the store's key, and my object id in the account's directory.
#[derive(Clone)]
struct Me {
    acct: String,
    id: String,
}

/// The id is asked for once.
async fn me(state: &AppState, account_id: i64) -> Result<Me> {
    let email = account(state, account_id)?.email;
    let acct = acct(&email);
    if let Some(id) = state.chats.my_id(&acct)? {
        return Ok(Me { acct, id });
    }
    let found = get(state, account_id, &format!("{}/me?$select=id", graph::base())).await?;
    let id = found["id"].as_str().unwrap_or_default().to_string();
    if !crate::commands::is_guid(&id) {
        // Outlook.com accounts have short ids, and no Teams API.
        return Err(AppError::Other(format!("Teams chat needs a work or school account. {email} is a personal one.")));
    }
    state.chats.set_my_id(&acct, &id)?;
    Ok(Me { acct, id })
}

fn acct_of(state: &AppState, account_id: i64) -> Result<String> {
    Ok(acct(&account(state, account_id)?.email))
}

/// An account was signed out here (commands.rs).
pub fn forget(state: &AppState, email: &str) {
    if let Err(e) = state.chats.forget(&acct(email)) {
        log::error!("removing a signed-out account's chats: {e}");
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatAccount {
    id: i64,
    email: String,
    /// It has been given access to chats.
    connected: bool,
}

/// Whether an account has been given access to chats.
async fn has_access(state: &AppState, account_id: i64) -> Result<bool> {
    Ok(state.stored_scopes(account_id).await?.is_some_and(|s| auth::has_scope(&s, SCOPE_CHAT)))
}

/// The accounts that have been.
async fn connected(state: &AppState) -> Result<Vec<i64>> {
    let mut out = Vec::new();
    for a in state.db.with(|c| db::list_accounts(c))? {
        if a.provider == "microsoft" && a.signed_in && has_access(state, a.id).await? {
            out.push(a.id);
        }
    }
    Ok(out)
}

/// The Microsoft accounts signed in here. Local: no network.
#[tauri::command]
pub async fn chat_accounts(state: State<'_, AppState>) -> Result<Vec<ChatAccount>> {
    let mut out = Vec::new();
    for a in state.db.with(|c| db::list_accounts(c))? {
        if a.provider == "microsoft" && a.signed_in {
            let connected = has_access(&state, a.id).await?;
            out.push(ChatAccount { id: a.id, email: a.email, connected });
        }
    }
    Ok(out)
}

/// Asks the user to give PeetMail access to an account's chats, in the browser.
#[tauri::command]
pub async fn chat_connect(app: AppHandle, state: State<'_, AppState>, account_id: i64) -> Result<()> {
    me(&state, account_id).await?;
    // The directory permission finds people to start a chat with.
    let scopes = vec![SCOPE_CHAT.to_string(), auth::SCOPE_DIRECTORY.to_string()];
    crate::commands::reconnect_account(app, state, account_id, Some(scopes)).await?;
    Ok(())
}

/// What's here already: chats, drafts and unsent messages. No network.
#[tauri::command]
pub async fn chat_start(state: State<'_, AppState>, account_id: i64) -> Result<Start> {
    state.chats.start(&acct_of(&state, account_id)?)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatList {
    chats: Vec<Chat>,
    /// Where older chats than those are.
    next: Option<String>,
}

/// Pages of Teams' list of chats, latest first, until `enough` of a page.
async fn list_pages(state: &AppState, account_id: i64, me: &Me, first: String, enough: impl Fn(&[Chat]) -> bool) -> Result<Option<String>> {
    let (mut chats, mut hidden) = (Vec::new(), Vec::new());
    let mut next = Some(first);
    for _ in 0..LIST_PAGES {
        let Some(url) = next.take() else { break };
        let v = get(state, account_id, &url).await?;
        let page = parse::page(&v, |c| parse::chat(c, &me.id));
        hidden.extend(parse::hidden(&v));
        next = page.next;
        let stop = enough(&page.items);
        chats.extend(page.items);
        if stop {
            break;
        }
    }
    // Signed out while it loaded: its chats are gone from here and stay gone.
    account(state, account_id)?;
    // All of it or none: saving the first pages alone would hide that the others are missing.
    state.chats.save_list(&me.acct, &chats, &hidden, now())?;
    Ok(next)
}

/// Everything in the list since the latest that's known. Returns where older chats are.
async fn refresh_list(state: &AppState, account_id: i64, me: &Me) -> Result<Option<String>> {
    let known = state.chats.newest(&me.acct)?.unwrap_or_else(|| now() - FIRST_LOOK_MS);
    let first = format!("{}/me/chats?{CHATS_QUERY}&$top=50", graph::base());
    list_pages(state, account_id, me, first, |page| page.last().and_then(|c| parse::millis(&c.last_at)).is_some_and(|at| at <= known)).await
}

/// Brings the list of chats up to date, then fetches what's new in the inbox's ahead of
/// their being opened.
#[tauri::command]
pub async fn chat_refresh(app: AppHandle, state: State<'_, AppState>, account_id: i64) -> Result<ChatList> {
    let me = me(&state, account_id).await?;
    let next = refresh_list(&state, account_id, &me).await?;
    let cutoff = now() - state.cache_limits()?.cache_days * 86_400_000;
    state.chats.prune(cutoff)?;
    let chats = state.chats.chats(&me.acct)?;
    tauri::async_runtime::spawn(fetch_ahead(app, account_id, me));
    Ok(ChatList { chats, next })
}

/// Chats further back, skipping pages that are all here already.
#[tauri::command]
pub async fn chat_list_more(state: State<'_, AppState>, account_id: i64, next: String) -> Result<ChatList> {
    let me = me(&state, account_id).await?;
    let have: std::collections::HashSet<String> = state.chats.chats(&me.acct)?.into_iter().map(|c| c.id).collect();
    let next = list_pages(&state, account_id, &me, next_page(&next)?, |page| page.iter().any(|c| !have.contains(&c.id))).await?;
    Ok(ChatList { chats: state.chats.chats(&me.acct)?, next })
}

async fn fetch_ahead(app: AppHandle, account_id: i64, me: Me) {
    let state = app.state::<AppState>();
    let ids = match state.chats.stale(&me.acct, AHEAD) {
        Ok(ids) => ids,
        Err(e) => return log::warn!("chats to fetch ahead: {e}"),
    };
    let (queue, me) = (Arc::new(std::sync::Mutex::new(VecDeque::from(ids))), Arc::new(me));
    for _ in 0..AHEAD_AT_ONCE {
        let (app, queue, me) = (app.clone(), queue.clone(), me.clone());
        tauri::async_runtime::spawn(async move {
            let next = || queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
            while let Some(id) = next() {
                // Opening the chat tries again and says what's wrong.
                if let Err(e) = fetch(&app.state::<AppState>(), account_id, &me, &id).await {
                    log::warn!("fetching a chat ahead: {e}");
                    queue.lock().unwrap_or_else(|e| e.into_inner()).clear();
                }
            }
        });
    }
}

fn messages_url(chat_id: &str, query: &str) -> Result<String> {
    let mut u = url(&["chats", chat_id, "messages"])?;
    u.set_query(Some(&format!("$top={PAGE}&{query}")));
    Ok(u.into())
}

/// Brings a chat's cached messages up to date: what changed since last time (new, edited,
/// deleted, reacted to), or its newest page when that isn't known or is too much.
async fn fetch(state: &AppState, account_id: i64, me: &Me, chat_id: &str) -> Result<()> {
    keep(state, me, chat_id, download(state, account_id, me, chat_id).await?)
}

/// What `fetch` got from Teams, before it's in the store.
struct Fetched {
    page: parse::Page<Message>,
    last_change: Option<String>,
    /// Only what changed, rather than the newest page.
    changes: bool,
}

async fn download(state: &AppState, account_id: i64, me: &Me, chat_id: &str) -> Result<Fetched> {
    let read = |v: &Value, changes| Fetched { page: parse::page(v, |m| parse::message(m, &me.id)), last_change: parse::last_change(v), changes };
    if let Known::UpTo(mark) = state.chats.known(&me.acct, chat_id)? {
        let v = get(state, account_id, &messages_url(chat_id, &format!("$orderby=lastModifiedDateTime desc&$filter=lastModifiedDateTime gt {mark}"))?).await?;
        // A full page may not be all of it.
        if v["value"].as_array().map_or(0, Vec::len) < PAGE {
            return Ok(read(&v, true));
        }
    }
    let v = get(state, account_id, &messages_url(chat_id, "$orderby=createdDateTime desc")?).await?;
    Ok(read(&v, false))
}

/// Only into a chat the store has.
fn keep(state: &AppState, me: &Me, chat_id: &str, got: Fetched) -> Result<()> {
    let (messages, mark) = (&got.page.items, got.last_change.as_deref());
    if got.changes {
        state.chats.save_changes(&me.acct, chat_id, messages, mark)
    } else {
        state.chats.replace(&me.acct, chat_id, messages, mark, got.page.next.is_none())
    }
}

/// A chat as it's cached: its newest page, far enough back to show the message `around`, or
/// everything since the oldest message on screen (`from`). No network.
#[tauri::command]
pub async fn chat_cached(state: State<'_, AppState>, account_id: i64, chat_id: String, around: Option<String>, from: Option<String>) -> Result<Window> {
    let acct = acct_of(&state, account_id)?;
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
pub async fn chat_search(state: State<'_, AppState>, account_id: i64, query: String) -> Result<Vec<Hit>> {
    state.chats.search(&acct_of(&state, account_id)?, &query, 20)
}

/// A chat brought up to date, from the oldest message on screen (`from`) on.
#[tauri::command]
pub async fn chat_sync(state: State<'_, AppState>, account_id: i64, chat_id: String, from: Option<String>) -> Result<Window> {
    let me = me(&state, account_id).await?;
    fetch(&state, account_id, &me, &chat_id).await?;
    on_screen(&state, &me.acct, &chat_id, from)
}

/// The page before a message: from the cache, else from Teams.
#[tauri::command]
pub async fn chat_older(state: State<'_, AppState>, account_id: i64, chat_id: String, before: Before) -> Result<Window> {
    let me = me(&state, account_id).await?;
    let cached = state.chats.older(&me.acct, &chat_id, &before)?;
    if !cached.messages.is_empty() || !cached.more {
        return Ok(cached);
    }
    let v = get(&state, account_id, &messages_url(&chat_id, &format!("$orderby=createdDateTime desc&$filter=createdDateTime lt {}", before.at))?).await?;
    let page = parse::page(&v, |m| parse::message(m, &me.id));
    state.chats.save_older(&me.acct, &chat_id, &page.items, page.next.is_none() || page.items.is_empty())?;
    state.chats.older(&me.acct, &chat_id, &before)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Outgoing {
    pub text: String,
    #[serde(default)]
    pub mentions: Vec<Mention>,
    #[serde(default)]
    pub images: Vec<Image>,
    /// The message this answers, shown quoted above it.
    pub quote: Option<Quote>,
}

fn check_images(images: &[Image]) -> Result<()> {
    if images.iter().any(|i| !matches!(i.content_type.as_str(), "image/png" | "image/jpeg" | "image/gif")) {
        return Err(AppError::Other("Teams takes PNG, JPEG and GIF pictures.".into()));
    }
    if images.iter().map(|i| i.data.len() / 4 * 3).sum::<usize>() > MAX_IMAGE_BYTES {
        return Err(AppError::Other("Those pictures are too big to send: 3 MB at most in one message.".into()));
    }
    Ok(())
}

/// Queues a message and returns: `chat-sent` says how it went, even to a window opened since.
#[tauri::command]
pub async fn chat_send(app: AppHandle, state: State<'_, AppState>, account_id: i64, chat_id: String, id: String, message: Outgoing) -> Result<()> {
    check_images(&message.images)?;
    state.chats.queue(&acct_of(&state, account_id)?, &chat_id, &id, &message, now())?;
    tauri::async_runtime::spawn(drain(app, account_id));
    Ok(())
}

/// Sends one that failed again. False when it isn't in the outbox (saving it there failed).
#[tauri::command]
pub async fn chat_retry(app: AppHandle, state: State<'_, AppState>, account_id: i64, id: String) -> Result<bool> {
    let found = state.chats.retry(&acct_of(&state, account_id)?, &id)?;
    tauri::async_runtime::spawn(drain(app, account_id));
    Ok(found)
}

#[tauri::command]
pub async fn chat_discard(state: State<'_, AppState>, account_id: i64, id: String) -> Result<()> {
    state.chats.discard(&acct_of(&state, account_id)?, &id)
}

#[tauri::command]
pub async fn chat_draft(state: State<'_, AppState>, account_id: i64, chat_id: String, draft: Option<Value>) -> Result<()> {
    state.chats.set_draft(&acct_of(&state, account_id)?, &chat_id, draft.as_ref())
}

/// Held while messages are on their way out.
static SENDING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Sends what's queued, one at a time so messages arrive in the order they were written.
async fn drain(app: AppHandle, account_id: i64) {
    let _turn = SENDING.lock().await;
    let state = app.state::<AppState>();
    let Ok(acct) = acct_of(&state, account_id) else { return };
    loop {
        let p = match state.chats.take_queued(&acct) {
            Ok(Some(p)) => p,
            Ok(None) => return,
            Err(e) => return log::error!("chat outbox: {e}"),
        };
        let mut said = json!({ "accountId": account_id, "chatId": p.chat_id, "id": p.id });
        let sent = match post(&state, account_id, &p.chat_id, &p.out).await {
            // It's at Teams whatever the store says next.
            Ok(m) => state.chats.sent(&acct, &p.chat_id, &p.id, &m, &parse::sent_preview(&p.out.text)).map(|_| m),
            Err(e) => state.chats.failed(&p.id, &e.to_string()).and(Err(e)),
        };
        match sent {
            Ok(m) => said["message"] = serde_json::to_value(m).unwrap_or_default(),
            Err(e) => said["error"] = e.to_string().into(),
        }
        let _ = app.emit(EVENT_SENT, said);
    }
}

async fn post(state: &AppState, account_id: i64, chat_id: &str, message: &Outgoing) -> Result<Message> {
    let me = me(state, account_id).await?;
    let body = html::outgoing(&message.text, &message.mentions, &message.images);
    let sent = match &message.quote {
        Some(q) => write(state, account_id, Method::POST, &["chats", chat_id, "messages", "replyWithQuote"], &json!({ "messageIds": [q.message_id], "replyMessage": body })).await?,
        None => write(state, account_id, Method::POST, &["chats", chat_id, "messages"], &body).await?,
    };
    parse::message(&sent, &me.id).ok_or_else(|| AppError::Other("Teams took the message but didn't send it back. Press Ctrl+R to see it.".into()))
}

/// What an edited message shows now.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Edited {
    html: String,
    edit_text: Option<String>,
}

#[tauri::command]
pub async fn chat_edit(state: State<'_, AppState>, account_id: i64, chat_id: String, message_id: String, text: String) -> Result<Edited> {
    let body = html::outgoing(&text, &[], &[]);
    write(&state, account_id, Method::PATCH, &["chats", &chat_id, "messages", &message_id], &body).await?;
    let content = body["body"]["content"].as_str().unwrap_or_default();
    let now = Edited { html: html::incoming(content, true, &[]), edit_text: html::editable_text(content, true) };
    state.chats.edit_message(&acct_of(&state, account_id)?, &chat_id, &message_id, |m| {
        m.html = now.html.clone();
        m.edit_text = now.edit_text.clone();
        m.edited = true;
    })?;
    Ok(now)
}

/// Deletes one of my messages for everyone, or brings it back.
#[tauri::command]
pub async fn chat_delete(state: State<'_, AppState>, account_id: i64, chat_id: String, message_id: String, undo: bool) -> Result<()> {
    let me = me(&state, account_id).await?;
    let action = if undo { "undoSoftDelete" } else { "softDelete" };
    write(&state, account_id, Method::POST, &["users", &me.id, "chats", &chat_id, "messages", &message_id, action], &json!({})).await?;
    // Its content stays until Teams' own copy of the deleted message replaces it, for undo.
    state.chats.edit_message(&me.acct, &chat_id, &message_id, |m| m.deleted = !undo)
}

#[tauri::command]
pub async fn chat_react(state: State<'_, AppState>, account_id: i64, chat_id: String, message_id: String, emoji: String, on: bool) -> Result<()> {
    let action = if on { "setReaction" } else { "unsetReaction" };
    write(&state, account_id, Method::POST, &["chats", &chat_id, "messages", &message_id, action], &json!({ "reactionType": emoji })).await?;
    state.chats.edit_message(&acct_of(&state, account_id)?, &chat_id, &message_id, |m| parse::react(&mut m.reactions, &emoji, on))
}

/// Marks a chat read or unread, here and in Teams.
#[tauri::command]
pub async fn chat_mark(state: State<'_, AppState>, account_id: i64, chat_id: String, unread: bool) -> Result<()> {
    let me = me(&state, account_id).await?;
    let tenant = state.chats.chat(&me.acct, &chat_id)?.and_then(|c| c.tenant_id);
    // Here first, so a list on its way from Teams doesn't undo it.
    state.chats.set_unread(&me.acct, &chat_id, unread)?;
    let action = if unread { "markChatUnreadForUser" } else { "markChatReadForUser" };
    let told = write(&state, account_id, Method::POST, &["chats", &chat_id, action], &json!({ "user": { "id": me.id, "tenantId": tenant } })).await;
    if let Err(e) = told {
        state.chats.set_unread(&me.acct, &chat_id, !unread)?;
        return Err(e);
    }
    Ok(())
}

/// Puts a chat away until somebody writes in it, or back in the inbox. Only here: Teams has
/// no such thing.
#[tauri::command]
pub async fn chat_done(state: State<'_, AppState>, account_id: i64, chat_id: String, done: bool) -> Result<()> {
    state.chats.set_done(&acct_of(&state, account_id)?, &chat_id, done)
}

/// Puts a chat away until `wake_at` (milliseconds since 1970), or until somebody writes in it.
#[tauri::command]
pub async fn chat_snooze(state: State<'_, AppState>, account_id: i64, chat_id: String, wake_at: i64) -> Result<()> {
    state.chats.snooze(&acct_of(&state, account_id)?, &chat_id, wake_at)
}

/// People in the organisation whose name or address starts with `query`.
#[tauri::command]
pub async fn chat_people(state: State<'_, AppState>, account_id: i64, query: String) -> Result<Vec<Person>> {
    let me = me(&state, account_id).await?;
    let q = query.trim().replace('\'', "''");
    if q.is_empty() {
        return Ok(vec![]);
    }
    let filter = ["displayName", "givenName", "surname", "mail", "userPrincipalName"].map(|f| format!("startswith({f},'{q}')")).join(" or ");
    let mut u = url(&["users"])?;
    u.query_pairs_mut().append_pair("$filter", &filter).append_pair("$select", "id,displayName,mail,userPrincipalName").append_pair("$top", "10");
    let found = parse::page(&get(&state, account_id, u.as_str()).await?, parse::user);
    Ok(found.items.into_iter().filter(|p| p.id.as_deref() != Some(me.id.as_str())).collect())
}

/// Graph's body for a new chat: me and everyone else, each with their role.
fn new_chat(me: &str, people: &[Person], topic: Option<&str>) -> Result<Value> {
    let member = |id: &str, guest: bool| {
        json!({
            "@odata.type": "#microsoft.graph.aadUserConversationMember",
            "roles": [if guest { "guest" } else { "owner" }],
            "user@odata.bind": format!("{}/users('{}')", graph::base(), id.replace('\'', "''")),
        })
    };
    let others: Vec<Value> = people.iter().filter_map(|p| p.id.as_deref().map(|id| member(id, p.guest))).collect();
    if others.is_empty() {
        return Err(AppError::Other("Choose someone to chat with.".into()));
    }
    let group = others.len() > 1;
    let members = [vec![member(me, false)], others].concat();
    let mut body = json!({ "chatType": if group { "group" } else { "oneOnOne" }, "members": members });
    // Only group chats can have a name.
    if let Some(topic) = topic.map(str::trim).filter(|t| group && !t.is_empty()) {
        body["topic"] = topic.into();
    }
    Ok(body)
}

/// Starts a chat. With one person it's the chat you already have with them, if there is one.
#[tauri::command]
pub async fn chat_create(state: State<'_, AppState>, account_id: i64, people: Vec<Person>, topic: Option<String>) -> Result<Chat> {
    let me = me(&state, account_id).await?;
    let body = new_chat(&me.id, &people, topic.as_deref())?;
    let created = write(&state, account_id, Method::POST, &["chats"], &body).await?;
    // The answer leaves the members out.
    let mut chat = parse::chat(&created, &me.id).ok_or_else(|| AppError::Other("Teams made the chat but it's hidden there.".into()))?;
    if chat.members.is_empty() {
        if created["topic"].as_str().is_none_or(str::is_empty) {
            chat.title = parse::title(&people);
        }
        chat.members = people;
    }
    state.chats.add_chat(&me.acct, &chat)?;
    Ok(state.chats.chat(&me.acct, &chat.id)?.unwrap_or(chat))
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

/// A picture in a message, as a data URI. One kept with the message on Graph is fetched with
/// the account's token; anything else is fetched as any web page would.
#[tauri::command]
pub async fn chat_image(state: State<'_, AppState>, account_id: i64, url: String) -> Result<String> {
    let hosted = html::is_hosted(&url);
    let acct = acct_of(&state, account_id)?;
    // Teams' pictures never change under one address.
    let cached = if hosted { state.chats.picture(&acct, &url, now())? } else { None };
    let (kind, bytes) = match cached {
        Some(found) => found,
        None => {
            let (kind, bytes) = if hosted {
                let bytes = crate::mail::graph_bytes(&state, account_id, &url).await?;
                (sniff(&bytes).ok_or_else(|| AppError::Other("not a picture PeetMail can show".into()))?.to_string(), bytes)
            } else {
                crate::mail::fetch_image(&state.http, &url).await?
            };
            if bytes.len() > MAX_FETCHED_BYTES {
                return Err(AppError::Other("that picture is too big to show".into()));
            }
            if hosted {
                state.chats.save_picture(&acct, &url, &kind, &bytes, now())?;
            }
            (kind, bytes)
        }
    };
    Ok(format!("data:{kind};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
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
        Err(AppError::Other("Teams chat isn't available on phones yet.".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_stay_inside_their_path_segment() {
        let u = url(&["chats", "19:a/../../me?x#y@thread.v2", "messages"]).unwrap();
        assert_eq!(u.as_str(), format!("{}/chats/19:a%2F..%2F..%2Fme%3Fx%23y@thread.v2/messages", graph::base()));
    }

    #[test]
    fn page_links_must_be_graphs() {
        let ok = format!("{}/me/chats?$skiptoken=abc", graph::base());
        assert_eq!(next_page(&ok).unwrap(), ok);
        for bad in ["https://evil.example/v1.0/me/chats", "https://graph.microsoft.com.evil.example/v1.0/x", "https://graph.microsoft.com/v1.0/../beta/me", "nonsense"] {
            assert!(next_page(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_new_chat_lists_me_and_gives_guests_their_role() {
        let p = |id: &str, guest| Person { id: Some(id.into()), name: id.into(), email: None, guest };
        let one = new_chat("me", &[p("sam", false)], Some("Ignored")).unwrap();
        assert_eq!(one["chatType"], "oneOnOne");
        assert!(one.get("topic").is_none(), "Graph refuses a name on a one-on-one chat");
        assert_eq!(one["members"][0]["user@odata.bind"], format!("{}/users('me')", graph::base()));
        let group = new_chat("me", &[p("sam", false), p("ann", true)], Some(" Launch ")).unwrap();
        assert_eq!((group["chatType"].as_str(), group["topic"].as_str()), (Some("group"), Some("Launch")));
        assert_eq!(group["members"][2]["roles"][0], "guest");
        assert!(new_chat("me", &[], None).is_err());
    }

    #[test]
    fn pictures_are_checked_before_sending_and_recognised_by_content() {
        let img = |t: &str, n: usize| Image { content_type: t.into(), data: "A".repeat(n) };
        assert!(check_images(&[img("image/png", 1000)]).is_ok());
        assert!(check_images(&[img("image/svg+xml", 10)]).is_err());
        assert!(check_images(&[img("image/png", 3_000_000), img("image/png", 3_000_000)]).is_err());
        assert_eq!(sniff(b"\x89PNG\r\n"), Some("image/png"));
        assert_eq!(sniff(b"<svg onload=x()>"), None);
    }
}
