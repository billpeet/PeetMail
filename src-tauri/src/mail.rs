//! Mail sync against Microsoft Graph. Incremental via delta links, so steady-state
//! polls are one cheap request per folder (custom folders: only those with changes, see
//! mail_folders.rs).

use std::collections::HashSet;
use std::time::Instant;

use chrono::{Duration, Utc};
use reqwest::Method;
use serde::Serialize;
use serde_json::{json, Value};
use crate::context::Core;
use url::Url;

use crate::db::{self, Account, Folder, MessageUpsert};
use crate::error::{AppError, Result};
use crate::graph::{self, Again, PREFER_IMMUTABLE};
use crate::{outbox, sanitize, shared_mailboxes};
use crate::state::AppState;

const MESSAGE_FIELDS: &str = "id,conversationId,subject,from,toRecipients,ccRecipients,receivedDateTime,\
bodyPreview,isRead,flag,hasAttachments,importance,inferenceClassification";
/// Derived-type property: present only on meeting messages, so it identifies invites and
/// responses even when the response omits `@odata.type`.
const MEETING_FIELD: &str = "microsoft.graph.eventMessage/meetingMessageType";
const PAGE_SIZE: &str = "odata.maxpagesize=100";
/// A delta query with a date filter lists at most 5,000 messages, and doesn't say when it has
/// left some out. A listing this long gets the rest from an ordinary one (`list_rest`).
const DELTA_LIMIT: usize = 4_500;

pub const EVENT_MAIL_CHANGED: &str = "mail-changed";
pub const EVENT_SYNC_STATUS: &str = "sync-status";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub state: &'static str, // "syncing" | "idle" | "error"
    pub message: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MailChanged {
    account_id: i64,
    folder_id: i64,
}

pub async fn fetch_profile(http: &reqwest::Client, token: &str) -> Result<(String, Option<String>)> {
    let me = graph::get(http, token, &format!("{}/me?$select=displayName,mail,userPrincipalName", graph::base()), &[]).await?;
    let email = me["mail"]
        .as_str()
        .or_else(|| me["userPrincipalName"].as_str())
        .ok_or_else(|| AppError::Other("profile has no email address".into()))?
        .to_lowercase();
    Ok((email, me["displayName"].as_str().map(String::from)))
}

/// Graph request with the account's token, for its mailbox (`/me/`, also for a shared one: see
/// shared_mailboxes.rs). A 401 means the token was revoked or expired
/// early (password change, admin action, clock skew), so drop it, refresh, and retry once.
pub async fn graph_call(
    state: &AppState,
    account_id: i64,
    method: Method,
    url: &str,
    body: Option<&Value>,
    prefer: &[&str],
) -> Result<Value> {
    let url = &*shared_mailboxes::mailbox_url(state, account_id, url)?;
    let token = state.access_token(account_id).await?;
    match graph::request(&state.http, &token, method.clone(), url, body, prefer).await {
        Err(AppError::Graph { status: 401, .. }) => {
            log::warn!("graph returned 401 for account {account_id}, refreshing token");
            state.invalidate_access_token(account_id).await;
            let token = state.access_token(account_id).await?;
            graph::request(&state.http, &token, method, url, body, prefer).await
        }
        other => other,
    }
}

/// `graph_call`, for what mustn't happen twice: `again` says what it may ask again after. (A
/// 401 always: that's a clear no.)
#[allow(clippy::too_many_arguments)]
pub async fn graph_call_again(state: &AppState, account_id: i64, method: Method, url: &str, body: Option<&Value>, prefer: &[&str], again: Again) -> Result<Value> {
    let url = &*shared_mailboxes::mailbox_url(state, account_id, url)?;
    let token = state.access_token(account_id).await?;
    match graph::request_again(&state.http, &token, method.clone(), url, body, prefer, again).await {
        Err(AppError::Graph { status: 401, .. }) => {
            state.invalidate_access_token(account_id).await;
            let token = state.access_token(account_id).await?;
            graph::request_again(&state.http, &token, method, url, body, prefer, again).await
        }
        other => other,
    }
}

async fn graph_get(state: &AppState, account_id: i64, url: &str, prefer: &[&str]) -> Result<Value> {
    graph_call(state, account_id, Method::GET, url, None, prefer).await
}

pub async fn graph_bytes(state: &AppState, account_id: i64, url: &str) -> Result<Vec<u8>> {
    let url = &*shared_mailboxes::mailbox_url(state, account_id, url)?;
    let token = state.access_token(account_id).await?;
    match graph::get_bytes(&state.http, &token, url).await {
        Err(AppError::Graph { status: 401, .. }) => {
            state.invalidate_access_token(account_id).await;
            let token = state.access_token(account_id).await?;
            graph::get_bytes(&state.http, &token, url).await
        }
        other => other,
    }
}

/// Syncs every account. Errors are reported per account and don't stop the others. Asked for
/// while a sync is running, it's one with the others asked for meanwhile.
pub async fn sync_all(app: impl Into<Core>) -> Result<()> {
    let core = app.into();
    // Boxed: a whole sync is a large future, and a command's is put together on the main thread,
    // where Windows has 1 MB of stack for it and every copy made on the way.
    core.state().syncs.run(Box::pin(crate::telemetry::traced("sync.run", vec![], sync_all_accounts(&core)))).await
}

async fn sync_all_accounts(app: &Core) -> Result<()> {
    let state = app.state();
    let accounts = state.db.with(|c| db::list_accounts(c))?;
    #[cfg(desktop)]
    if let Err(e) = state.db.with(|c| crate::agent::forget_old_steps(c)) {
        log::warn!("forgetting agents' old steps: {e}");
    }
    let _ = app.emit(EVENT_SYNC_STATUS, SyncStatus { state: "syncing", message: None });

    let mut last_error = None;
    for account in accounts.iter().filter(|a| a.signed_in) {
        let provider = if account.provider == "google" { "google" } else { "microsoft" };
        let attrs = vec![crate::telemetry::attr(crate::telemetry::Key::Provider, provider)];
        if let Err(e) = crate::telemetry::traced("sync.account", attrs, sync_account(app, state, account)).await {
            log::error!("sync failed for {}: {e}", account.email);
            last_error = Some(format!("{}: {e}", account.email));
        }
    }

    // Inside the sync.run span, so this line links to the sync's trace.
    let synced = accounts.iter().filter(|a| a.signed_in).count();
    log::info!("sync finished: {synced} account(s), {}", if last_error.is_some() { "with errors" } else { "ok" });
    let status = match last_error {
        Some(msg) => SyncStatus { state: "error", message: Some(msg) },
        None => SyncStatus { state: "idle", message: None },
    };
    let _ = app.emit(EVENT_SYNC_STATUS, status);
    crate::notify::after_sync(app);
    // New mail that was screened (screen.rs) is on its way to Junk or Done. A background run
    // drains the outbox itself.
    if !app.is_background() && state.db.with(|c| outbox::newly_screened(c)).unwrap_or(false) {
        outbox::kick(app.clone());
    }
    // A background job's run is short; bodies are fetched when PeetMail is open again.
    if !app.is_background() {
        tauri::async_runtime::spawn(prefetch_bodies(app.clone()));
    }
    Ok(())
}

/// Bodies kept warm: the newest inbox messages plus every unread one.
const PREFETCH_NEWEST: i64 = 60;
const PREFETCH_MAX: i64 = 200;
const PREFETCH_CONCURRENCY: usize = 4;

