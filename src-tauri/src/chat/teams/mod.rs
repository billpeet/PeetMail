//! Teams: one-on-one, group and meeting chats of a work or school account, through Microsoft
//! Graph. It signs in with the mail account's own tokens.
//!
//! **No polling.** Microsoft allows checking a Teams resource for changes once a day; more
//! than that breaks the API's terms and can get PeetMail's app registration suspended, which
//! mail sign-in uses too. So nothing here runs on a timer. The window reloads when the user
//! does something: opens it, comes back to it, opens a chat or presses Ctrl+R. With a sync
//! server PeetMail is told when something arrives, and fetches just that (live.rs).

mod html;
pub mod live;
mod parse;

use reqwest::Method;
use serde_json::{json, Value};
use tauri::{AppHandle, State};

use super::model::{millis, title, Chat, Edited, Image, Message, Outgoing, Person};
use super::now;
use super::provider::{AccountId, ChatAccount, Provider};
use super::store::{Before, Known, PAGE};
use crate::auth;
use crate::db;
use crate::error::{AppError, Result};
use crate::graph;
use crate::mail::graph_call;
use crate::state::AppState;

/// Reads, sends, edits, reacts and creates chats. Users can consent to it themselves, unless
/// their organisation turned that off.
const SCOPE_CHAT: &str = "Chat.ReadWrite";
/// Graph takes about 4 MB per request, and base64 adds a third.
const MAX_IMAGE_BYTES: usize = 3 * 1024 * 1024;
/// The first look at an account's chats goes back this far; later ones to what's known.
const FIRST_LOOK_MS: i64 = 7 * 86_400_000;
/// What's asked of the list of chats: who's in them and their last message, latest first.
const CHATS_QUERY: &str = "$expand=members,lastMessagePreview&$orderby=lastMessagePreview/createdDateTime desc";
/// Pages of chats one refresh reads at most (25 chats each).
const LIST_PAGES: usize = 10;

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

/// How the store knows an account: by its address, and nothing else (`store::COPIES`).
fn acct(email: &str) -> String {
    email.to_lowercase()
}

pub fn key_of(state: &AppState, account_id: i64) -> Result<String> {
    Ok(acct(&account(state, account_id)?.email))
}

