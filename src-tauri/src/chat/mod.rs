//! Teams chat (experimental): one-on-one, group and meeting chats of a work or school
//! account, through Microsoft Graph, in a window of its own (`/chat`).
//!
//! Nothing is kept in the database: the window holds what it has loaded, for as long as
//! it's open.
//!
//! **No polling.** Microsoft allows checking a Teams resource for changes once a day; more
//! than that breaks the API's terms and can get PeetMail's app registration suspended, which
//! mail sign-in uses too. So nothing here runs on a timer. The window reloads when the user
//! does something: opens it, comes back to it, opens a chat or presses Ctrl+R. Hearing about
//! messages as they arrive takes a Graph subscription with a public webhook (docs/CHAT.md).

mod html;
mod parse;

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use base64::Engine;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, State};

use crate::auth;
use crate::db;
use crate::error::{AppError, Result};
use crate::graph;
use crate::mail::graph_call;
use crate::state::AppState;

use html::{Image, Mention};
use parse::{Chat, Message, Page, Person};

/// Reads, sends, edits, reacts and creates chats. Users can consent to it themselves, unless
/// their organisation turned that off.
const SCOPE_CHAT: &str = "Chat.ReadWrite";

/// Graph takes about 4 MB per request, and base64 adds a third.
const MAX_IMAGE_BYTES: usize = 3 * 1024 * 1024;
/// The most a picture from a message may weigh.
const MAX_FETCHED_BYTES: usize = 20 * 1024 * 1024;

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

/// My object id in the account's directory, asked for once.
async fn my_id(state: &AppState, account_id: i64) -> Result<String> {
    // By address: account ids can be reused after a sign-out.
    static IDS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);
    let email = account(state, account_id)?.email;
    if let Some(id) = IDS.lock().unwrap_or_else(|e| e.into_inner()).get(&email) {
        return Ok(id.clone());
    }
    let me = get(state, account_id, &format!("{}/me?$select=id", graph::base())).await?;
    let id = me["id"].as_str().unwrap_or_default().to_string();
    if !crate::commands::is_guid(&id) {
        // Outlook.com accounts have short ids, and no Teams API.
        return Err(AppError::Other(format!("Teams chat needs a work or school account. {email} is a personal one.")));
    }
    IDS.lock().unwrap_or_else(|e| e.into_inner()).insert(email, id.clone());
    Ok(id)
}