/// Downloads bodies the user is likely to open next into the SQLite cache, so opening a
/// message never waits on the network. Runs after each sync; already-cached bodies are skipped.
pub async fn prefetch_bodies(app: Core) {
    let state = app.state();
    let Ok(_guard) = state.prefetch_lock.try_lock() else { return };
    let ids = match state.db.with(|c| db::bodies_to_prefetch(c, PREFETCH_NEWEST, PREFETCH_MAX)) {
        Ok(ids) => obtainable(state, ids),
        Err(e) => return log::error!("prefetch query: {e}"),
    };
    if ids.is_empty() {
        return;
    }
    log::info!("prefetching {} message bodies", ids.len());
    let mut tasks = tokio::task::JoinSet::new();
    for id in ids {
        while tasks.len() >= PREFETCH_CONCURRENCY {
            tasks.join_next().await;
        }
        let app = app.clone();
        // Background: Gmail calls wait for quota budget, ahead of nothing you open yourself.
        tasks.spawn(crate::gmail::background(async move {
            let state = app.state();
            if let Err(e) = message_body(state, id).await {
                log::info!("prefetch body {id}: {e}");
            }
        }));
    }
    while tasks.join_next().await.is_some() {}
}

/// Without the messages of accounts that have to sign in again: none of theirs would come.
fn obtainable(state: &AppState, mut ids: Vec<i64>) -> Vec<i64> {
    ids.retain(|id| {
        let account = state.db.with(|c| db::message_remote(c, *id)).ok().flatten().map(|(a, _)| a);
        !account.is_some_and(|a| state.sign_in_refused(a))
    });
    ids
}

/// Well-known folders kept in sync, inside the mail window (custom ones: mail_folders.rs). Sent is synced so threads show your
/// replies; Archive, Deleted Items and Junk Email back the Done, Trash and Junk views.
const SYNCED_FOLDERS: &[(&str, &str)] = &[
    ("inbox", "Inbox"),
    ("sentitems", "Sent Items"),
    ("archive", "Archive"),
    ("deleteditems", "Deleted Items"),
    ("junkemail", "Junk Email"),
];

/// Folders a mailbox may not have (some Exchange mailboxes have no Archive): a 404 skips them.
const OPTIONAL_FOLDERS: &[&str] = &["archive", "junkemail"];

async fn sync_account(app: &Core, state: &AppState, account: &Account) -> Result<()> {
    sync_mail_and_calendar(app, state, account).await?;
    // Drafts problems mustn't fail the sync.
    match crate::draft_sync::pull(state, account.id).await {
        Ok(true) => {
            let _ = app.emit(crate::draft_sync::EVENT_DRAFTS_CHANGED, ());
            crate::outbox::kick(app.clone()); // one of them may have something to put up
        }
        Ok(false) => {}
        Err(e) => log::warn!("drafts sync failed for account {}: {e}", account.id),
    }
    if account.shared_via.is_none() {
        crate::people::keep_fresh(state, account.id).await;
    }
    Ok(())
}

async fn sync_mail_and_calendar(app: &Core, state: &AppState, account: &Account) -> Result<()> {
    use crate::telemetry::{attr, traced, Key};
    let began = Utc::now();
    if account.provider == "google" {
        traced("sync.mail", vec![attr(Key::Provider, "google")], crate::gmail::background(crate::gmail::sync_account(app, state, account.id))).await?;
        state.db.with(|c| db::set_mail_checked(c, account.id, began))?;
        // Calendar problems (e.g. no calendar permission yet) mustn't stop mail.
        let cal = traced("sync.calendar", vec![attr(Key::Provider, "google")], crate::gmail::background(crate::gcal::sync_account(app, state, account.id)));
        if let Err(e) = cal.await {
            log::warn!("google calendar sync failed for {}: {e}", account.email);
        }
        return Ok(());
    }
    let shared = account.shared_via.is_some();
    let complete = match sync_mail(app, state, account.id).await {
        Err(e) if shared => {
            let permitted = shared_mailboxes::allowed(state, account.id).await.unwrap_or(true);
            return Err(shared_mailboxes::explain(e, permitted));
        }
        other => other?,
    };
    state.db.with(|c| if complete { db::set_mail_checked(c, account.id, began) } else { db::set_mail_partly_checked(c, account.id, began) })?;
    if shared {
        return Ok(());
    }
    // Calendar problems (e.g. a tenant that blocks calendar access) mustn't stop mail.
    if let Err(e) = traced("sync.calendar", vec![attr(Key::Provider, "microsoft")], crate::calendar::sync_account(app, state, account.id)).await {
        log::warn!("calendar sync failed for {}: {e}", account.email);
    }
    Ok(())
}

/// Syncs a Microsoft account's folders, then drops the mail found gone from all of them.
/// Returns whether it got all of them.
async fn sync_mail(app: &Core, state: &AppState, account_id: i64) -> Result<bool> {
    let mut gone = Vec::new();
    let synced = sync_folders(app, state, account_id, &mut gone).await;
    // Even when a folder failed: what the others found still counts.
    let complete = matches!(synced, Ok(true));
    let unsettled = state.db.with(|c| db::unsettled_removals(c, account_id, complete))?;
    let asked = Instant::now();
    let mut found = match crate::mail_folders::locate(state, account_id, &unsettled).await {
        Ok(found) => found,
        Err(e) => {
            log::warn!("couldn't look up {} removed messages of account {account_id}: {e}", unsettled.len());
            unsettled.into_iter().map(|id| (id, db::Whereabouts::Unknown)).collect()
        }
    };
    let changed = state.db.with(|c| {
        // Changed here since they were asked about: the next sync asks again.
        for id in state.settled.since(account_id, asked) {
            found.entry(id).and_modify(|at| *at = db::Whereabouts::Unknown);
        }
        db::finish_removals(c, account_id, &gone, &found, complete)
    })?;
    if changed {
        folders_changed(app, account_id);
    }
    synced
}

fn folders_changed(app: &Core, account_id: i64) {
    let _ = app.emit(EVENT_MAIL_CHANGED, json!({ "accountId": account_id, "folderId": null }));
}