/// The other way round.
pub fn by_key(state: &AppState, key: &str) -> Option<i64> {
    let accounts = state.db.with(|c| db::list_accounts(c)).ok()?;
    accounts.into_iter().find(|a| a.provider == "microsoft" && acct(&a.email) == key).map(|a| a.id)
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

/// An account was signed out here (commands.rs).
pub fn forget(state: &AppState, email: &str) {
    if let Err(e) = state.chats.forget(&acct(email)) {
        log::error!("removing a signed-out account's chats: {e}");
    }
}

/// Whether an account has been given access to chats.
async fn has_access(state: &AppState, account_id: i64) -> Result<bool> {
    Ok(state.stored_scopes(account_id).await?.is_some_and(|s| auth::has_scope(&s, SCOPE_CHAT)))
}

/// The accounts that have been.
async fn connected(state: &AppState) -> Result<Vec<i64>> {
    let mut out = Vec::new();
    for a in state.db.with(|c| db::list_accounts(c))? {
        if a.provider == "microsoft" && a.signed_in && a.shared_via.is_none() && has_access(state, a.id).await? {
            out.push(a.id);
        }
    }
    Ok(out)
}

/// The Microsoft accounts signed in here.
pub async fn accounts(state: &AppState) -> Result<Vec<ChatAccount>> {
    let mut out = Vec::new();
    for a in state.db.with(|c| db::list_accounts(c))? {
        if a.provider == "microsoft" && a.signed_in && a.shared_via.is_none() {
            let connected = has_access(state, a.id).await?;
            let id = AccountId::teams(a.id);
            let unread = if connected { state.chats.unread(&id.key(state)?)? } else { 0 };
            out.push(ChatAccount { id, provider: Provider::Teams, name: a.email, connected, unlinked: !connected, unread, bridged: false, bridgeable: false });
        }
    }
    Ok(out)
}

/// In the browser, on Microsoft's page.
pub async fn connect(app: AppHandle, state: State<'_, AppState>, account_id: i64) -> Result<()> {
    me(&state, account_id).await?;
    // The directory permission finds people to start a chat with.
    let scopes = vec![SCOPE_CHAT.to_string(), auth::SCOPE_DIRECTORY.to_string()];
    crate::commands::reconnect_account(app, state, account_id, Some(scopes)).await?;
    Ok(())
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
    list_pages(state, account_id, me, first, |page| page.last().and_then(|c| millis(&c.last_at)).is_some_and(|at| at <= known)).await
}

pub async fn refresh(state: &AppState, account_id: i64) -> Result<Option<String>> {
    refresh_list(state, account_id, &me(state, account_id).await?).await
}

/// Skips pages that are all here already.
pub async fn more_chats(state: &AppState, account_id: i64, next: &str) -> Result<Option<String>> {
    let me = me(state, account_id).await?;
    let have: std::collections::HashSet<String> = state.chats.chats(&me.acct)?.into_iter().map(|c| c.id).collect();
    list_pages(state, account_id, &me, next_page(next)?, |page| page.iter().any(|c| !have.contains(&c.id))).await
}

fn messages_url(chat_id: &str, query: &str) -> Result<String> {
    let mut u = url(&["chats", chat_id, "messages"])?;
    u.set_query(Some(&format!("$top={PAGE}&{query}")));
    Ok(u.into())
}

/// Brings a chat's cached messages up to date: what changed since last time (new, edited,
/// deleted, reacted to), or its newest page when that isn't known or is too much.
pub async fn fetch(state: &AppState, account_id: i64, chat_id: &str) -> Result<()> {
    let me = me(state, account_id).await?;
    keep(state, &me, chat_id, download(state, account_id, &me, chat_id).await?)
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

pub async fn fetch_older(state: &AppState, account_id: i64, chat_id: &str, before: &Before) -> Result<()> {
    let me = me(state, account_id).await?;
    let v = get(state, account_id, &messages_url(chat_id, &format!("$orderby=createdDateTime desc&$filter=createdDateTime lt {}", before.at))?).await?;
    let page = parse::page(&v, |m| parse::message(m, &me.id));
    state.chats.save_older(&me.acct, chat_id, &page.items, page.next.is_none() || page.items.is_empty())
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

pub fn check(message: &Outgoing) -> Result<()> {
    check_images(&message.images)
}

pub async fn post(state: &AppState, account_id: i64, chat_id: &str, message: &Outgoing) -> Result<Message> {
    let me = me(state, account_id).await?;
    let body = html::outgoing(&message.text, &message.mentions, &message.images);
    let sent = match &message.quote {
        Some(q) => write(state, account_id, Method::POST, &["chats", chat_id, "messages", "replyWithQuote"], &json!({ "messageIds": [q.message_id], "replyMessage": body })).await?,
        None => write(state, account_id, Method::POST, &["chats", chat_id, "messages"], &body).await?,
    };
    parse::message(&sent, &me.id).ok_or_else(|| AppError::Other("Teams took the message but didn't send it back. Press Ctrl+R to see it.".into()))
}

pub async fn edit(state: &AppState, account_id: i64, chat_id: &str, message_id: &str, text: &str) -> Result<Edited> {
    let body = html::outgoing(text, &[], &[]);
    write(state, account_id, Method::PATCH, &["chats", chat_id, "messages", message_id], &body).await?;
    let content = body["body"]["content"].as_str().unwrap_or_default();
    Ok(Edited { html: html::incoming(content, true, &[]), edit_text: html::editable_text(content, true) })
}

pub async fn delete(state: &AppState, account_id: i64, chat_id: &str, message_id: &str, undo: bool) -> Result<()> {
    let me = me(state, account_id).await?;
    let action = if undo { "undoSoftDelete" } else { "softDelete" };
    write(state, account_id, Method::POST, &["users", &me.id, "chats", chat_id, "messages", message_id, action], &json!({})).await?;
    Ok(())
}

pub async fn react(state: &AppState, account_id: i64, chat_id: &str, message_id: &str, emoji: &str, on: bool) -> Result<()> {
    let action = if on { "setReaction" } else { "unsetReaction" };
    write(state, account_id, Method::POST, &["chats", chat_id, "messages", message_id, action], &json!({ "reactionType": emoji })).await?;
    Ok(())
}

pub async fn mark(state: &AppState, account_id: i64, chat_id: &str, unread: bool) -> Result<()> {
    let me = me(state, account_id).await?;
    let tenant = state.chats.chat(&me.acct, chat_id)?.and_then(|c| c.tenant_id);
    let action = if unread { "markChatUnreadForUser" } else { "markChatReadForUser" };
    write(state, account_id, Method::POST, &["chats", chat_id, action], &json!({ "user": { "id": me.id, "tenantId": tenant } })).await?;
    Ok(())
}

/// People in the organisation whose name or address starts with `query`.
pub async fn people(state: &AppState, account_id: i64, query: &str) -> Result<Vec<Person>> {
    let me = me(state, account_id).await?;
    let q = query.trim();
    if q.is_empty() {
        return Ok(vec![]);
    }
    let mut u = url(&["users"])?;
    u.query_pairs_mut().append_pair("$filter", &crate::people::starts_with(q)).append_pair("$select", "id,displayName,mail,userPrincipalName").append_pair("$top", "10");
    let found = parse::page(&get(state, account_id, u.as_str()).await?, parse::user);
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
pub async fn create(state: &AppState, account_id: i64, people: Vec<Person>, topic: Option<&str>) -> Result<Chat> {
    let me = me(state, account_id).await?;
    let body = new_chat(&me.id, &people, topic)?;
    let created = write(state, account_id, Method::POST, &["chats"], &body).await?;
    // The answer leaves the members out.
    let mut chat = parse::chat(&created, &me.id).ok_or_else(|| AppError::Other("Teams made the chat but it's hidden there.".into()))?;
    if chat.members.is_empty() {
        if created["topic"].as_str().is_none_or(str::is_empty) {
            chat.title = title(&people);
        }
        chat.members = people;
    }
    state.chats.add_chat(&me.acct, &chat)?;
    Ok(state.chats.chat(&me.acct, &chat.id)?.unwrap_or(chat))
}

pub fn keeps_picture(url: &str) -> bool {
    html::is_hosted(url)
}

/// Fetched with the account's token, which goes to nobody but Graph.
pub async fn picture(state: &AppState, account_id: i64, url: &str) -> Result<Vec<u8>> {
    if !keeps_picture(url) {
        return Err(AppError::Other("that picture isn't kept at Teams".into()));
    }
    crate::mail::graph_bytes(state, account_id, url).await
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
    fn pictures_are_checked_before_sending() {
        let img = |t: &str, n: usize| Image { content_type: t.into(), data: "A".repeat(n) };
        assert!(check_images(&[img("image/png", 1000)]).is_ok());
        assert!(check_images(&[img("image/svg+xml", 10)]).is_err());
        assert!(check_images(&[img("image/png", 3_000_000), img("image/png", 3_000_000)]).is_err());
    }
}