fn account(state: &AppState, account_id: i64) -> Result<db::Account> {
    let accounts = state.db.with(|c| db::list_accounts(c))?;
    accounts.into_iter().find(|a| a.id == account_id).ok_or_else(|| AppError::Other("no such account".into()))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatAccount {
    id: i64,
    email: String,
    /// It has been given access to chats.
    connected: bool,
}

/// The Microsoft accounts signed in here. Local: no network.
#[tauri::command]
pub async fn chat_accounts(state: State<'_, AppState>) -> Result<Vec<ChatAccount>> {
    let mut out = Vec::new();
    for a in state.db.with(|c| db::list_accounts(c))? {
        if a.provider == "microsoft" && a.signed_in {
            let connected = state.stored_scopes(a.id).await?.is_some_and(|s| auth::has_scope(&s, SCOPE_CHAT));
            out.push(ChatAccount { id: a.id, email: a.email, connected });
        }
    }
    Ok(out)
}

/// Asks the user to give PeetMail access to an account's chats, in the browser.
#[tauri::command]
pub async fn chat_connect(app: AppHandle, state: State<'_, AppState>, account_id: i64) -> Result<()> {
    my_id(&state, account_id).await?;
    // The directory permission finds people to start a chat with.
    let scopes = vec![SCOPE_CHAT.to_string(), auth::SCOPE_DIRECTORY.to_string()];
    crate::commands::reconnect_account(app, state, account_id, Some(scopes)).await?;
    Ok(())
}

/// Chats, latest message first.
#[tauri::command]
pub async fn chat_list(state: State<'_, AppState>, account_id: i64, next: Option<String>) -> Result<Page<Chat>> {
    let me = my_id(&state, account_id).await?;
    let url = match next {
        Some(link) => next_page(&link)?,
        None => format!("{}/me/chats?$expand=members,lastMessagePreview&$orderby=lastMessagePreview/createdDateTime desc&$top=50", graph::base()),
    };
    Ok(parse::page(&get(&state, account_id, &url).await?, |v| parse::chat(v, &me)))
}

/// A chat's messages, newest first.
#[tauri::command]
pub async fn chat_messages(state: State<'_, AppState>, account_id: i64, chat_id: String, next: Option<String>) -> Result<Page<Message>> {
    let me = my_id(&state, account_id).await?;
    let url = match next {
        Some(link) => next_page(&link)?,
        None => {
            let mut u = url(&["chats", &chat_id, "messages"])?;
            u.set_query(Some("$top=50&$orderby=createdDateTime desc"));
            u.into()
        }
    };
    Ok(parse::page(&get(&state, account_id, &url).await?, |v| parse::message(v, &me)))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Outgoing {
    text: String,
    #[serde(default)]
    mentions: Vec<Mention>,
    #[serde(default)]
    images: Vec<Image>,
    /// The message this answers, shown quoted above it.
    quote: Option<String>,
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

#[tauri::command]
pub async fn chat_send(state: State<'_, AppState>, account_id: i64, chat_id: String, message: Outgoing) -> Result<Message> {
    let me = my_id(&state, account_id).await?;
    check_images(&message.images)?;
    let body = html::outgoing(&message.text, &message.mentions, &message.images);
    let sent = match &message.quote {
        Some(id) => write(&state, account_id, Method::POST, &["chats", &chat_id, "messages", "replyWithQuote"], &json!({ "messageIds": [id], "replyMessage": body })).await?,
        None => write(&state, account_id, Method::POST, &["chats", &chat_id, "messages"], &body).await?,
    };
    parse::message(&sent, &me).ok_or_else(|| AppError::Other("Teams took the message but didn't send it back. Press Ctrl+R to see it.".into()))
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
    Ok(Edited { html: html::incoming(content, true), edit_text: html::editable_text(content, true) })
}

/// Deletes one of my messages for everyone, or brings it back.
#[tauri::command]
pub async fn chat_delete(state: State<'_, AppState>, account_id: i64, chat_id: String, message_id: String, undo: bool) -> Result<()> {
    let me = my_id(&state, account_id).await?;
    let action = if undo { "undoSoftDelete" } else { "softDelete" };
    write(&state, account_id, Method::POST, &["users", &me, "chats", &chat_id, "messages", &message_id, action], &json!({})).await?;
    Ok(())
}

#[tauri::command]
pub async fn chat_react(state: State<'_, AppState>, account_id: i64, chat_id: String, message_id: String, emoji: String, on: bool) -> Result<()> {
    let action = if on { "setReaction" } else { "unsetReaction" };
    write(&state, account_id, Method::POST, &["chats", &chat_id, "messages", &message_id, action], &json!({ "reactionType": emoji })).await?;
    Ok(())
}

#[tauri::command]
pub async fn chat_mark_read(state: State<'_, AppState>, account_id: i64, chat_id: String, tenant_id: Option<String>) -> Result<()> {
    let me = my_id(&state, account_id).await?;
    let body = json!({ "user": { "id": me, "tenantId": tenant_id } });
    write(&state, account_id, Method::POST, &["chats", &chat_id, "markChatReadForUser"], &body).await?;
    Ok(())
}

/// People in the organisation whose name or address starts with `query`.
#[tauri::command]
pub async fn chat_people(state: State<'_, AppState>, account_id: i64, query: String) -> Result<Vec<Person>> {
    let me = my_id(&state, account_id).await?;
    let q = query.trim().replace('\'', "''");
    if q.is_empty() {
        return Ok(vec![]);
    }
    let filter = ["displayName", "givenName", "surname", "mail", "userPrincipalName"].map(|f| format!("startswith({f},'{q}')")).join(" or ");
    let mut u = url(&["users"])?;
    u.query_pairs_mut().append_pair("$filter", &filter).append_pair("$select", "id,displayName,mail,userPrincipalName").append_pair("$top", "10");
    let found = parse::page(&get(&state, account_id, u.as_str()).await?, parse::user);
    Ok(found.items.into_iter().filter(|p| p.id.as_deref() != Some(me.as_str())).collect())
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
    let me = my_id(&state, account_id).await?;
    let body = new_chat(&me, &people, topic.as_deref())?;
    let created = write(&state, account_id, Method::POST, &["chats"], &body).await?;
    // The answer leaves the members out.
    let mut chat = parse::chat(&created, &me).ok_or_else(|| AppError::Other("Teams made the chat but it's hidden there.".into()))?;
    if chat.members.is_empty() {
        if created["topic"].as_str().is_none_or(str::is_empty) {
            chat.title = parse::title(&people);
        }
        chat.members = people;
    }
    Ok(chat)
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
    let (kind, bytes) = if html::is_hosted(&url) {
        let bytes = crate::mail::graph_bytes(&state, account_id, &url).await?;
        (sniff(&bytes).ok_or_else(|| AppError::Other("not a picture PeetMail can show".into()))?.to_string(), bytes)
    } else {
        crate::mail::fetch_image(&state.http, &url).await?
    };
    if bytes.len() > MAX_FETCHED_BYTES {
        return Err(AppError::Other("that picture is too big to show".into()));
    }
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