/// Syncs each folder's messages: the well-known ones, then the custom ones with changes.
/// `gone` gets the rows of folders deleted on the server. Returns whether the custom folders
/// could be listed and synced.
async fn sync_folders(app: &Core, state: &AppState, account_id: i64, gone: &mut Vec<i64>) -> Result<bool> {
    use crate::telemetry::{attr, traced, Key};
    let began = state.db.with(|c| db::resyncs(c))?;
    let mut complete = true;
    // Someone can share just their inbox with you.
    let shared = state.db.with(|c| db::shared_address(c, account_id))?.is_some();
    let out_of_bounds = |e: &AppError, role: &str| shared && role != "inbox" && matches!(e, AppError::Graph { status: 403 | 404, .. });
    for (role, name) in SYNCED_FOLDERS {
        let folder = match ensure_folder(state, account_id, role, name).await {
            Ok(f) => f,
            Err(AppError::Graph { status: 404, .. }) if OPTIONAL_FOLDERS.contains(role) => {
                log::info!("no {role} folder for account {account_id}, not syncing it");
                continue;
            }
            Err(e) if out_of_bounds(&e, role) => {
                log::info!("the {role} folder of shared mailbox {account_id} can't be opened, not syncing it");
                continue;
            }
            Err(e) => return Err(e),
        };
        match traced("sync.folder", vec![attr(Key::Folder, *role)], sync_folder(app, state, account_id, &folder, began)).await {
            Ok(all) => complete &= all,
            Err(e) if out_of_bounds(&e, role) => log::info!("the {role} folder of shared mailbox {account_id} can't be opened any more"),
            Err(e) => return Err(e),
        }
    }

    // Trouble listing them mustn't stop the rest; the next sync tries again.
    let found = match crate::mail_folders::refresh(state, account_id).await {
        Ok(found) => found,
        // Its inbox opened: that's all of it you can see.
        Err(e) if out_of_bounds(&e, "") => state.db.with(|c| db::store_custom_folders(c, account_id, &[]))?,
        Err(e) => {
            log::warn!("couldn't list the folders of account {account_id}: {e}");
            return Ok(false);
        }
    };
    gone.extend(&found.gone);
    if found.changed {
        folders_changed(app, account_id);
    }
    for (folder, total, unread) in &found.due {
        // Never the folder's name or id: those are the user's.
        match traced("sync.folder", vec![attr(Key::Folder, "custom")], sync_folder(app, state, account_id, folder, began)).await {
            Ok(true) => state.db.with(|c| db::set_seen_counts(c, folder.id, *total, *unread))?,
            // Its counts stay as they were, so the next sync asks again.
            Ok(false) => complete = false,
            Err(AppError::Graph { status: 404, .. }) => log::info!("folder {} was deleted meanwhile", folder.id),
            // One folder's trouble mustn't hold up the rest, or the calendar. Being throttled
            // or signed out isn't one folder's.
            Err(AppError::Graph { status, .. }) if !matches!(status, 401 | 429 | 503) => {
                log::warn!("couldn't sync folder {}: {status}", folder.id);
                complete = false;
            }
            Err(e) => return Err(e),
        }
    }
    // The mail window moves on in the folders that weren't synced too.
    let cutoff = mail_cutoff(state)?;
    let pruned = state.db.with(|c| db::custom_folders(c, account_id)?.iter().try_fold(0, |n, f| Ok(n + db::prune_older_than(c, f.id, &cutoff)?)))?;
    if pruned > 0 {
        folders_changed(app, account_id);
    }
    Ok(complete)
}

/// The oldest date kept (the mail window).
fn mail_cutoff(state: &AppState) -> Result<String> {
    let limits = state.cache_limits()?;
    Ok((Utc::now() - Duration::days(limits.cache_days)).format("%Y-%m-%dT%H:%M:%SZ").to_string())
}

/// The folder row for a well-known Graph folder, fetching its id on first use. A local
/// placeholder (`wk:<role>`, made when mail was archived or deleted before the folder was
/// synced) gets its real id in place, so the mail already in it stays put.
async fn ensure_folder(state: &AppState, account_id: i64, role: &str, default_name: &str) -> Result<Folder> {
    let existing = state.db.with(|c| db::folder_by_role(c, account_id, role))?;
    if let Some(f) = &existing
        && !f.remote_id.starts_with(db::PLACEHOLDER_PREFIX) {
        return Ok(f.clone());
    }
    let f = graph_get(
        state,
        account_id,
        &format!("{}/me/mailFolders/{role}?$select=id,displayName", graph::base()),
        &[PREFER_IMMUTABLE],
    )
    .await?;
    let remote_id = f["id"].as_str().ok_or_else(|| AppError::Other(format!("{role} folder has no id")))?;
    let name = f["displayName"].as_str().unwrap_or(default_name);
    state.db.with(|c| match &existing {
        Some(placeholder) => db::resolve_placeholder(c, placeholder.id, remote_id, name),
        None => db::insert_folder(c, account_id, remote_id, role, name),
    })
}

fn select_fields(meeting_field: bool) -> String {
    if meeting_field { format!("{MESSAGE_FIELDS},{MEETING_FIELD}") } else { MESSAGE_FIELDS.to_string() }
}

fn initial_delta_url(folder: &Folder, since: Option<&str>, meeting_field: bool) -> String {
    let base = format!("{}/me/mailFolders/{}/messages/delta", graph::base(), folder.remote_id);
    let mut params = vec![("$select", select_fields(meeting_field))];
    if let Some(since) = since {
        params.push(("$filter", format!("receivedDateTime ge {since}")));
    }
    Url::parse_with_params(&base, &params).expect("valid url").to_string()
}

fn delta_limit() -> usize {
    crate::testenv::get("PEETMAIL_DELTA_LIMIT").and_then(|v| v.parse().ok()).unwrap_or(DELTA_LIMIT)
}

/// Messages a page of an ordinary listing asks for.
const LIST_PAGE: usize = 100;

/// Lists a folder's messages since `cutoff` the ordinary way and stores the ones not in
/// `listed`, for a folder with more than a delta query gives.
///
/// Each page asks for what's older than the last one, by date. Graph's own next page counts
/// from the top (`$skip`), so mail filed or deleted meanwhile would move others past it unseen.
async fn list_rest(app: &Core, state: &AppState, account_id: i64, folder: &Folder, cutoff: &str, meeting_field: bool, listed: &mut HashSet<String>) -> Result<()> {
    let page_before = |before: Option<&str>| {
        let filter = match before {
            Some(b) => format!("receivedDateTime ge {cutoff} and receivedDateTime lt {b}"),
            None => format!("receivedDateTime ge {cutoff}"),
        };
        Url::parse_with_params(
            &format!("{}/me/mailFolders/{}/messages", graph::base(), folder.remote_id),
            &[("$select", select_fields(meeting_field)), ("$filter", filter), ("$orderby", "receivedDateTime desc".into()), ("$top", LIST_PAGE.to_string())],
        )
        .expect("valid url")
        .to_string()
    };
    let mut before: Option<String> = None;
    let mut url = page_before(None);
    // Graph's own next page, in case it won't take the dates.
    let mut fallback: Option<String> = None;
    let mut added = 0;
    loop {
        let asked = Instant::now();
        let page = match graph_get(state, account_id, &url, &[PREFER_IMMUTABLE]).await {
            Err(AppError::Graph { status: 400, message }) if fallback.is_some() => {
                log::warn!("listing by date rejected ({message}), going by position");
                url = fallback.take().unwrap_or_default();
                continue;
            }
            other => other?,
        };
        let mut items = page["value"].as_array().cloned().unwrap_or_default();
        let oldest = items.last().and_then(|i| i["receivedDateTime"].as_str()).and_then(second_after);
        items.retain(|i| i["id"].as_str().is_some_and(|id| listed.insert(id.to_string())));
        if !items.is_empty() {
            added += items.len();
            // Out of date about a message only if it was changed here, so it's here already.
            store_page(state, account_id, folder.id, &items, asked, None)?;
            let _ = app.emit(EVENT_MAIL_CHANGED, MailChanged { account_id, folder_id: folder.id });
        }
        let Some(next) = page["@odata.nextLink"].as_str() else { break };
        (url, fallback) = match oldest {
            Some(o) if before.as_ref().is_none_or(|b| o < *b) => {
                let by_date = page_before(Some(&o));
                before = Some(o);
                (by_date, Some(next.to_string()))
            }
            // A whole page from the same second: only its position gets past it.
            _ => (next.to_string(), None),
        };
    }
    log::info!("folder {}: {added} messages more than a delta query lists", folder.id);
    Ok(())
}

/// The second after a time from Graph. It shows whole seconds but compares with what it cut
/// off, so "before 10:00:00" would leave out a message from 10:00:00.4.
fn second_after(at: &str) -> Option<String> {
    let at = chrono::DateTime::parse_from_rfc3339(at).ok()?.with_timezone(&Utc);
    Some((at + Duration::seconds(1)).format("%Y-%m-%dT%H:%M:%SZ").to_string())
}

/// `began`: `db::resyncs` from before `folder` was read. Returns false if something has to be
/// asked for again next time.
async fn sync_folder(app: &Core, state: &AppState, account_id: i64, folder: &Folder, began: i64) -> Result<bool> {
    let cutoff = mail_cutoff(state)?;

    let full_sync = folder.delta_link.is_none();
    // Ask for the meeting type too; if Graph rejects that (400), drop it, then the date filter.
    let mut meeting_field = true;
    let mut url = folder.delta_link.clone().unwrap_or_else(|| initial_delta_url(folder, Some(&cutoff), meeting_field));
    // Set if Graph rejects the server-side date filter, so we filter locally instead.
    let mut filter_locally = false;
    let mut restarted = false;
    let mut first_page = true;
    let (mut pages, mut changes) = (0usize, 0usize);
    // Every message a fresh listing has, to find the ones here that it doesn't.
    let mut listed = HashSet::new();
    let mut outdated = false;
    let mut settled = false;

    loop {
        let asked = Instant::now();
        let page = match graph_get(state, account_id, &url, &[PREFER_IMMUTABLE, PAGE_SIZE]).await {
            Ok(p) => p,
            Err(AppError::Graph { status: 400, message }) if first_page && full_sync && meeting_field => {
                log::warn!("delta rejected the meeting-type field ({message}), retrying without it");
                meeting_field = false;
                url = initial_delta_url(folder, (!filter_locally).then_some(cutoff.as_str()), false);
                continue;
            }
            Err(AppError::Graph { status: 400, message }) if first_page && full_sync && !filter_locally => {
                log::warn!("delta $filter rejected ({message}), filtering locally");
                filter_locally = true;
                url = initial_delta_url(folder, None, meeting_field);
                continue;
            }
            Err(AppError::Graph { status: 410, .. }) if !restarted => {
                log::warn!("delta link expired for folder {}, resyncing", folder.id);
                restarted = true;
                listed.clear();
                state.db.with(|c| db::set_delta_link(c, folder.id, None))?;
                url = initial_delta_url(folder, Some(&cutoff), meeting_field);
                continue;
            }
            Err(e) => return Err(e),
        };
        first_page = false;

        let items = page["value"].as_array().cloned().unwrap_or_default();
        pages += 1;
        changes += items.len();
        if full_sync || restarted {
            listed.extend(items.iter().filter_map(|i| i["id"].as_str()).map(String::from));
        }
        if !items.is_empty() {
            outdated |= store_page(state, account_id, folder.id, &items, asked, filter_locally.then_some(cutoff.as_str()))?;
            let _ = app.emit(EVENT_MAIL_CHANGED, MailChanged { account_id, folder_id: folder.id });
        }

        if let Some(next) = page["@odata.nextLink"].as_str() {
            url = next.to_string();
            continue;
        }
        // It may have left some out. Without the date filter there's no limit.
        if (full_sync || restarted) && !filter_locally && listed.len() >= delta_limit() {
            list_rest(app, state, account_id, folder, &cutoff, meeting_field, &mut listed).await?;
        }
        // A fresh listing doesn't say what has gone since the last one.
        if (full_sync || restarted) && !note_unlisted(state, account_id, folder, &cutoff, &listed).await? {
            // Without a link, the next sync lists it afresh and asks about the rest again.
            log::warn!("folder {}: couldn't tell where some messages are", folder.id);
            break;
        }
        let delta = page["@odata.deltaLink"].as_str();
        // With an outdated answer in it, the same changes are asked for again next time.
        settled = !outdated || full_sync || restarted;
        if settled {
            state.db.with(|c| db::save_delta_link(c, folder.id, delta, began))?;
        }
        break;
    }

    {
        use crate::telemetry::{annotate, attr, Key};
        annotate(&[attr(Key::Pages, pages), attr(Key::Items, changes), attr(Key::FullResync, full_sync || restarted)]);
    }
    let pruned = state.db.with(|c| db::prune_older_than(c, folder.id, &cutoff))?;
    if pruned > 0 {
        let _ = app.emit(EVENT_MAIL_CHANGED, MailChanged { account_id, folder_id: folder.id });
    }
    Ok(settled)
}

/// Notes the messages here that a fresh listing of their folder left out, unless the server
/// says they're still in it. Returns false if it couldn't tell for some.
async fn note_unlisted(state: &AppState, account_id: i64, folder: &Folder, cutoff: &str, listed: &HashSet<String>) -> Result<bool> {
    let ids = state.db.with(|c| db::unlisted_messages(c, account_id, folder.id, cutoff, listed))?;
    if ids.is_empty() {
        return Ok(true);
    }
    log::info!("folder {}: looking up {} messages a fresh listing left out", folder.id, ids.len());
    let asked = Instant::now();
    let found = crate::mail_folders::locate(state, account_id, &ids).await?;
    let mut sure = true;
    state.db.with(|c| {
        // Changed here since: that answer is out of date.
        let settled = state.settled.since(account_id, asked);
        for (id, at) in &found {
            if settled.contains(id) {
                sure = false;
                continue;
            }
            match at {
                db::Whereabouts::In(at) if at == &folder.remote_id => {}
                db::Whereabouts::Unknown => sure = false,
                _ => db::note_removed(c, folder.id, id)?,
            }
        }
        Ok(())
    })?;
    Ok(sure)
}

/// Stores one page of a folder's changes, asked for at `asked`. Mail older than `cutoff` is
/// left out. Returns whether the page was out of date about a message changed here meanwhile.
fn store_page(state: &AppState, account_id: i64, folder_id: i64, items: &[Value], asked: Instant, cutoff: Option<&str>) -> Result<bool> {
    state.db.with(|c| {
        // Messages with unsent local changes keep their local state until the outbox
        // catches up; the next delta after that reflects the server's truth.
        let busy = outbox::busy_remote_ids(c, account_id)?;
        let settled = state.settled.since(account_id, asked);
        let mut outdated = false;
        let tx = c.transaction()?;
        for item in items {
            let Some(remote_id) = item["id"].as_str() else { continue };
            if busy.contains(remote_id) {
                continue;
            }
            if settled.contains(remote_id) {
                outdated = true;
                continue;
            }
            if item.get("@removed").is_some() {
                db::note_removed(&tx, folder_id, remote_id)?;
                continue;
            }
            db::forget_removed(&tx, account_id, remote_id)?;
            let m = parse_message(item);
            if cutoff.is_some_and(|cutoff| m.received_at.as_deref().is_some_and(|at| at < cutoff)) {
                continue;
            }
            crate::screen::store(&tx, account_id, folder_id, &m)?;
        }
        tx.commit()?;
        Ok(outdated)
    })
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(String::from)
}

fn recipients(v: &Value, key: &str) -> Option<String> {
    let list = v.get(key)?.as_array()?;
    let simplified: Vec<Value> = list
        .iter()
        .map(|r| json!({ "name": r["emailAddress"]["name"], "address": r["emailAddress"]["address"] }))
        .collect();
    Some(Value::Array(simplified).to_string())
}

/// Graph fields missing from the payload map to `None` so partial delta updates
/// don't overwrite cached values.
pub fn parse_message(v: &Value) -> MessageUpsert {
    MessageUpsert {
        remote_id: str_field(v, "id").unwrap_or_default(),
        conversation_id: str_field(v, "conversationId"),
        subject: v.get("subject").map(|s| s.as_str().unwrap_or_default().to_string()),
        from_name: v.pointer("/from/emailAddress/name").and_then(Value::as_str).map(String::from),
        from_address: v.pointer("/from/emailAddress/address").and_then(Value::as_str).map(String::from),
        to_json: recipients(v, "toRecipients"),
        cc_json: recipients(v, "ccRecipients"),
        received_at: str_field(v, "receivedDateTime"),
        preview: str_field(v, "bodyPreview"),
        is_read: v.get("isRead").and_then(Value::as_bool),
        is_flagged: v.pointer("/flag/flagStatus").and_then(Value::as_str).map(|s| s == "flagged"),
        has_attachments: v.get("hasAttachments").and_then(Value::as_bool),
        importance: str_field(v, "importance"),
        inference: str_field(v, "inferenceClassification"),
        // Meeting invites and responses arrive as #microsoft.graph.eventMessage, and carry
        // meetingMessageType (when selected). Either marks a meeting message.
        message_type: match (v.get("@odata.type").and_then(Value::as_str), v.get("meetingMessageType")) {
            (Some(t), _) if t.contains("eventMessage") => Some("eventMessage".into()),
            (_, Some(Value::String(_))) => Some("eventMessage".into()),
            (Some(_), _) => Some("message".into()),
            _ => None,
        },
        meeting_message_type: str_field(v, "meetingMessageType"),
        labels: None,
    }
}

// ---------- server search ----------

/// Searches the whole mailbox (Graph `$search`, KQL from `query::graph_search`) and keeps
/// what it finds for the open search. Returns how many messages it found.
/// `in_dates`: whether a message received then is in the query's dates.
pub async fn search_server(state: &AppState, account_id: i64, kql: &str, limit: usize, generation: u64, in_dates: impl Fn(Option<&str>) -> bool) -> Result<usize> {
    /// Newest first, a busy day after the ones asked for can fill the first page.
    const PAGES: usize = 5;
    let url = Url::parse_with_params(
        &format!("{}/me/messages", graph::base()),
        &[
            ("$search", crate::query::graph_search_param(kql)),
            ("$top", limit.to_string()),
            ("$select", format!("{MESSAGE_FIELDS},parentFolderId,isDraft")),
        ],
    )
    .expect("valid url");
    let (mut next, mut found, mut kept) = (Some(url.to_string()), 0, 0);
    for _ in 0..PAGES {
        let Some(url) = next.filter(|_| found < limit && crate::server_search::still_open(generation)) else { break };
        let mut page = graph_get(state, account_id, &url, &[PREFER_IMMUTABLE]).await?;
        if let Some(items) = page["value"].as_array_mut() {
            items.retain(|m| in_dates(m["receivedDateTime"].as_str()));
            found += items.len();
        }
        kept += keep_search_results(state, account_id, &page, true, generation)?;
        next = page["@odata.nextLink"].as_str().map(String::from);
    }
    Ok(kept)
}

/// Fetches the rest of a conversation opened from server search results (its other messages
/// may be outside the cache window too).
pub async fn fetch_conversation(state: &AppState, account_id: i64, conversation_id: &str, generation: u64) -> Result<usize> {
    let url = Url::parse_with_params(
        &format!("{}/me/messages", graph::base()),
        &[
            ("$filter", format!("conversationId eq '{}'", conversation_id.replace('\'', "''"))),
            ("$top", "100".to_string()),
            ("$select", format!("{MESSAGE_FIELDS},parentFolderId,isDraft")),
        ],
    )
    .expect("valid url");
    let page = graph_get(state, account_id, url.as_str(), &[PREFER_IMMUTABLE]).await?;
    keep_search_results(state, account_id, &page, false, generation)
}

/// Stores search results in the folders they're in: mail in Deleted Items and Junk is left
/// out (like local search) and so are drafts; mail in a folder not known yet counts as archived.
fn keep_search_results(state: &AppState, account_id: i64, page: &Value, hit: bool, generation: u64) -> Result<usize> {
    let items = page["value"].as_array().cloned().unwrap_or_default();
    state.db.with(|c| {
        // The search closed (or another started) while this was on its way.
        if !crate::server_search::still_open(generation) {
            return Ok(0);
        }
        let folders = db::list_folders(c, account_id)?;
        let tx = c.transaction()?;
        let mut kept = 0;
        for v in &items {
            if v["isDraft"].as_bool() == Some(true) {
                continue;
            }
            let parent = v["parentFolderId"].as_str();
            let folder = folders.iter().find(|f| parent == Some(f.remote_id.as_str()));
            let folder_id = match folder {
                Some(f) if matches!(f.role.as_deref(), Some("deleteditems" | db::JUNK_ROLE)) => continue,
                Some(f) => f.id,
                None => db::ensure_local_folder(&tx, account_id, "archive", "Archive")?.id,
            };
            db::keep_search_result(&tx, account_id, folder_id, &parse_message(v), hit)?;
            kept += 1;
        }
        tx.commit()?;
        Ok(kept)
    })
}

/// Returns sanitized HTML for a message, from cache or Graph.
pub async fn message_body(state: &AppState, message_id: i64) -> Result<String> {
    use crate::telemetry::{attr, count, traced, Key};
    if let Some(html) = state.db.with(|c| db::get_body(c, message_id))? {
        count("peetmail.body.reads", 1, &[attr(Key::Cached, true)]);
        return Ok(html);
    }
    count("peetmail.body.reads", 1, &[attr(Key::Cached, false)]);
    traced("body.fetch", vec![], fetch_body(state, message_id)).await
}

async fn fetch_body(state: &AppState, message_id: i64) -> Result<String> {
    let (account_id, remote_id) = state
        .db
        .with(|c| db::message_remote(c, message_id))?
        .ok_or_else(|| AppError::Other("message not found".into()))?;
    if is_google(state, account_id)? {
        let (html, ics, headers) = crate::gmail::fetch_body(state, account_id, &remote_id).await?;
        let invite = ics.as_deref().and_then(crate::gcal::parse_ics);
        state.db.with(|c| {
            crate::gcal::record_invite(c, message_id, invite.as_ref())?;
            crate::unsubscribe::record(c, message_id, &headers)
        })?;
        return cache_body(state, message_id, html);
    }
    let v = graph_get(
        state,
        account_id,
        &format!("{}/me/messages/{remote_id}?$select=body,internetMessageHeaders", graph::base()),
        &[PREFER_IMMUTABLE, r#"outlook.body-content-type="html""#],
    )
    .await?;
    state.db.with(|c| crate::unsubscribe::record(c, message_id, &v["internetMessageHeaders"]))?;
    let content = v.pointer("/body/content").and_then(Value::as_str).unwrap_or_default();
    let started = std::time::Instant::now();
    let mut html = match v.pointer("/body/contentType").and_then(Value::as_str) {
        Some("text") => sanitize::text_to_html(content),
        _ => sanitize::clean_html(content),
    };
    {
        use crate::telemetry::{annotate, attr, record_ms, size_bucket, Key};
        let bucket = attr(Key::SizeBucket, size_bucket(content.len() as u64));
        record_ms("body.sanitize", started.elapsed().as_secs_f64() * 1000.0, std::slice::from_ref(&bucket));
        crate::telemetry::record_bytes("body.fetch", content.len() as u64, &[]);
        annotate(&[bucket, attr(Key::Provider, "microsoft")]);
    }
    if html.contains("src=\"cid:") {
        match inline_cid_images(state, account_id, &remote_id, &html).await {
            Ok(h) => html = h,
            Err(e) => log::warn!("inline images for message {message_id}: {e}"),
        }
    }
    cache_body(state, message_id, html)
}

fn is_google(state: &AppState, account_id: i64) -> Result<bool> {
    Ok(state.db.with(|c| db::account_provider(c, account_id))? == "google")
}

/// Stores a fetched body (and its text, for search) within the cache budget.
fn cache_body(state: &AppState, message_id: i64, html: String) -> Result<String> {
    let text = sanitize::html_to_text(&html);
    let max_bytes = state.cache_limits()?.body_cache_mb * 1024 * 1024;
    state.db.with(|c| {
        db::put_body(c, message_id, &html, &text)?;
        db::evict_bodies(c, max_bytes)?;
        Ok(())
    })?;
    Ok(html)
}

const MAX_INLINE_BYTES: usize = 5 * 1024 * 1024;

/// Replaces `cid:` image references with data URIs from the message's inline attachments.
async fn inline_cid_images(state: &AppState, account_id: i64, remote_id: &str, html: &str) -> Result<String> {
    let list = graph_get(
        state,
        account_id,
        &format!("{}/me/messages/{remote_id}/attachments?$filter=isInline eq true", graph::base()),
        &[PREFER_IMMUTABLE],
    )
    .await?;
    let mut by_cid = std::collections::HashMap::new();
    for a in list["value"].as_array().into_iter().flatten() {
        let (Some(cid), Some(ct), Some(bytes)) = (a["contentId"].as_str(), a["contentType"].as_str(), a["contentBytes"].as_str())
        else {
            continue;
        };
        if ct.starts_with("image/") && bytes.len() <= MAX_INLINE_BYTES * 4 / 3 {
            by_cid.insert(cid.trim_matches(['<', '>']).to_string(), format!("data:{ct};base64,{bytes}"));
        }
    }
    Ok(sanitize::rewrite_img_src(html, |src| src.strip_prefix("cid:").and_then(|cid| by_cid.get(cid).cloned())))
}

/// The cached body with remote images fetched by Rust and inlined as data URIs, so the
/// WebView never contacts the sender's servers and the CSP stays strict. Not cached.
pub async fn message_body_with_images(state: &AppState, message_id: i64) -> Result<String> {
    use base64::Engine;
    let html = message_body(state, message_id).await?;
    let mut fetched = std::collections::HashMap::new();
    for url in sanitize::remote_images(&html).iter().take(60) {
        match fetch_image(&state.http, url).await {
            Ok((ct, bytes)) => {
                let data = base64::engine::general_purpose::STANDARD.encode(bytes);
                fetched.insert(url.clone(), format!("data:{ct};base64,{data}"));
            }
            Err(e) => log::info!("image {url}: {e}"),
        }
    }
    Ok(sanitize::rewrite_img_src(&html, |src| fetched.get(&src.replace("&amp;", "&")).cloned()))
}

pub async fn fetch_image(http: &reqwest::Client, url: &str) -> Result<(String, Vec<u8>)> {
    let res = http.get(url).timeout(std::time::Duration::from_secs(10)).send().await?.error_for_status()?;
    let ct = res
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    // SVG can carry script; only raster formats go into the page.
    if !ct.starts_with("image/") || ct.contains("svg") {
        return Err(AppError::Other(format!("not a raster image ({ct})")));
    }
    let bytes = res.bytes().await?;
    if bytes.len() > MAX_INLINE_BYTES {
        return Err(AppError::Other("image too large".into()));
    }
    Ok((ct, bytes.to_vec()))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: String,
    pub name: String,
    pub content_type: String,
    pub size: i64,
}

fn remote_of(state: &AppState, message_id: i64) -> Result<(i64, String)> {
    state
        .db
        .with(|c| db::message_remote(c, message_id))?
        .ok_or_else(|| AppError::Other("message not found".into()))
}

/// Non-inline attachments of a message.
pub async fn list_attachments(state: &AppState, message_id: i64) -> Result<Vec<Attachment>> {
    Ok(forwarded_files(state, message_id).await?.into_iter().filter(|(_, inline)| !inline).map(|(a, _)| a).collect())
}

/// What goes along when a message is forwarded, and whether each is a picture for its text.
/// Gmail's are only sent if the text shows them, so those aren't among these.
pub async fn forwarded_files(state: &AppState, message_id: i64) -> Result<Vec<(Attachment, bool)>> {
    let (account_id, remote_id) = remote_of(state, message_id)?;
    if is_google(state, account_id)? {
        return Ok(crate::gmail::list_attachments(state, account_id, &remote_id).await?.into_iter().map(|a| (a, false)).collect());
    }
    let all = crate::graph_send::attachments(state, account_id, &format!("{}/me/messages/{remote_id}", graph::base()), "id,name,contentType,size,isInline").await?;
    Ok(all
        .iter()
        .map(|a| {
            let file = Attachment {
                id: a["id"].as_str().unwrap_or_default().into(),
                name: a["name"].as_str().unwrap_or("attachment").into(),
                content_type: a["contentType"].as_str().unwrap_or_default().into(),
                size: a["size"].as_i64().unwrap_or(0),
            };
            (file, a["isInline"].as_bool().unwrap_or(false))
        })
        .collect())
}

async fn attachment_bytes(state: &AppState, message_id: i64, attachment_id: &str) -> Result<Vec<u8>> {
    let (account_id, remote_id) = remote_of(state, message_id)?;
    if is_google(state, account_id)? {
        crate::gmail::attachment(state, account_id, &remote_id, attachment_id).await
    } else {
        graph_bytes(state, account_id, &format!("{}/me/messages/{remote_id}/attachments/{attachment_id}/$value", graph::base())).await
    }
}

/// The largest attachment shown in PeetMail itself: it's all in memory, here and in the page.
const MAX_PREVIEW_BYTES: usize = 50 * 1024 * 1024;

/// An attachment's bytes, for the page to show.
pub async fn attachment_preview(state: &AppState, message_id: i64, attachment_id: &str) -> Result<Vec<u8>> {
    let bytes = attachment_bytes(state, message_id, attachment_id).await?;
    if bytes.len() > MAX_PREVIEW_BYTES {
        return Err(AppError::Other("It's too large to show here.".into()));
    }
    Ok(bytes)
}

/// Where a message is on Outlook's or Gmail's own site.
pub async fn web_link(state: &AppState, message_id: i64) -> Result<String> {
    let (account_id, remote_id) = remote_of(state, message_id)?;
    if is_google(state, account_id)? {
        let (email, thread) = state.db.with(|c| db::account_and_conversation(c, message_id))?;
        return Ok(gmail_link(&email, &thread));
    }
    // Without PREFER_IMMUTABLE, unlike everywhere else: Outlook's site doesn't know messages by
    // that id in every mailbox ("This message might have been moved or deleted").
    let v = graph_get(state, account_id, &format!("{}/me/messages/{remote_id}?$select=webLink", graph::base()), &[]).await?;
    let shared = state.db.with(|c| db::shared_address(c, account_id))?;
    outlook_link(v["webLink"].as_str().unwrap_or_default(), shared.as_deref()).ok_or_else(|| AppError::Other("Outlook didn't say where this message is.".into()))
}

/// The page to open for the `webLink` Graph gave. That one looks for the message in the mailbox of
/// whoever is signed in. Outlook's server turns it into `/mail/deeplink/read/<id>`, the page for one
/// message; it doesn't for a link that names a `shared` mailbox, which then only opens the mailbox.
/// So for one of those this is that page, in that mailbox.
fn outlook_link(web_link: &str, shared: Option<&str>) -> Option<String> {
    // It's opened in the browser: only ever a web page.
    let link = url::Url::parse(web_link).ok().filter(|l| l.scheme() == "https")?;
    let Some(address) = shared else { return Some(web_link.into()) };
    let id = link.query_pairs().find(|(k, _)| k.eq_ignore_ascii_case("ItemID"))?.1.into_owned();
    let encoded = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
    // As Outlook's server writes it in the path (each the other way round than usual in base64url).
    let in_path = encoded(&id.replace('/', "-").replace('+', "_"));
    Some(format!("https://outlook.cloud.microsoft/mail/{}/deeplink/read/{in_path}?ItemID={}&exvsurl=1", shared_mailboxes::segment(address), encoded(&id)))
}

/// Gmail's page for a conversation, in the account that has it (someone can be signed in to several).
fn gmail_link(email: &str, thread: &str) -> String {
    let encoded = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
    format!("https://mail.google.com/mail/?authuser={}#all/{}", encoded(email), encoded(thread))
}

/// Downloads an attachment into `dir` under a free, sanitized file name. Returns the path.
pub async fn download_attachment(
    state: &AppState,
    message_id: i64,
    attachment_id: &str,
    name: &str,
    dir: &std::path::Path,
) -> Result<std::path::PathBuf> {
    let bytes = attachment_bytes(state, message_id, attachment_id).await?;
    std::fs::create_dir_all(dir)?;
    let path = unique_path(dir, &safe_file_name(name));
    std::fs::write(&path, bytes)?;
    Ok(path)
}

/// File types that run code when opened. PeetMail won't open these straight from a
/// message (a double-click is too easy); they can still be saved and opened deliberately.
const RISKY_EXTENSIONS: &[&str] = &[
    "exe", "com", "bat", "cmd", "scr", "pif", "msi", "msp", "msc", "cpl", "dll", "sys", "drv",
    "js", "jse", "vbs", "vbe", "wsf", "wsh", "wsc", "ps1", "psm1", "psd1", "hta", "lnk", "url",
    "scf", "reg", "inf", "jar", "chm", "appx", "appxbundle", "msix", "msixbundle", "application",
    "appref-ms", "gadget", "iso", "img", "vhd", "vhdx", "xll", "library-ms", "settingcontent-ms",
    // Linux: launchers, scripts and installers.
    "desktop", "sh", "bash", "run", "appimage", "deb", "rpm", "flatpak", "flatpakref", "snap",
];

/// The extension, if it's one that runs code.
pub fn risky_extension(name: &str) -> Option<String> {
    // Windows ignores trailing dots and spaces, so "evil.exe." still runs.
    // `safe_file_name` drops every other kind of space too.
    let name = name.trim_end_matches(|c: char| c == '.' || c.is_whitespace() || c.is_control());
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    RISKY_EXTENSIONS.contains(&ext.as_str()).then_some(ext)
}

/// Saves an attachment for opening: `dir/<message id>/<name>`. The same attachment opened
/// again reuses its file (if it's still open in its app and locked, the copy there is the
/// same anyway). Marked as downloaded from the internet, so Office opens it in Protected
/// View and SmartScreen checks it.
pub async fn attachment_for_opening(
    state: &AppState,
    message_id: i64,
    attachment_id: &str,
    name: &str,
    dir: &std::path::Path,
) -> Result<std::path::PathBuf> {
    if let Some(ext) = risky_extension(name) {
        return Err(AppError::Other(format!(
            "PeetMail doesn't open .{ext} files directly, because they can run programs. You can save it to Downloads instead."
        )));
    }
    copy_for_opening(&dir.join(message_id.to_string()), attachment_id, name, attachment_bytes(state, message_id, attachment_id)).await
}

/// The folder `copy_for_opening` puts a file in.
pub fn folder_for_opening(dir: &std::path::Path, key: &str) -> std::path::PathBuf {
    use sha2::Digest;
    dir.join(sha2::Sha256::digest(key.as_bytes()).iter().take(6).map(|b| format!("{b:02x}")).collect::<String>())
}

/// A copy of a file from outside to open: `dir/<key, hashed>/<name>`, marked as from the
/// internet. The caller has said no to names that run; this makes sure of the one it gets.
pub async fn copy_for_opening(dir: &std::path::Path, key: &str, name: &str, fetch: impl Future<Output = Result<Vec<u8>>>) -> Result<std::path::PathBuf> {
    // A folder per attachment (two can share a name), and an existing copy is opened as it
    // is: it may be open in its app, with edits not to be overwritten.
    let dir = folder_for_opening(dir, key);
    let safe = safe_file_name(name);
    if let Some(ext) = risky_extension(&safe) {
        return Err(AppError::Other(format!("PeetMail doesn't open .{ext} files directly, because they can run programs.")));
    }
    let path = dir.join(safe);
    if !path.exists() {
        let bytes = fetch.await?;
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&path, &bytes)?;
    }
    // Without the mark, Office would open it with its macros allowed: don't open it at all.
    if let Err(e) = mark_from_internet(&path) {
        log::warn!("couldn't mark an opened attachment as from the internet: {e}");
        return Err(AppError::Other(format!(
            "PeetMail couldn't mark {name} as downloaded from the internet, so it won't open it directly. You can save it to Downloads instead."
        )));
    }
    Ok(path)
}

/// The Mark of the Web: a Zone.Identifier stream saying the file came from the internet.
/// Linux has no such mark (and a `:` in a name is just a character), so nothing is written.
#[cfg(not(windows))]
fn mark_from_internet(_: &std::path::Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(windows)]
fn mark_from_internet(path: &std::path::Path) -> std::io::Result<()> {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    std::fs::write(&stream, "[ZoneTransfer]\r\nZoneId=3\r\n")
}

fn safe_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').to_string();
    if trimmed.is_empty() { "attachment".into() } else { trimmed }
}

fn unique_path(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let p = dir.join(name);
    if !p.exists() {
        return p;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    (1..).map(|i| dir.join(format!("{stem} ({i}){ext}"))).find(|p| !p.exists()).expect("a free file name")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asking_for_a_sync_takes_little_stack() {
        let core = Core::headless(AppState::new(db::Db::open_in_memory().unwrap()));
        let size = std::mem::size_of_val(&sync_all(&core));
        assert!(size < 2048, "{size} bytes: PeetMail crashed on Windows when this was a whole sync");
    }

    #[test]
    fn gmails_page_is_opened_in_the_right_account() {
        assert_eq!(gmail_link("me+x@gmail.com", "18c2f"), "https://mail.google.com/mail/?authuser=me%2Bx%40gmail.com#all/18c2f");
    }

    #[test]
    fn outlooks_page_for_a_shared_mailboxs_message_names_the_mailbox() {
        let given = "https://outlook.office365.com/owa/?ItemID=AAMk%2Fa%2BbQ%3D%3D&exvsurl=1&viewmodel=ReadMessageItem";
        assert_eq!(outlook_link(given, None).as_deref(), Some(given));
        assert_eq!(
            outlook_link(given, Some("sales+au@x.com")).as_deref(),
            Some("https://outlook.cloud.microsoft/mail/sales%2Bau@x.com/deeplink/read/AAMk-a_bQ%3D%3D?ItemID=AAMk%2Fa%2BbQ%3D%3D&exvsurl=1")
        );
        for bad in ["", "http://outlook.office365.com/owa/?ItemID=a", "file:///etc/passwd"] {
            assert_eq!(outlook_link(bad, None), None, "{bad}");
        }
        assert_eq!(outlook_link("https://outlook.office365.com/owa/", Some("sales@x.com")), None, "no message to name");
    }

    #[test]
    fn file_names_are_made_safe() {
        assert_eq!(safe_file_name(r#"..\..\evil:name?.exe"#), "_.._evil_name_.exe");
        assert_eq!(safe_file_name("   "), "attachment");
    }

    #[test]
    fn programs_are_never_opened_directly() {
        assert_eq!(risky_extension("setup.EXE").as_deref(), Some("exe"));
        assert_eq!(risky_extension("invoice.pdf.js").as_deref(), Some("js"));
        assert_eq!(risky_extension("evil.exe. . ").as_deref(), Some("exe"), "Windows drops trailing dots and spaces");
        for space in ['\u{a0}', '\u{3000}', '\u{2028}', '\t'] {
            let name = format!("Invoice.exe{space}");
            assert_eq!(risky_extension(&name).as_deref(), Some("exe"), "{name:?} is saved as {}", safe_file_name(&name));
        }
        assert_eq!(risky_extension("Shortcut.lnk").as_deref(), Some("lnk"));
        assert_eq!(risky_extension("disk.iso").as_deref(), Some("iso"));
        assert_eq!(risky_extension("Q4 plan.pdf"), None);
        assert_eq!(risky_extension("Budget.xlsx"), None);
        assert_eq!(risky_extension("README"), None);
    }

    #[test]
    fn an_answer_from_before_a_message_came_back_doesnt_take_it_away() {
        let db = db::Db::open_in_memory().unwrap();
        let (a, inbox) = db
            .with(|c| {
                let a = db::upsert_account(c, "microsoft", "boris@x.com", None, b"t")?.id;
                Ok((a, db::insert_folder(c, a, "INBOX", "inbox", "Inbox")?.id))
            })
            .unwrap();
        let state = AppState::new(db);
        let count = || state.db.with(|c| Ok(c.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get::<_, i64>(0))?)).unwrap();
        let message = [json!({ "id": "woken", "conversationId": "c", "receivedDateTime": "2026-10-20T08:00:00Z" })];
        let gone = [json!({ "id": "woken", "@removed": { "reason": "deleted" } })];
        assert!(!store_page(&state, a, inbox, &message, Instant::now(), None).unwrap());

        // Asked while it was snoozed; it came back here and on the server before the answer.
        let asked = Instant::now();
        state.settled.note(a, "woken");
        assert!(store_page(&state, a, inbox, &gone, asked, None).unwrap(), "the answer is out of date");
        state.db.with(|c| db::finish_removals(c, a, &[], &Default::default(), true)).unwrap();
        assert_eq!(count(), 1);

        // Asked since: it really is gone.
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(!store_page(&state, a, inbox, &gone, Instant::now(), None).unwrap());
        state.db.with(|c| db::finish_removals(c, a, &[], &Default::default(), true)).unwrap();
        assert_eq!(count(), 0);
    }

    #[test]
    fn parses_full_and_partial_messages() {
        let full = json!({
            "id": "AAA", "conversationId": "C1", "subject": "Hello",
            "from": { "emailAddress": { "name": "Sam", "address": "sam@example.com" } },
            "toRecipients": [{ "emailAddress": { "name": "Boris", "address": "boris@example.com" } }],
            "receivedDateTime": "2026-10-20T08:00:00Z", "bodyPreview": "Hi there",
            "isRead": false, "flag": { "flagStatus": "flagged" }, "hasAttachments": true
        });
        let m = parse_message(&full);
        assert_eq!(m.from_address.as_deref(), Some("sam@example.com"));
        assert_eq!(m.is_flagged, Some(true));
        assert!(m.to_json.unwrap().contains("boris@example.com"));
        assert_eq!(m.cc_json, None);

        let invite = parse_message(&json!({ "id": "I", "meetingMessageType": "meetingRequest" }));
        assert_eq!(invite.message_type.as_deref(), Some("eventMessage"));
        assert_eq!(invite.meeting_message_type.as_deref(), Some("meetingRequest"));
        let typed = parse_message(&json!({ "id": "T", "@odata.type": "#microsoft.graph.eventMessageResponse" }));
        assert_eq!(typed.message_type.as_deref(), Some("eventMessage"));

        let partial = parse_message(&json!({ "id": "AAA", "isRead": true }));
        assert_eq!(partial.is_read, Some(true));
        assert_eq!(partial.subject, None);
        assert_eq!(partial.received_at, None);
        assert_eq!(partial.message_type, None, "unknown type leaves the stored one alone");
    }

    #[test]
    fn initial_url_encodes_filter() {
        let f = Folder {
            id: 1, account_id: 1, remote_id: "INBOX=".into(), role: Some("inbox".into()),
            name: "Inbox".into(), delta_link: None, last_synced_at: None,
        };
        let u = initial_delta_url(&f, Some("2026-01-01T00:00:00Z"), false);
        assert!(u.starts_with("https://graph.microsoft.com/v1.0/me/mailFolders/INBOX=/messages/delta?"));
        assert!(u.contains("%24filter=receivedDateTime+ge+2026-01-01T00%3A00%3A00Z"));
    }

    #[test]
    fn bodies_arent_fetched_ahead_for_an_account_that_has_to_sign_in_again() {
        let state = AppState::new(db::Db::open_in_memory().unwrap());
        let (over, ids) = state
            .db
            .with(|c| {
                let mut ids = vec![];
                let mut over = 0;
                for who in ["over@x.com", "fine@x.com"] {
                    let a = db::upsert_account(c, "microsoft", who, None, b"t")?.id;
                    let inbox = db::insert_folder(c, a, "INBOX", "inbox", "Inbox")?.id;
                    db::upsert_message(c, a, inbox, &db::MessageUpsert { remote_id: who.into(), received_at: Some("2026-10-01T10:00:00Z".into()), ..Default::default() })?;
                    ids.push(c.query_row("SELECT id FROM messages WHERE remote_id = ?1", [who], |r| r.get(0))?);
                    over = if who == "over@x.com" { a } else { over };
                }
                Ok((over, ids))
            })
            .unwrap();
        assert_eq!(obtainable(&state, ids.clone()), ids);
        state.refuse(over, "r", "invalid_grant: AADSTS50078");
        assert_eq!(obtainable(&state, ids.clone()), ids[1..]);
    }
}
