use serde::Serialize;
use tauri::{AppHandle, State};

use serde::Deserialize;
use tauri::Emitter;
use tauri_plugin_opener::OpenerExt;

use crate::actions::{self, Action, ActionOutcome};
use crate::{draft_files, drafts};
use crate::db::{self, Account, Contact, Cursor, Folder, Mailbox, MessageRow, RecentOpen, Scope, ThreadRow};
use crate::error::{AppError, Result};
use crate::outbox::{self, Draft, DraftKind, Op, OutboxStatus};
use crate::items;
use crate::state::{AppState, CacheLimits, Preferences, KEY_BODY_CACHE_MB, KEY_CACHE_DAYS, KEY_CLIENT_ID};
use crate::{auth, mail, query, server_search};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bootstrap {
    /// The user's own Microsoft app (Settings → Advanced), if set.
    client_id: Option<String>,
    /// The user's own Google OAuth client ID, if set (the secret stays in Rust).
    google_client_id: Option<String>,
    /// Which providers have an app built into this build, so nobody has to set one up.
    builtin: BuiltinApps,
    accounts: Vec<Account>,
    cache_limits: CacheLimits,
    preferences: Preferences,
}

#[derive(Serialize)]
pub struct BuiltinApps {
    microsoft: bool,
    google: bool,
}

#[tauri::command]
pub fn bootstrap(state: State<'_, AppState>) -> Result<Bootstrap> {
    Ok(Bootstrap {
        client_id: state.custom_client("microsoft")?.map(|c| c.0),
        google_client_id: state.custom_client("google")?.map(|c| c.0),
        builtin: BuiltinApps {
            microsoft: crate::state::builtin_client("microsoft").is_some(),
            google: crate::state::builtin_client("google").is_some(),
        },
        accounts: state.db.with(|c| db::list_accounts(c))?,
        cache_limits: state.cache_limits()?,
        preferences: state.preferences()?,
    })
}

#[tauri::command]
pub fn set_preferences(app: AppHandle, state: State<'_, AppState>, preferences: Preferences) -> Result<()> {
    state.set_preferences(&preferences)?;
    // "Check for mail" may have changed. Blocks on Kotlin, so off this (main) thread.
    #[cfg(target_os = "android")]
    std::thread::spawn(move || crate::background::schedule(tauri::Manager::state::<AppState>(&app).inner()));
    #[cfg(not(target_os = "android"))]
    let _ = app;
    Ok(())
}

/// Saves the user's own Entra app (Settings → Advanced). Changing it signs out the accounts
/// that signed in with it (refresh tokens only work with the app that issued them);
/// accounts on the built-in app are unaffected. Cached mail is kept.
#[tauri::command]
pub async fn set_client_id(state: State<'_, AppState>, client_id: String) -> Result<()> {
    let id = client_id.trim().to_lowercase();
    if !is_guid(&id) {
        return Err(AppError::Other(
            "That doesn't look like an Application (client) ID. It should look like 00000000-0000-0000-0000-000000000000.".into(),
        ));
    }
    if state.custom_client("microsoft")?.map(|c| c.0).as_deref() == Some(id.as_str()) {
        return Ok(());
    }
    cancel_pending_sign_in(&state);
    state.db.with(|c| {
        db::set_setting(c, KEY_CLIENT_ID, &id)?;
        db::clear_app_tokens(c, "microsoft", crate::state::APP_CUSTOM)
    })?;
    state.forget_all_tokens().await;
    Ok(())
}

/// Saves the user's own Google OAuth client (a "Desktop app" client in Google Cloud).
/// Changing the ID signs out the Google accounts that used it; their cached mail is kept.
#[tauri::command]
pub async fn set_google_client(state: State<'_, AppState>, client_id: String, client_secret: Option<String>) -> Result<()> {
    let id = client_id.trim().to_string();
    if !id.ends_with(".apps.googleusercontent.com") {
        return Err(AppError::Other("That doesn't look like a Google client ID. It ends in .apps.googleusercontent.com.".into()));
    }
    let secret = client_secret.map(|s| s.trim().to_string()).unwrap_or_default();
    let changed = state.custom_client("google")?.map(|c| c.0).as_deref() != Some(id.as_str());
    cancel_pending_sign_in(&state);
    state.db.with(|c| {
        db::set_setting(c, crate::state::KEY_GOOGLE_CLIENT_ID, &id)?;
        db::set_setting(c, crate::state::KEY_GOOGLE_CLIENT_SECRET, &secret)?;
        if changed {
            db::clear_app_tokens(c, "google", crate::state::APP_CUSTOM)?;
        }
        Ok(())
    })?;
    if changed {
        state.forget_all_tokens().await;
    }
    Ok(())
}

pub(crate) fn is_guid(s: &str) -> bool {
    let groups: Vec<&str> = s.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(g, n)| g.len() == n && g.chars().all(|c| c.is_ascii_hexdigit()))
}

fn cancel_pending_sign_in(state: &AppState) {
    if let Some(tx) = state.sign_in_cancel.lock().expect("cancel mutex").take() {
        let _ = tx.send(());
    }
}

#[tauri::command]
pub fn cancel_sign_in(state: State<'_, AppState>) {
    cancel_pending_sign_in(&state);
}

/// Signs in a new (or returning) account. `oauth_app` picks the app: "builtin", "custom",
/// or (unset) the build's built-in one when it has one.
#[tauri::command]
pub async fn sign_in(app: AppHandle, state: State<'_, AppState>, provider: Option<String>, oauth_app: Option<String>, login_hint: Option<String>) -> Result<Account> {
    let provider = if provider.as_deref() == Some("google") { "google" } else { "microsoft" };
    let oauth_app = match oauth_app.as_deref() {
        Some("custom") => crate::state::APP_CUSTOM,
        Some("builtin") => crate::state::APP_BUILTIN,
        _ => state.default_app(provider),
    };
    let mut cfg = state.oauth_for_app(provider, oauth_app)?;
    // An account another PC uses (settings sync): the sign-in page suggests it.
    if let Some(hint) = login_hint.as_deref().filter(|h| !h.trim().is_empty()) {
        cfg = cfg.with_login_hint(hint);
    }
    if provider == "microsoft" && state.db.with(|c| crate::shared_mailboxes::needed_by_sign_in(c, login_hint.as_deref()))? {
        let scopes = auth::merge_scopes(cfg.scopes(), &crate::shared_mailboxes::SCOPES);
        cfg = cfg.with_scopes(scopes);
    }
    // Starting a new sign-in abandons any earlier one still waiting on the browser.
    cancel_pending_sign_in(&state);
    let (tx, rx) = tokio::sync::oneshot::channel();
    *state.sign_in_cancel.lock().expect("cancel mutex") = Some(tx);
    let auth_attrs = vec![crate::telemetry::attr(crate::telemetry::Key::Provider, provider)];
    let (tokens, id_token) = crate::telemetry::traced("auth.sign_in", auth_attrs, auth::sign_in(&app, &state.http, &cfg, rx)).await?;
    let (email, display_name) = if provider == "google" {
        (crate::gmail::fetch_profile(&state.http, &tokens.access_token).await?, id_token.as_deref().and_then(auth::id_token_name))
    } else {
        mail::fetch_profile(&state.http, &tokens.access_token).await?
    };
    let blob = AppState::store_tokens_blob(&tokens)?;
    let account = state
        .db
        .with(|c| {
            let account = db::upsert_account(c, provider, &email, display_name.as_deref(), &blob)?;
            db::set_account_app(c, account.id, oauth_app)?;
            crate::sync::accounts::remember(c, provider, &email, oauth_app, display_name.as_deref())?;
            Ok(Account { oauth_app: oauth_app.to_string(), ..account })
        })?;
    state.remember_tokens(account.id, tokens).await;
    crate::crash::refresh_known(&state.db);

    let app2 = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = mail::sync_all(&app2).await;
    });
    Ok(account)
}

/// Signs a known account in again in place: new tokens, optionally with extra permissions
/// (`add_scopes`), keeping its mail, settings and calendar. Used for an expired sign-in and
/// for granting a permission a feature needs (rooms). It must be the same account.
#[tauri::command]
pub async fn reconnect_account(app: AppHandle, state: State<'_, AppState>, account_id: i64, add_scopes: Option<Vec<String>>) -> Result<Account> {
    let account_id = state.signer(account_id)?;
    let account = state
        .db
        .with(|c| db::list_accounts(c))?
        .into_iter()
        .find(|a| a.id == account_id)
        .ok_or_else(|| AppError::Other("no such account".into()))?;
    let base = state.oauth_for_account(account_id)?;
    // Keep what the account already granted, also when its sign-in no longer works; without one
    // it's the defaults.
    let had = state.stored_scopes(account_id).await.ok().flatten().unwrap_or_else(|| base.scopes().to_string());
    let mut extra: Vec<&str> = add_scopes.iter().flatten().map(String::as_str).collect();
    if state.db.with(|c| crate::shared_mailboxes::opened_with(c, account_id))? {
        extra.extend(crate::shared_mailboxes::SCOPES);
    }
    let cfg = base.with_scopes(auth::merge_scopes(&had, &extra)).with_login_hint(&account.email);

    cancel_pending_sign_in(&state);
    let (tx, rx) = tokio::sync::oneshot::channel();
    *state.sign_in_cancel.lock().expect("cancel mutex") = Some(tx);
    let (tokens, _) = auth::sign_in(&app, &state.http, &cfg, rx).await?;
    let email = if account.provider == "google" {
        crate::gmail::fetch_profile(&state.http, &tokens.access_token).await?
    } else {
        mail::fetch_profile(&state.http, &tokens.access_token).await?.0
    };
    if !email.eq_ignore_ascii_case(&account.email) {
        return Err(AppError::Auth(format!("You signed in as {email}, not {}. Try again and choose {}.", account.email, account.email)));
    }
    let blob = AppState::store_tokens_blob(&tokens)?;
    state.db.with(|c| db::set_token_blob(c, account_id, &blob))?;
    state.remember_tokens(account_id, tokens).await;
    crate::rooms::forget(account_id);
    crate::chat::teams::live::wake();

    let app2 = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = mail::sync_all(&app2).await;
    });
    Ok(Account { signed_in: true, ..account })
}

/// Adds a shared mailbox (shared_mailboxes.rs), opened with the account `owner_id`, which is asked
/// for the permission in the browser the first time. `own_tab`: its mail gets a tab of its own
/// rather than joining the Inbox one.
#[tauri::command]
pub async fn add_shared_mailbox(app: AppHandle, state: State<'_, AppState>, owner_id: i64, address: String, own_tab: bool) -> Result<Account> {
    use crate::shared_mailboxes as shared;
    let address = shared::parse_address(&address)?;
    let accounts = state.db.with(|c| db::list_accounts(c))?;
    let owner = accounts
        .iter()
        .find(|a| a.id == owner_id && a.provider == "microsoft" && a.shared_via.is_none())
        .cloned()
        .ok_or_else(|| AppError::Other("Shared mailboxes are opened with a Microsoft 365 account.".into()))?;
    if accounts.iter().any(|a| a.email.eq_ignore_ascii_case(&address)) {
        return Err(AppError::Other(format!("{address} is already in PeetMail.")));
    }
    if !shared::allowed(&state, owner_id).await? {
        if !crate::people::in_organisation(&state, owner_id).await? {
            return Err(AppError::Other("Only work and school accounts have shared mailboxes, and this is a personal one.".into()));
        }
        reconnect_account(app.clone(), state.clone(), owner_id, Some(shared::SCOPES.map(String::from).to_vec())).await?;
    }
    let name = shared::look(&state, owner_id, &address).await?;
    let account = state.db.with(|c| shared::remember(c, &owner, &address, name.as_deref()))?;
    if own_tab {
        let mut splits = load_splits(&state)?;
        let query = shared::split_query(&address);
        if !splits.iter().any(|s| s.query == query) {
            // First, so a split such as Other doesn't take its mail.
            let name = account.display_name.clone().unwrap_or_else(|| address.split('@').next().unwrap_or(&address).to_string());
            splits.insert(0, Split { id: None, name, query });
            let clean = clean_splits(splits);
            state.db.with(|c| items::save_ordered(c, SPLIT_PREFIX, &clean))?;
        }
    }
    crate::crash::refresh_known(&state.db);
    let app2 = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = mail::sync_all(&app2).await;
    });
    Ok(account)
}

/// Turns notifications for a shared mailbox's new mail on or off.
#[tauri::command]
pub fn set_shared_mailbox_notify(state: State<'_, AppState>, account_id: i64, on: bool) -> Result<()> {
    state.db.with(|c| {
        let account = db::list_accounts(c)?.into_iter().find(|a| a.id == account_id).ok_or_else(|| AppError::Other("no such account".into()))?;
        crate::shared_mailboxes::set_notify(c, &account, on)
    })
}

/// Whether an account lets PeetMail see its saved contacts and its organisation's directory.
#[tauri::command]
pub async fn people_access(state: State<'_, AppState>, account_id: i64) -> Result<crate::people::Access> {
    // A shared mailbox's messages are written by you, to the people you know.
    crate::people::access(&state, state.signer(account_id)?).await
}

/// Asks the user to let PeetMail see them, in the browser, and fetches the contacts.
#[tauri::command]
pub async fn connect_people(app: AppHandle, state: State<'_, AppState>, account_id: i64) -> Result<crate::people::Access> {
    let account_id = state.signer(account_id)?;
    let scopes = crate::people::scopes_for(&state, account_id).await?;
    reconnect_account(app, state.clone(), account_id, Some(scopes)).await?;
    crate::people::connected(&state, account_id).await
}

/// People in the account's organisation (`suggest_contacts` has everyone known here).
#[tauri::command]
pub async fn search_people(state: State<'_, AppState>, account_id: i64, text: String) -> Result<Vec<Contact>> {
    crate::people::search(&state, state.signer(account_id)?, &text).await
}

/// An account's out-of-office replies on its server, if it lets PeetMail see them.
#[tauri::command]
pub async fn out_of_office(state: State<'_, AppState>, account_id: i64) -> Result<crate::out_of_office::Status> {
    crate::out_of_office::get(&state, account_id).await
}

/// Asks the user to let PeetMail see and change them, in the browser.
#[tauri::command]
pub async fn connect_out_of_office(app: AppHandle, state: State<'_, AppState>, account_id: i64) -> Result<()> {
    let scope = crate::out_of_office::scope_for(&state, account_id)?;
    reconnect_account(app, state, account_id, Some(vec![scope.to_string()])).await?;
    Ok(())
}

#[tauri::command]
pub async fn set_out_of_office(state: State<'_, AppState>, account_id: i64, change: crate::out_of_office::Change) -> Result<crate::out_of_office::Settings> {
    crate::out_of_office::set(&state, account_id, &change).await
}

/// Signs an account out of this PC, removing its cached mail. `everywhere` (settings sync)
/// also takes it off the synced list of accounts, so the other PCs sign it out too; otherwise
/// this PC just stops offering it.
#[tauri::command]
pub async fn sign_out(app: AppHandle, state: State<'_, AppState>, account_id: i64, everywhere: Option<bool>) -> Result<()> {
    let everywhere = everywhere == Some(true);
    crate::shared_mailboxes::put_back_snoozed(&(&app).into(), account_id).await?;
    state.db.with(|c| forget_account(c, account_id, everywhere))?;
    let gone = remove_account(&state, account_id).await;
    crate::chat::live::accounts_changed(&app);
    gone
}

/// What signing an account out does to the settings about it, and about its shared mailboxes.
fn forget_account(c: &mut rusqlite::Connection, account_id: i64, everywhere: bool) -> Result<()> {
    use crate::sync::accounts::{forget_everywhere, forget_here, SHARED};
    let syncs = db::get_setting(c, crate::sync::store::KEY_SECRET)?.is_some();
    let accounts = db::list_accounts(c)?;
    let Some(a) = accounts.iter().find(|a| a.id == account_id) else { return Ok(()) };
    let mut mailboxes: Vec<String> = accounts.iter().filter(|m| m.shared_via.is_some() && (m.id == a.id || m.shared_via == Some(a.id))).map(|m| m.email.to_lowercase()).collect();
    // And the ones only other PCs have.
    if a.shared_via.is_none() && everywhere {
        let listed = items::load::<crate::shared_mailboxes::Stored>(c, crate::shared_mailboxes::PREFIX)?;
        mailboxes.extend(listed.into_iter().filter(|(_, s)| s.via.eq_ignore_ascii_case(&a.email)).map(|(address, _)| address));
    }
    let provider = if a.shared_via.is_some() { SHARED } else { a.provider.as_str() };
    if everywhere {
        forget_everywhere(c, provider, &a.email)?;
        mailboxes.iter().try_for_each(|m| forget_everywhere(c, SHARED, m))?;
    } else {
        // Its shared mailboxes aren't offered without it anyway, and are again with it.
        forget_here(c, provider, &a.email)?;
    }
    // Their tabs would stay empty. Splits sync, so not while another PC may still use them.
    if everywhere || !syncs {
        let queries: Vec<String> = mailboxes.iter().map(|m| crate::shared_mailboxes::split_query(m)).collect();
        let splits = items::load_ordered::<StoredSplit>(c, SPLIT_PREFIX)?;
        let left: Vec<_> = splits.iter().filter(|(_, s)| !queries.contains(&s.query)).cloned().collect();
        if left.len() < splits.len() {
            items::save_ordered(c, SPLIT_PREFIX, &left)?;
        }
    }
    Ok(())
}

/// Removes an account and everything kept for it on this PC.
pub async fn remove_account(state: &AppState, account_id: i64) -> Result<()> {
    // While it can still sign in.
    crate::chat::teams::live::leave(state, account_id).await;
    state.forget_tokens(account_id).await;
    let email = state.db.with(|c| db::list_accounts(c))?.into_iter().find(|a| a.id == account_id && a.provider == "microsoft").map(|a| a.email);
    if let Some(email) = email {
        crate::chat::teams::forget(state, &email);
    }
    state.db.with(|c| db::delete_account(c, account_id))?;
    crate::crash::refresh_known(&state.db);
    crate::chat::teams::live::wake();
    Ok(())
}

#[tauri::command]
pub fn list_folders(state: State<'_, AppState>, account_id: i64) -> Result<Vec<Folder>> {
    state.db.with(|c| db::list_folders(c, account_id))
}

/// What a list shows: see `list_threads`, which takes the same.
struct View {
    folder_id: Option<i64>,
    mailbox: Option<db::Mailbox>,
    query: Option<String>,
    split: Option<usize>,
    hidden: Option<Vec<i64>>,
    with_server: Option<bool>,
}

impl View {
    fn resolve(self, state: &AppState) -> Result<(Scope, query::Filter)> {
        let query = self.query.as_deref().unwrap_or("");
        let filter = match self.split {
            Some(tab) => query::split_filter(&split_queries(state)?, tab),
            None => query::compile(query),
        };
        // A search with server results: those join the local matches.
        let searching = self.split.is_none() && !query.trim().is_empty();
        let filter = if searching && self.with_server == Some(true) { query::with_server_hits(filter, query) } else { filter };
        // Accounts toggled off in the footer.
        let filter = query::exclude_accounts(filter, self.hidden.as_deref().unwrap_or_default());
        let scope = match (self.folder_id, self.split, self.mailbox) {
            (Some(f), _, _) => Scope::Folder(f),
            (None, Some(_), _) => Mailbox::Inbox.scope(),
            (None, None, Some(m)) => m.scope(),
            (None, None, None) => Scope::AllMail,
        };
        Ok((scope, filter))
    }
}

/// Threads in one folder, a mailbox (Done, Sent... across accounts) or, with neither, all
/// mail (search). `split` selects a tab of the split inbox (0 = Inbox, see `list_splits`)
/// and takes precedence over `mailbox` and `query`, which uses the query language in query.rs.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn list_threads(
    state: State<'_, AppState>,
    folder_id: Option<i64>,
    mailbox: Option<db::Mailbox>,
    query: Option<String>,
    split: Option<usize>,
    cursor: Option<Cursor>,
    limit: Option<i64>,
    hidden: Option<Vec<i64>>,
    with_server: Option<bool>,
) -> Result<Vec<ThreadRow>> {
    let limit = limit.unwrap_or(200).clamp(1, 1000);
    let started = std::time::Instant::now();
    let searching = split.is_none() && query.as_deref().is_some_and(|q| !q.trim().is_empty());
    let shape = query.as_deref().map(query::shape).unwrap_or_default();
    let view = View { folder_id, mailbox, query, split, hidden, with_server };
    let (scope, filter) = view.resolve(&state)?;
    let rows = state.db.with(|c| db::list_threads(c, scope, &filter, cursor.as_ref(), limit))?;
    // Searches only (not every list load), and only their shape: never the words.
    if searching && cursor.is_none() {
        use crate::telemetry::{attr, record_ms, span_done, Key};
        let attrs = [attr(Key::Terms, shape.0), attr(Key::Operators, shape.1), attr(Key::Results, rows.len())];
        span_done("search.query", started.elapsed(), &attrs);
        record_ms("search.query", started.elapsed().as_secs_f64() * 1000.0, &attrs[..2]);
    }
    Ok(rows)
}

/// Searches the server for the query (mail outside the cache window). Results join the
/// search's list (`list_threads` with `with_server`) until `clear_server_search`.
#[tauri::command]
pub async fn search_server(app: AppHandle, state: State<'_, AppState>, query: String, hidden: Option<Vec<i64>>) -> Result<server_search::Outcome> {
    server_search::search(&app, &state, &query, hidden.as_deref().unwrap_or_default()).await
}

/// Fetches the rest of a conversation opened from server results. True when anything came.
#[tauri::command]
pub async fn fetch_search_conversation(state: State<'_, AppState>, account_id: i64, conversation_id: String) -> Result<bool> {
    server_search::fetch_conversation(&state, account_id, &conversation_id).await
}

/// Closes the server search: mail it fetched leaves the cache again.
#[tauri::command]
pub fn clear_server_search(app: AppHandle, state: State<'_, AppState>) -> Result<()> {
    if server_search::clear(&state)? > 0 {
        let _ = app.emit(mail::EVENT_MAIL_CHANGED, serde_json::json!({ "accountId": null, "folderId": null }));
    }
    Ok(())
}

#[tauri::command]
pub fn get_thread(state: State<'_, AppState>, account_id: i64, conversation_id: String, from: Option<Mailbox>) -> Result<Vec<MessageRow>> {
    state.db.with(|c| db::get_thread(c, account_id, &conversation_id, from))
}

#[tauri::command]
pub async fn get_message_body(state: State<'_, AppState>, message_id: i64) -> Result<String> {
    mail::message_body(&state, message_id).await
}

/// Ctrl+R: retry anything queued (e.g. after being offline), then pull changes.
#[tauri::command]
pub async fn sync_now(app: AppHandle) -> Result<()> {
    outbox::kick(&app);
    mail::sync_all(&app).await
}

#[tauri::command]
pub async fn set_cache_limits(app: AppHandle, state: State<'_, AppState>, limits: CacheLimits) -> Result<()> {
    let days = limits.cache_days.clamp(7, 3650);
    let mb = limits.body_cache_mb.clamp(50, 20_000);
    let previous = state.cache_limits()?;
    state.db.with(|c| {
        db::set_setting(c, KEY_CACHE_DAYS, &days.to_string())?;
        db::set_setting(c, KEY_BODY_CACHE_MB, &mb.to_string())?;
        db::evict_bodies(c, mb * 1024 * 1024)?;
        // A wider window needs a fresh delta (the date filter is baked into the delta link).
        if days > previous.cache_days {
            db::clear_delta_links(c)?;
        }
        Ok(())
    })?;
    tauri::async_runtime::spawn(async move {
        let _ = mail::sync_all(&app).await;
    });
    Ok(())
}

// ---------- triage ----------

fn mail_changed(app: &AppHandle, account_id: i64) {
    let _ = app.emit(mail::EVENT_MAIL_CHANGED, serde_json::json!({ "accountId": account_id, "folderId": null }));
}

/// Adds a step to the undo stack (keeping the last 50).
fn push_undo(state: &AppState, group: actions::UndoGroup) {
    let mut undo = state.undo.lock().expect("undo mutex");
    undo.push(group);
    let excess = undo.len().saturating_sub(50);
    undo.drain(..excess);
}

/// Tells the UI and the outbox that local mail changed in these accounts.
fn after_triage(app: &AppHandle, state: &AppState, accounts: impl IntoIterator<Item = i64>) {
    outbox::emit_status(app, state);
    outbox::kick(app);
    let mut seen = std::collections::HashSet::new();
    for a in accounts {
        if seen.insert(a) {
            mail_changed(app, a);
        }
    }
}

/// A conversation named by the UI.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRef {
    account_id: i64,
    conversation_id: String,
}

fn thread_refs(targets: Vec<ThreadRef>) -> Vec<(i64, String)> {
    targets.into_iter().map(|t| (t.account_id, t.conversation_id)).collect()
}

/// Applies a triage action to a conversation. Local state changes immediately; the
/// server catches up through the outbox. `folder_id`: the custom folder it was taken in.
#[tauri::command]
pub fn thread_action(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: i64,
    conversation_id: String,
    action: Action,
    undoable: Option<bool>,
    folder_id: Option<i64>,
) -> Result<ActionOutcome> {
    let entry = state.db.with(|c| actions::apply_from(c, account_id, &conversation_id, action, folder_id))?;
    let changed = entry.before.len() + entry.followup.is_some() as usize;
    let label = (changed > 0).then(|| entry.label.clone());
    if changed > 0 && undoable.unwrap_or(true) {
        push_undo(&state, actions::UndoGroup { label: entry.label.clone(), entries: vec![entry], rules: vec![] });
    }
    if changed > 0 {
        after_triage(&app, &state, [account_id]);
    }
    Ok(ActionOutcome { label, changed })
}

/// Applies a triage action to several conversations at once (a selection), as one undo
/// step. `changed` counts the conversations that changed.
#[tauri::command]
pub fn threads_action(app: AppHandle, state: State<'_, AppState>, targets: Vec<ThreadRef>, action: Action, folder_id: Option<i64>) -> Result<ActionOutcome> {
    let targets = thread_refs(targets);
    let entries = state.db.with(|c| actions::apply_many(c, &targets, action, folder_id))?;
    let changed = entries.len();
    // Named after what was done to mail, if some of them only lost a reminder.
    let Some(first) = entries.iter().find(|e| !e.before.is_empty()).or(entries.first()) else { return Ok(ActionOutcome { label: None, changed: 0 }) };
    let label = actions::batch_label(&first.label, changed);
    let accounts: Vec<i64> = entries.iter().map(|e| e.account_id).collect();
    push_undo(&state, actions::UndoGroup { label: label.clone(), entries, rules: vec![] });
    after_triage(&app, &state, accounts);
    Ok(ActionOutcome { label: Some(label), changed })
}

/// Marks everything in a view (see `list_threads`) as read, as one undo step. Only what the
/// view shows: not the rest of a conversation, in another folder or tab.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn mark_view_read(
    app: AppHandle,
    state: State<'_, AppState>,
    folder_id: Option<i64>,
    mailbox: Option<db::Mailbox>,
    query: Option<String>,
    split: Option<usize>,
    hidden: Option<Vec<i64>>,
    with_server: Option<bool>,
) -> Result<ActionOutcome> {
    let (scope, filter) = View { folder_id, mailbox, query, split, hidden, with_server }.resolve(&state)?;
    let entries = state.db.with(|c| {
        let unread = db::unread_messages(c, scope, &filter)?;
        actions::mark_read(c, unread)
    })?;
    let changed = entries.len();
    if changed == 0 {
        return Ok(ActionOutcome { label: None, changed });
    }
    let label = if changed == 1 { "Marked as read".to_string() } else { format!("Marked {changed} conversations as read") };
    let accounts: Vec<i64> = entries.iter().map(|e| e.account_id).collect();
    push_undo(&state, actions::UndoGroup { label: label.clone(), entries, rules: vec![] });
    after_triage(&app, &state, accounts);
    Ok(ActionOutcome { label: Some(label), changed })
}

// ---------- blocked senders, muted conversations, senders whose pictures load ----------

#[tauri::command]
pub fn mail_rules(state: State<'_, AppState>) -> Result<crate::screen::Rules> {
    state.db.with(|c| crate::screen::rules(c))
}

/// Mutes conversations (and archives them) or unmutes them, as one undo step.
#[tauri::command]
pub fn mute_threads(app: AppHandle, state: State<'_, AppState>, targets: Vec<ThreadRef>, on: bool, folder_id: Option<i64>) -> Result<ActionOutcome> {
    let targets = thread_refs(targets);
    let (entries, rules) = state.db.with(|c| crate::screen::mute(c, &targets, on, folder_id))?;
    let changed = rules.len();
    if changed == 0 && entries.is_empty() {
        return Ok(ActionOutcome { label: None, changed });
    }
    let label = actions::batch_label(if on { "Muted" } else { "Unmuted" }, changed);
    push_undo(&state, actions::UndoGroup { label: label.clone(), entries, rules });
    after_triage(&app, &state, targets.iter().map(|t| t.0));
    Ok(ActionOutcome { label: Some(label), changed })
}

/// Blocks a message's sender. Returns their address. Undoable.
#[tauri::command]
pub fn block_sender(app: AppHandle, state: State<'_, AppState>, account_id: i64, message_id: i64) -> Result<String> {
    let (address, entry, rule) = state.db.with(|c| crate::screen::block(c, account_id, message_id))?;
    let entries = if entry.is_empty() { vec![] } else { vec![entry] };
    push_undo(&state, actions::UndoGroup { label: format!("Blocked {address}"), entries, rules: vec![rule] });
    after_triage(&app, &state, [account_id]);
    Ok(address)
}

#[tauri::command]
pub fn unblock_sender(state: State<'_, AppState>, account_id: Option<i64>, address: String) -> Result<()> {
    state.db.with(|c| crate::screen::unblock(c, account_id, &address))
}

#[tauri::command]
pub fn always_load_images(state: State<'_, AppState>, address: String, on: bool) -> Result<()> {
    state.db.with(|c| crate::screen::always_load_images(c, &address, on))
}

/// Folders mail can be moved to or opened, of every signed-in account.
#[tauri::command]
pub fn list_mail_folders(state: State<'_, AppState>) -> Result<Vec<db::MailFolder>> {
    state.db.with(|c| db::mail_folders(c))
}

/// Moves conversations to one of their account's folders, as one undo step. `from`: Trash or
/// Junk, when that's where they were picked.
#[tauri::command]
pub fn move_threads(app: AppHandle, state: State<'_, AppState>, targets: Vec<ThreadRef>, folder_id: i64, from: Option<Mailbox>) -> Result<ActionOutcome> {
    let targets = thread_refs(targets);
    let (name, entries) = state.db.with(|c| actions::move_many(c, &targets, folder_id, from))?;
    let changed = entries.len();
    let Some(first) = entries.first() else { return Ok(ActionOutcome { label: None, changed: 0 }) };
    let label = if changed == 1 { first.label.clone() } else { format!("Moved {changed} conversations to {name}") };
    let accounts: Vec<i64> = entries.iter().map(|e| e.account_id).collect();
    push_undo(&state, actions::UndoGroup { label: label.clone(), entries, rules: vec![] });
    after_triage(&app, &state, accounts);
    Ok(ActionOutcome { label: Some(label), changed })
}

fn parse_snooze_time(until: &str) -> Result<chrono::DateTime<chrono::Utc>> {
    let until = chrono::DateTime::parse_from_rfc3339(until).map_err(|_| AppError::Other(format!("\"{until}\" isn't a time")))?.with_timezone(&chrono::Utc);
    if until <= chrono::Utc::now() {
        return Err(AppError::Other("that time has already passed".into()));
    }
    Ok(until)
}

/// Snoozes a conversation until `until` (RFC 3339). Undoable like any triage action.
#[tauri::command]
pub fn snooze_thread(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: i64,
    conversation_id: String,
    until: String,
    folder_id: Option<i64>,
    in_snoozed: Option<bool>,
) -> Result<ActionOutcome> {
    snooze_threads(app, state, vec![ThreadRef { account_id, conversation_id }], until, folder_id, in_snoozed)
}

/// Snoozes several conversations until `until`, as one undo step. `in_snoozed`: they were
/// picked in the Snoozed view.
#[tauri::command]
pub fn snooze_threads(app: AppHandle, state: State<'_, AppState>, targets: Vec<ThreadRef>, until: String, folder_id: Option<i64>, in_snoozed: Option<bool>) -> Result<ActionOutcome> {
    let until = parse_snooze_time(&until)?;
    let targets = thread_refs(targets);
    let entries = state.db.with(|c| {
        if in_snoozed.unwrap_or(false) { actions::snooze_again(c, &targets, until) } else { actions::snooze_many(c, &targets, until, folder_id) }
    })?;
    let changed = entries.len();
    let label = (changed > 0).then(|| actions::batch_label("Snoozed", changed));
    if let Some(label) = &label {
        push_undo(&state, actions::UndoGroup { label: label.clone(), entries, rules: vec![] });
    }
    after_triage(&app, &state, targets.iter().map(|t| t.0));
    Ok(ActionOutcome { label, changed })
}

/// Sets a "no reply" reminder on conversations for `until` (RFC 3339), or removes it (None),
/// as one undo step.
#[tauri::command]
pub fn remind_threads(app: AppHandle, state: State<'_, AppState>, targets: Vec<ThreadRef>, until: Option<String>) -> Result<ActionOutcome> {
    let until = until.as_deref().map(parse_snooze_time).transpose()?;
    let targets = thread_refs(targets);
    let entries = state.db.with(|c| crate::followups::set_many(c, &targets, until))?;
    let changed = entries.len();
    let Some(first) = entries.first() else { return Ok(ActionOutcome { label: None, changed: 0 }) };
    let label = first.label.clone();
    push_undo(&state, actions::UndoGroup { label: label.clone(), entries, rules: vec![] });
    after_triage(&app, &state, targets.iter().map(|t| t.0));
    Ok(ActionOutcome { label: Some(label), changed })
}

/// Brings a snoozed conversation, or one waiting for a reply, back to the inbox now.
#[tauri::command]
pub fn unsnooze_thread(app: AppHandle, state: State<'_, AppState>, account_id: i64, conversation_id: String) -> Result<()> {
    state.db.with(|c| {
        if actions::wake(c, Some((account_id, &conversation_id)))?.is_empty() {
            crate::followups::fire(c, account_id, &conversation_id)?;
        }
        Ok(())
    })?;
    outbox::emit_status(&app, &state);
    outbox::kick(&app);
    mail_changed(&app, account_id);
    Ok(())
}

// ---------- mailing lists ----------

/// How to leave the mailing list a message came from (None: it isn't from one).
#[tauri::command]
pub async fn unsubscribe_way(state: State<'_, AppState>, account_id: i64, message_id: i64) -> Result<Option<crate::unsubscribe::Way>> {
    crate::unsubscribe::find(&state, account_id, message_id).await
}

/// Leaves it with a one-click request. False: the list turned it down.
#[tauri::command]
pub async fn unsubscribe_one_click(state: State<'_, AppState>, account_id: i64, message_id: i64) -> Result<bool> {
    crate::unsubscribe::one_click(&state, account_id, message_id).await
}

// ---------- desktop: start with Windows, quit ----------

#[tauri::command]
pub fn desktop_installation(app: AppHandle) -> Option<&'static str> {
    #[cfg(target_os = "linux")]
    return crate::integration::status(&app);
    #[cfg(not(target_os = "linux"))]
    { let _ = app; None }
}

#[tauri::command]
pub async fn change_desktop_installation(app: AppHandle, remove: bool) -> Result<()> {
    #[cfg(target_os = "linux")]
    return crate::update::change_installation(&app, remove);
    #[cfg(not(target_os = "linux"))]
    { let _ = (app, remove); Err(AppError::Other("Only available for Linux AppImages.".into())) }
}

/// Tests and the drive CLI keep "start with Windows" in settings instead of the real
/// registry Run key (PEETMAIL_FAKE_AUTOSTART=1, debug builds only).
fn fake_autostart() -> bool {
    crate::testenv::flag("PEETMAIL_FAKE_AUTOSTART")
}

#[tauri::command]
pub fn get_autostart(app: AppHandle, state: State<'_, AppState>) -> Result<bool> {
    if fake_autostart() {
        return Ok(state.db.with(|c| db::get_setting(c, "fake_autostart"))?.as_deref() == Some("1"));
    }
    #[cfg(desktop)]
    {
        use tauri_plugin_autostart::ManagerExt;
        app.autolaunch().is_enabled().map_err(|e| AppError::Other(e.to_string()))
    }
    // Phones start nothing at sign-in; background sync is a scheduled job instead.
    #[cfg(mobile)]
    {
        let _ = app;
        Ok(false)
    }
}

/// Starts PeetMail (hidden, in the tray) when you sign in to Windows.
#[tauri::command]
pub fn set_autostart(app: AppHandle, state: State<'_, AppState>, enabled: bool) -> Result<()> {
    if fake_autostart() {
        return state.db.with(|c| db::set_setting(c, "fake_autostart", if enabled { "1" } else { "0" }));
    }
    #[cfg(desktop)]
    {
        use tauri_plugin_autostart::ManagerExt;
        let l = app.autolaunch();
        if enabled { l.enable() } else { l.disable() }.map_err(|e| AppError::Other(e.to_string()))
    }
    #[cfg(mobile)]
    {
        let _ = (app, enabled);
        Err(AppError::Other("Starting at sign-in isn't available on this device.".into()))
    }
}

/// Test hook (debug builds only): panics on a background thread, so tests can check that
/// panics reach the log file.
#[tauri::command]
pub fn debug_panic() -> Result<()> {
    if !cfg!(debug_assertions) {
        return Err(AppError::Other("not available".into()));
    }
    std::thread::Builder::new()
        .name("debug-panic".into())
        .spawn(|| panic!("debug_panic: deliberate test panic"))
        .map_err(|e| AppError::Other(e.to_string()))?;
    Ok(())
}

/// Test hook (debug builds only): PeetMail launched again with these arguments. Test runs
/// aren't single-instance, so a real second launch would start another copy.
#[tauri::command]
pub fn debug_launch(app: AppHandle, args: Vec<String>) -> Result<()> {
    if !cfg!(debug_assertions) {
        return Err(AppError::Other("not available".into()));
    }
    #[cfg(desktop)]
    crate::handoff::launched_again(&app, &args);
    #[cfg(mobile)]
    let _ = (app, args);
    Ok(())
}

/// Test hook (debug builds only): something done to a notification, as the notification
/// plugin reports it (tests log notifications instead of showing them).
#[tauri::command]
pub fn debug_notification_action(app: AppHandle, action: tauri_plugin_notification::ActionPerformed) -> Result<()> {
    if !cfg!(debug_assertions) {
        return Err(AppError::Other("not available".into()));
    }
    #[cfg(desktop)]
    crate::handoff::notification_action(&app, &action);
    #[cfg(mobile)]
    let _ = (app, action);
    Ok(())
}

/// Opens a link (http, https, mailto) in the default browser or mail app. Every link the
/// UI opens comes through here, so tests (PEETMAIL_OPEN_LOG, debug builds only) record it
/// in a file instead of popping windows open on the test machine.
#[tauri::command]
pub fn open_external(app: AppHandle, url: String) -> Result<()> {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:")) {
        return Err(AppError::Other(format!("won't open {url}")));
    }
    if let Some(path) = crate::testenv::get("PEETMAIL_OPEN_LOG") {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
        writeln!(f, "{url}")?;
        return Ok(());
    }
    app.opener().open_url(&url, None::<&str>).map_err(|e| AppError::Other(format!("couldn't open the link: {e}")))
}

/// Really quits (closing the window only hides it to the tray).
#[tauri::command]
pub fn quit_app(app: AppHandle) {
    app.exit(0);
}

/// Android's back button on the root screen: PeetMail goes to the background, as other apps
/// do, rather than closing (it keeps its state and comes back where it was).
#[tauri::command]
pub fn move_to_background(app: AppHandle) -> Result<()> {
    #[cfg(target_os = "android")]
    {
        use tauri::Manager;
        let window = app.get_webview_window("main").ok_or_else(|| AppError::Other("no window".into()))?;
        window
            .with_webview(|webview| {
                webview.jni_handle().exec(|env, activity, _webview| {
                    if let Err(e) = env.call_method(activity, "moveTaskToBack", "(Z)Z", &[jni::objects::JValue::Bool(1)]) {
                        log::warn!("moving to the background: {e}");
                    }
                });
            })
            .map_err(|e| AppError::Other(e.to_string()))?;
    }
    #[cfg(not(target_os = "android"))]
    let _ = app;
    Ok(())
}

/// What was handed to PeetMail from outside, ready for the page: a share (Android; its files
/// already added as draft attachments), an email link, and a clicked notification's conversation
/// or event.
#[derive(Serialize, Default)]
pub struct Pending {
    shared: Option<Shared>,
    /// `mailto:` URLs, oldest first (desktop).
    mailto: Vec<String>,
    open: Option<db::ThreadRow>,
    event: Option<crate::calendar::Event>,
}

/// The conversation or event a notification was about, unless it has gone since.
fn opened(state: &AppState, target: Option<crate::notify::Target>) -> Result<(Option<db::ThreadRow>, Option<crate::calendar::Event>)> {
    use crate::notify::Target;
    state.db.with(|c| {
        Ok(match target {
            Some(Target::Conversation(account_id, id)) => (db::conversation_row(c, account_id, &id)?, None),
            Some(Target::Event(account_id, id)) => (None, crate::calendar::event_by_remote(c, account_id, &id)?),
            // handoff.rs opens the chat window itself.
            Some(Target::Chat(_)) | None => (None, None),
        })
    })
}

#[derive(Serialize, Default)]
pub struct Shared {
    subject: Option<String>,
    text: Option<String>,
    files: Vec<draft_files::DraftFile>,
    /// Files that couldn't be attached, with why.
    failed: Vec<String>,
}

/// Collects what arrived since the last call. The page calls it at startup and on each
/// `peetmail-pending` (PeetPlugin.kt) or `handoff` (handoff.rs) event. A sign-in redirect goes to the sign-in waiting
/// for it instead.
#[tauri::command]
pub async fn take_pending(state: State<'_, AppState>) -> Result<Pending> {
    #[cfg(target_os = "android")]
    {
        let got = crate::android::take_pending().await?;
        if let Some(url) = got.redirect
            && !auth::deliver_app_redirect(url)
        {
            log::info!("a sign-in redirect arrived with no sign-in waiting for it");
        }
        let shared = got.shared.map(|s| {
            let dir = s.files_dir().map(std::path::Path::to_path_buf);
            let mut out = Shared { subject: s.subject, text: s.text, failed: s.failed, ..Default::default() };
            for f in s.files {
                let added = std::fs::read(&f.path)
                    .map_err(AppError::from)
                    .and_then(|bytes| state.db.with(|c| draft_files::add(c, &f.name, draft_files::mime_for(&f.name), &bytes)));
                let _ = std::fs::remove_file(&f.path);
                match added {
                    Ok(file) => out.files.push(file),
                    Err(e) => out.failed.push(format!("{}: {e}", f.name)),
                }
            }
            if let Some(dir) = dir {
                let _ = std::fs::remove_dir(dir);
            }
            out
        });
        let (open, event) = opened(&state, got.open.and_then(|o| o.target()))?;
        Ok(Pending { shared, mailto: vec![], open, event })
    }
    #[cfg(not(target_os = "android"))]
    {
        let got = crate::handoff::take();
        let (open, event) = opened(&state, got.open)?;
        Ok(Pending { shared: None, mailto: got.mailto, open, event })
    }
}

/// How the page writes times, for reminders to match: "2:00 pm" (true) or "14:00".
#[tauri::command]
pub fn set_clock(state: State<'_, AppState>, hour12: bool) -> Result<()> {
    state.db.with(|c| db::set_setting(c, crate::reminders::KEY_HOUR12, if hour12 { "1" } else { "0" }))
}

/// Whether PeetMail may show notifications: "granted", "denied" or "prompt". `ask` shows
/// Android's permission prompt when it hasn't been answered. Desktop never needs asking.
#[tauri::command]
pub async fn notification_permission(app: AppHandle, ask: bool) -> Result<String> {
    #[cfg(mobile)]
    {
        use tauri_plugin_notification::NotificationExt;
        let state = tauri::async_runtime::spawn_blocking(move || {
            let n = app.notification();
            let now = n.permission_state()?;
            if ask && !matches!(now, tauri::plugin::PermissionState::Granted | tauri::plugin::PermissionState::Denied) {
                return n.request_permission();
            }
            Ok(now)
        })
        .await
        .map_err(|e| AppError::Other(e.to_string()))?
        .map_err(|e: tauri_plugin_notification::Error| AppError::Other(e.to_string()))?;
        Ok(match state {
            tauri::plugin::PermissionState::Granted => "granted",
            tauri::plugin::PermissionState::Denied => "denied",
            _ => "prompt",
        }
        .into())
    }
    #[cfg(desktop)]
    {
        let _ = (app, ask);
        Ok("granted".into())
    }
}

/// Android's notification settings for PeetMail, to allow them after saying no.
#[tauri::command]
pub async fn open_notification_settings() -> Result<()> {
    #[cfg(target_os = "android")]
    return crate::android::open_notification_settings().await;
    #[cfg(not(target_os = "android"))]
    Ok(())
}

/// PeetMail's page in Android's settings, to let it run in the background unrestricted.
#[tauri::command]
pub async fn open_battery_settings() -> Result<()> {
    #[cfg(target_os = "android")]
    return crate::android::open_battery_settings().await;
    #[cfg(not(target_os = "android"))]
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Privacy {
    /// False for builds without a Sentry DSN (local builds): nothing is ever sent.
    configured: bool,
    crash_reports: bool,
    /// False for builds without a telemetry endpoint.
    usage_configured: bool,
    /// The saved choice (on unless turned off); takes effect at the next start when turned on.
    usage_data: bool,
    install_id: String,
    notice_seen: bool,
}

const KEY_PRIVACY_NOTICE: &str = "privacy_notice_seen";

/// Settings → Privacy, and whether the first-run notice has been dismissed.
#[tauri::command]
pub fn privacy(state: State<'_, AppState>) -> Result<Privacy> {
    state.db.with(|c| {
        Ok(Privacy {
            configured: crate::crash::configured(),
            crash_reports: crate::crash::enabled(),
            usage_configured: crate::telemetry::configured(),
            usage_data: db::get_setting(c, crate::telemetry::KEY_USAGE_DATA)?.as_deref() != Some("off"),
            install_id: crate::crash::install_id(c)?,
            notice_seen: db::get_setting(c, KEY_PRIVACY_NOTICE)?.is_some(),
        })
    })
}

#[tauri::command]
pub fn set_crash_reports(state: State<'_, AppState>, enabled: bool) -> Result<()> {
    crate::crash::set_enabled(&state.db, enabled)
}

/// Usage and performance data: off at once; back on from the next start.
#[tauri::command]
pub fn set_usage_data(state: State<'_, AppState>, enabled: bool) -> Result<()> {
    state.db.with(|c| db::set_setting(c, crate::telemetry::KEY_USAGE_DATA, if enabled { "on" } else { "off" }))?;
    crate::telemetry::set_opted_in(enabled);
    Ok(())
}

/// Timings from the webview (keyboard actions to next paint, long tasks, first paint).
#[tauri::command]
pub fn ui_events(events: Vec<crate::telemetry::UiEvent>) {
    crate::telemetry::record_ui(&events);
}

/// Test hook (debug builds only): export buffered telemetry now.
#[tauri::command]
pub fn debug_flush_telemetry() -> Result<()> {
    if !cfg!(debug_assertions) {
        return Err(AppError::Other("not available".into()));
    }
    crate::telemetry::flush();
    Ok(())
}

/// Problems the startup health checks found (also sent as `health-changed`).
#[tauri::command]
pub fn health_issues() -> Vec<crate::health::Issue> {
    crate::health::current()
}

/// What Help → Report a problem can do in this build.
#[tauri::command]
pub fn feedback_options() -> crate::support::FeedbackOptions {
    crate::support::feedback_options()
}

/// Saves the diagnostics zip to Downloads and shows it (Android: opens the share sheet with
/// it). Returns where it went.
#[tauri::command]
pub async fn export_diagnostics(app: AppHandle) -> Result<String> {
    let path = tauri::async_runtime::spawn_blocking(move || crate::support::export_diagnostics(&app))
        .await
        .map_err(|e| AppError::Other(e.to_string()))??;
    #[cfg(target_os = "android")]
    {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        crate::android::share_file(&path, &name, "Send PeetMail's diagnostics").await?;
    }
    Ok(path.to_string_lossy().into_owned())
}

/// Sends feedback to the developers, with the diagnostics zip if asked.
#[tauri::command]
pub async fn send_feedback(app: AppHandle, message: String, email: Option<String>, include_diagnostics: bool) -> Result<()> {
    tauri::async_runtime::spawn_blocking(move || crate::support::send_feedback(&app, &message, email.as_deref(), include_diagnostics))
        .await
        .map_err(|e| AppError::Other(e.to_string()))?
}

const KEY_CHANGELOG_SEEN: &str = "changelog_seen";

/// Changelog lines already shown ("What's new"), by id; None before the first run records them.
#[tauri::command]
pub fn changelog_seen(state: State<'_, AppState>) -> Result<Option<Vec<String>>> {
    let raw = state.db.with(|c| db::get_setting(c, KEY_CHANGELOG_SEEN))?;
    Ok(raw.map(|r| serde_json::from_str(&r).unwrap_or_default()))
}

#[tauri::command]
pub fn set_changelog_seen(state: State<'_, AppState>, ids: Vec<String>) -> Result<()> {
    let ids: Vec<String> = ids.into_iter().filter(|i| i.len() <= 16 && i.chars().all(|c| c.is_ascii_hexdigit())).collect();
    state.db.with(|c| db::set_setting(c, KEY_CHANGELOG_SEEN, &serde_json::to_string(&ids)?))
}

#[tauri::command]
pub fn dismiss_privacy_notice(state: State<'_, AppState>) -> Result<()> {
    state.db.with(|c| db::set_setting(c, KEY_PRIVACY_NOTICE, "1"))
}

/// An error the webview didn't handle. It goes to Sentry from here (scrubbed), so the
/// webview's CSP never has to allow a network endpoint.
#[tauri::command]
pub fn report_error(name: String, message: String, stack: Option<String>, mechanism: String) {
    crate::crash::capture_js_error(&name, &message, stack.as_deref(), &mechanism);
}

/// Test hook (debug builds only): a native crash (an access violation, not a panic), so
/// tests can check that a minidump reaches the crash reporter.
#[tauri::command]
pub fn debug_crash() -> Result<()> {
    if !cfg!(debug_assertions) {
        return Err(AppError::Other("not available".into()));
    }
    log::error!("debug_crash: deliberate native crash");
    // SAFETY: deliberately unsound; the process is meant to die here.
    unsafe { std::ptr::null_mut::<u32>().write_volatile(1) };
    Ok(())
}

/// Where automatic updates stand (see update.rs).
#[tauri::command]
pub fn update_status(app: AppHandle) -> crate::update::UpdateStatus {
    crate::update::status(&app)
}

/// Checks for an update now (and downloads it if there is one).
#[tauri::command]
pub async fn check_for_updates(app: AppHandle) -> Result<crate::update::UpdateStatus> {
    Ok(crate::update::check(&app).await)
}

#[tauri::command]
pub fn cancel_update(app: AppHandle) -> crate::update::UpdateStatus {
    crate::update::cancel(&app)
}

#[tauri::command]
pub fn update_preferences(app: AppHandle, automatic: bool, metered: bool) -> Result<crate::update::UpdateStatus> {
    crate::update::preferences(&app, automatic, metered)
}

/// Closes PeetMail and installs the downloaded update.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<()> {
    crate::update::install(&app)
}

#[tauri::command]
pub fn set_update_channel(app: AppHandle, channel: String) -> Result<crate::update::UpdateStatus> {
    crate::update::set_channel(&app, &channel)
}

/// Snoozed conversations, soonest back first.
#[tauri::command]
pub fn list_snoozed(state: State<'_, AppState>) -> Result<Vec<actions::SnoozedThread>> {
    state.db.with(|c| actions::list_snoozed(c))
}

/// Undoes the most recent action. Returns its label ("Archived") or None if nothing to undo.
#[tauri::command]
pub fn undo(app: AppHandle, state: State<'_, AppState>) -> Result<Option<String>> {
    let Some(group) = state.undo.lock().expect("undo mutex").pop() else { return Ok(None) };
    state.db.with(|c| actions::undo_group(c, &group))?;
    after_triage(&app, &state, group.entries.iter().map(|e| e.account_id));
    Ok(Some(group.label))
}

#[tauri::command]
pub fn outbox_status(state: State<'_, AppState>) -> Result<OutboxStatus> {
    state.db.with(|c| outbox::status(c))
}

// ---------- compose ----------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendInput {
    account_id: i64,
    kind: DraftKind,
    /// Message being replied to or forwarded.
    reference_message_id: Option<i64>,
    #[serde(default)]
    to: Vec<String>,
    #[serde(default)]
    cc: Vec<String>,
    #[serde(default)]
    bcc: Vec<String>,
    #[serde(default)]
    subject: String,
    /// The text as plain text.
    body: String,
    /// The text as the composer's rich text (HTML).
    #[serde(default)]
    html: String,
    /// Send later, at this time (RFC 3339). None: after the undo delay.
    #[serde(default)]
    send_at: Option<String>,
    /// Ids of files added with `add_draft_file`.
    #[serde(default)]
    attachments: Vec<i64>,
    /// Forwards: names of the original's attachments to leave out.
    #[serde(default)]
    dropped_attachments: Vec<String>,
    /// The saved draft this is, which sending removes.
    #[serde(default)]
    draft_id: Option<i64>,
    /// The files it had when the composer last saved or opened it.
    #[serde(default)]
    had: Option<Vec<i64>>,
    /// The conversation it answers, for the draft it's kept as until it has gone.
    #[serde(default)]
    conversation_id: Option<String>,
    /// Remind me then (RFC 3339) if nobody has replied.
    #[serde(default)]
    remind_at: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendOutcome {
    /// Outbox id, for undo / cancel.
    id: i64,
    /// When it goes out (UTC).
    send_at: String,
    scheduled: bool,
}

/// Queues a message for sending and returns immediately. It waits out the undo delay,
/// or until `send_at` when scheduled.
#[tauri::command]
pub fn send_message(app: AppHandle, state: State<'_, AppState>, input: SendInput) -> Result<SendOutcome> {
    let reference = match input.reference_message_id {
        Some(id) => Some(state.db.with(|c| db::answered_message(c, input.account_id, id, input.conversation_id.as_deref()))?.ok_or_else(|| AppError::Other("original message not found".into()))?),
        None => None,
    };
    if input.kind != DraftKind::New && reference.is_none() {
        return Err(AppError::Other("replies and forwards need the original message".into()));
    }
    let clean = |v: Vec<String>| v.into_iter().map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect::<Vec<_>>();
    let when = match &input.send_at {
        Some(s) => {
            let t = chrono::DateTime::parse_from_rfc3339(s).map_err(|_| AppError::Other(format!("\"{s}\" isn't a time")))?.with_timezone(&chrono::Utc);
            if t <= chrono::Utc::now() {
                return Err(AppError::Other("that time has already passed".into()));
            }
            Some(t)
        }
        None => None,
    };
    let remind_at = input.remind_at.as_deref().map(parse_snooze_time).transpose()?;
    if let (Some(remind), Some(goes)) = (remind_at, when)
        && remind <= goes {
        return Err(AppError::Other("the reminder is set for before the message goes".into()));
    }
    let mut attachments = state.db.with(|c| draft_files::describe(c, &input.attachments))?;
    // Pictures taken out of the text again don't go (and don't count).
    attachments.retain(|f| f.content_id.as_ref().is_none_or(|cid| crate::pictures::reference(&input.html, cid).is_some()));
    let total: i64 = attachments.iter().map(|f| f.size).sum();
    if total > draft_files::MAX_TOTAL {
        return Err(AppError::Other(format!(
            "the attachments add up to {}; the most a message can carry is {}",
            draft_files::megabytes(total),
            draft_files::megabytes(draft_files::MAX_TOTAL)
        )));
    }
    let draft = Draft {
        kind: input.kind,
        to: clean(input.to),
        cc: clean(input.cc),
        bcc: clean(input.bcc),
        subject: input.subject,
        body: input.body,
        html: input.html,
        send_at: when.map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
        reference_message_id: input.reference_message_id,
        attachments,
        dropped_attachments: if input.kind == DraftKind::Forward { input.dropped_attachments } else { vec![] },
        draft_id: input.draft_id,
        remind_at: remind_at.map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
    };
    if matches!(draft.kind, DraftKind::New | DraftKind::Forward) && draft.to.is_empty() && draft.cc.is_empty() && draft.bcc.is_empty() {
        return Err(AppError::Other("add at least one recipient".into()));
    }
    if let Some(bad) = draft.to.iter().chain(&draft.cc).chain(&draft.bcc).find(|a| !a.contains('@')) {
        return Err(AppError::Other(format!("\"{bad}\" isn't an email address")));
    }
    let delay = state.preferences()?.undo_send_secs;
    let at = when.unwrap_or_else(|| chrono::Utc::now() + chrono::Duration::seconds(delay));
    let mut draft = draft;
    let id = state.db.with(|conn| {
        // Kept as a draft until it has gone, out of the Drafts list meanwhile: back there if
        // the send is taken back or fails for good, removed (with its server copy) once it
        // has gone. One not saved as a draft yet is saved now. All or nothing: never a hidden
        // draft without its send.
        let tx = conn.transaction()?;
        let c = &tx;
        if let (Some(id), Some(had)) = (draft.draft_id, &input.had) {
            let (came, went) = drafts::files_since(c, id, input.account_id, had, &draft.attachments)?;
            if let Some((f, what)) = came.first().map(|f| (f, "attached to")).or(went.first().map(|f| (f, "taken out of"))) {
                return Err(AppError::Other(format!("{} was {what} this draft somewhere else just now. Check it, then send again.", f.name)));
            }
        }
        draft.draft_id = Some(keep_as_draft(c, input.account_id, input.conversation_id.clone(), &draft)?);
        let id = outbox::enqueue_at(c, input.account_id, reference.as_deref(), &Op::Send(draft.clone()), at)?;
        tx.commit()?;
        Ok(id)
    })?;
    outbox::emit_status(&app, &state);
    outbox::kick(&app);
    let _ = app.emit(EVENT_SCHEDULED, ());
    Ok(SendOutcome { id, send_at: at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true), scheduled: when.is_some() })
}

/// Saves a message about to be sent as a hidden draft, exactly as it goes: what was last
/// typed may not have been saved yet. Returns the draft's id.
fn keep_as_draft(c: &rusqlite::Connection, account_id: i64, conversation_id: Option<String>, d: &Draft) -> Result<i64> {
    let before = d.draft_id.map(|id| drafts::get(c, id)).transpose()?.flatten();
    let doc = drafts::DraftDoc {
        kind: d.kind,
        reference_message_id: d.reference_message_id,
        conversation_id: conversation_id.or(before.as_ref().and_then(|b| b.doc.conversation_id.clone())),
        to: d.to.join(", "),
        cc: d.cc.join(", "),
        bcc: d.bcc.join(", "),
        subject: d.subject.clone(),
        body: d.body.clone(),
        html: d.html.clone(),
        attachments: d.attachments.clone(),
        dropped_attachments: d.dropped_attachments.clone(),
        remind_at: d.remind_at.clone(),
        imported: before.is_some_and(|b| b.doc.imported),
    };
    let saved = drafts::save(c, d.draft_id, account_id, &doc)?;
    if let Some((old_account, remote_id)) = saved.moved_from {
        outbox::enqueue(c, old_account, Some(&remote_id), &Op::DeleteDraft, std::time::Duration::ZERO)?;
    }
    drafts::set_hidden(c, saved.id, true)?;
    Ok(saved.id)
}

/// Takes a file the composer picked, dropped or pasted. The bytes are the raw request body
/// (no JSON or base64 round trip); the name and type come in `x-file-name` (percent-encoded)
/// and `x-file-type` headers. `x-file-inline`: it's a picture in the text, and gets a content id.
#[tauri::command]
pub fn add_draft_file(state: State<'_, AppState>, request: tauri::ipc::Request<'_>) -> Result<draft_files::DraftFile> {
    let data = body_bytes(request.body()).ok_or_else(|| AppError::Other("expected the file's bytes".into()))?;
    let data = data.as_ref();
    let header = |n: &str| request.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let name = url::form_urlencoded::parse(format!("n={}", header("x-file-name")).as_bytes())
        .next()
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default();
    let mime = header("x-file-type");
    if header("x-file-inline").is_empty() {
        return state.db.with(|c| draft_files::add(c, &name, &mime, data));
    }
    if !crate::pictures::is_picture(&mime) {
        return Err(AppError::Other("that kind of picture can't go in the text".into()));
    }
    let (cid, name) = crate::pictures::new_id(&mime);
    state.db.with(|c| draft_files::add_with(c, &name, &mime, data, Some(&cid)))
}

/// A picture in a draft's text, as the `data:` URI the composer shows it with.
#[tauri::command]
pub fn draft_picture(state: State<'_, AppState>, id: i64) -> Result<String> {
    use base64::Engine;
    let gone = || AppError::Other("the picture is no longer there".into());
    let f = state.db.with(|c| draft_files::describe(c, &[id]))?.pop().ok_or_else(gone)?;
    // From someone else's draft it could be anything; as an image it can only fail to show.
    let mime = if crate::pictures::is_picture(&f.mime) { f.mime.as_str() } else { "image/png" };
    let data = state.db.with(|c| draft_files::data(c, id))?.ok_or_else(gone)?;
    Ok(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(data)))
}

/// A request's bytes. Android's WebView can't hand a raw body over, so Tauri's fallback sends
/// them as a JSON array of numbers instead.
fn body_bytes(body: &tauri::ipc::InvokeBody) -> Option<std::borrow::Cow<'_, [u8]>> {
    match body {
        tauri::ipc::InvokeBody::Raw(data) => Some(std::borrow::Cow::Borrowed(data)),
        tauri::ipc::InvokeBody::Json(serde_json::Value::Array(items)) => {
            items.iter().map(|v| v.as_u64().and_then(|n| u8::try_from(n).ok())).collect::<Option<Vec<u8>>>().map(std::borrow::Cow::Owned)
        }
        _ => None,
    }
}

/// Saves the composer's message as a draft (as it's typed, and when it's closed). Returns
/// the draft's id, which later saves pass back.
#[tauri::command]
pub fn save_draft(app: AppHandle, state: State<'_, AppState>, id: Option<i64>, account_id: i64, mut draft: drafts::DraftDoc, had: Option<Vec<i64>>) -> Result<i64> {
    let id = state.db.with(|conn| {
        let tx = conn.transaction()?;
        let c = &tx;
        if let (Some(id), Some(had)) = (id, had) {
            let (came, went) = drafts::files_since(c, id, account_id, &had, &draft.attachments)?;
            draft.attachments.retain(|f| !went.contains(f));
            draft.attachments.extend(came);
        }
        let saved = drafts::save(c, id, account_id, &draft)?;
        // Up to the server a moment later (one push for a burst of typing).
        outbox::enqueue_push_draft(c, account_id, saved.id)?;
        // Moved to another account (From changed): its copy in the old one goes.
        if let Some((old_account, remote_id)) = saved.moved_from {
            outbox::enqueue(c, old_account, Some(&remote_id), &Op::DeleteDraft, std::time::Duration::ZERO)?;
        }
        tx.commit()?;
        Ok(saved.id)
    })?;
    outbox::kick(&app);
    Ok(id)
}

/// Saved drafts, most recently edited first.
#[tauri::command]
pub fn list_drafts(state: State<'_, AppState>) -> Result<Vec<drafts::SavedDraft>> {
    state.db.with(|c| drafts::list(c))
}

/// Discards a draft and its attached files. `keep_files`: the composer still has them (Ctrl+Z
/// can bring a picture back). `had`: it's only that nothing is left in the composer, which had
/// these files. With one attached elsewhere since, the draft stays, with that. Returns whether it went.
#[tauri::command]
pub fn delete_draft(app: AppHandle, state: State<'_, AppState>, id: i64, keep_files: Option<bool>, had: Option<Vec<i64>>) -> Result<bool> {
    let gone = state.db.with(|conn| {
        let tx = conn.transaction()?;
        let c = &tx;
        let kept = had.map(|had| drafts::keep_for_files(c, id, &had)).transpose()?.flatten();
        if let Some(account_id) = kept {
            outbox::enqueue_push_draft(c, account_id, id)?;
        } else if let Some((account_id, remote_id)) = drafts::delete(c, id, keep_files.unwrap_or(false))? {
            outbox::enqueue(c, account_id, Some(&remote_id), &Op::DeleteDraft, std::time::Duration::ZERO)?;
        }
        tx.commit()?;
        Ok(kept.is_none())
    })?;
    outbox::kick(&app);
    Ok(gone)
}

/// Forgets files the composer no longer wants (removed, or the message discarded).
#[tauri::command]
pub fn remove_draft_files(state: State<'_, AppState>, ids: Vec<i64>) -> Result<()> {
    state.db.with(|c| draft_files::remove(c, &ids))
}

/// Fired when the set of queued sends changes (scheduled list).
pub const EVENT_SCHEDULED: &str = "scheduled-changed";

/// Takes a send back before it goes (undo send, or cancelling a scheduled one).
/// Returns the draft so the composer can reopen, or None if it has already gone.
#[tauri::command]
pub fn cancel_send(app: AppHandle, state: State<'_, AppState>, id: i64) -> Result<Option<outbox::QueuedSend>> {
    let taken = state.db.with(|conn| {
        let tx = conn.transaction()?;
        let taken = outbox::take_send(&tx, id)?;
        // Its draft is back (the composer reopens on it).
        if let Some(d) = taken.as_ref().and_then(|q| q.draft.draft_id) {
            outbox::restore_draft(&tx, d)?;
        }
        tx.commit()?;
        Ok(taken)
    })?;
    outbox::emit_status(&app, &state);
    outbox::kick(&app); // what it had made on the server goes
    let _ = app.emit(EVENT_SCHEDULED, ());
    Ok(taken)
}

/// Messages scheduled to send later, soonest first.
#[tauri::command]
pub fn scheduled_sends(state: State<'_, AppState>) -> Result<Vec<outbox::QueuedSend>> {
    state.db.with(|c| outbox::queued_sends(c, true))
}

#[tauri::command]
pub fn suggest_contacts(state: State<'_, AppState>, prefix: String) -> Result<Vec<Contact>> {
    state.db.with(|c| db::suggest_contacts(c, prefix.trim(), 8))
}

// ---------- splits ----------

/// Stored one per setting, `split:<id>` (see items.rs).
const SPLIT_PREFIX: &str = "split:";

#[derive(Debug, Clone, PartialEq, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Split {
    /// Stays the same through renames and reorders. None for a split not saved yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub query: String,
}

/// A split as stored (the id is in the key).
#[derive(Debug, Clone, PartialEq, serde::Serialize, Deserialize)]
struct StoredSplit {
    name: String,
    query: String,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitInfo {
    /// None for the built-in Inbox tab.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub query: String,
    /// The built-in Inbox tab: everything no split claims. Always first, not editable.
    pub builtin: bool,
    pub count: i64,
    pub unread: i64,
}

/// The user's splits (excluding the built-in Inbox tab), in tab order. A new install starts
/// with Other (migration 0014).
fn load_splits(state: &AppState) -> Result<Vec<Split>> {
    let stored = state.db.with(|c| items::load_ordered::<StoredSplit>(c, SPLIT_PREFIX))?;
    Ok(stored.into_iter().map(|(id, s)| Split { id: Some(id), name: s.name, query: s.query }).collect())
}

/// Trims and drops blank splits, and gives new ones (or ones with an unusable id) a fresh id.
fn clean_splits(splits: Vec<Split>) -> Vec<(String, StoredSplit)> {
    let mut out: Vec<(String, StoredSplit)> = Vec::new();
    for s in splits {
        let stored = StoredSplit { name: s.name.trim().into(), query: s.query.trim().into() };
        if stored.name.is_empty() || stored.query.is_empty() {
            continue;
        }
        let id = s
            .id
            .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
            .filter(|id| !out.iter().any(|(o, _)| o == id))
            .unwrap_or_else(crate::calendar::uuid_like);
        out.push((id, stored));
    }
    out
}

fn split_queries(state: &AppState) -> Result<Vec<String>> {
    Ok(load_splits(state)?.into_iter().map(|s| s.query).collect())
}

/// Tabs of the split inbox for the given inbox folder: the built-in Inbox first, then the
/// user's splits, each with conversation counts. Every message lands in exactly one tab.
#[tauri::command]
pub fn list_splits(state: State<'_, AppState>, folder_id: Option<i64>, hidden: Option<Vec<i64>>) -> Result<Vec<SplitInfo>> {
    let hidden = hidden.unwrap_or_default();
    let splits = load_splits(&state)?;
    let queries: Vec<String> = splits.iter().map(|s| s.query.clone()).collect();
    let tabs = std::iter::once((None, "Inbox".to_string(), String::new(), true))
        .chain(splits.into_iter().map(|s| (s.id, s.name, s.query, false)));
    state.db.with(|c| {
        tabs.enumerate()
            .map(|(i, (id, name, query, builtin))| {
                let scope = folder_id.map(Scope::Folder).unwrap_or(Mailbox::Inbox.scope());
                let filter = query::exclude_accounts(query::split_filter(&queries, i), &hidden);
                let (count, unread) = db::count_threads(c, scope, &filter)?;
                Ok(SplitInfo { id, name, query, builtin, count, unread })
            })
            .collect()
    })
}

#[tauri::command]
pub fn set_splits(state: State<'_, AppState>, splits: Vec<Split>) -> Result<()> {
    let clean = clean_splits(splits);
    state.db.with(|c| items::save_ordered(c, SPLIT_PREFIX, &clean))
}

// ---------- snippets ----------

/// Stored one per setting, `snippet:<name, ASCII-lowercased>`: names are unique that way, so
/// the same snippet made on two devices is one entry.
const SNIPPET_PREFIX: &str = "snippet:";

/// Reusable text for the composer (`;name`). The body may use {first_name}, {name},
/// {my_first_name} and {my_name}; the frontend fills them in.
#[derive(Debug, Clone, PartialEq, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snippet {
    pub name: String,
    pub body: String,
}

/// Trims, drops blank rows and rejects duplicate names (case-insensitive), so `;name`
/// always means one snippet.
fn clean_snippets(snippets: Vec<Snippet>) -> Result<Vec<Snippet>> {
    let mut out: Vec<Snippet> = Vec::new();
    for s in snippets {
        let name = s.name.trim().to_string();
        let body = s.body.trim_end().to_string();
        if name.is_empty() && body.trim().is_empty() {
            continue;
        }
        if name.is_empty() {
            return Err(AppError::Other("every snippet needs a name".into()));
        }
        if name.contains(char::is_whitespace) {
            return Err(AppError::Other(format!("snippet names can't contain spaces (\"{name}\")")));
        }
        if out.iter().any(|o| o.name.eq_ignore_ascii_case(&name)) {
            return Err(AppError::Other(format!("there's already a snippet called \"{name}\"")));
        }
        out.push(Snippet { name, body });
    }
    Ok(out)
}

#[tauri::command]
pub fn list_snippets(state: State<'_, AppState>) -> Result<Vec<Snippet>> {
    let stored = state.db.with(|c| items::load_ordered::<Snippet>(c, SNIPPET_PREFIX))?;
    Ok(stored.into_iter().map(|(_, s)| s).collect())
}

#[tauri::command]
pub fn set_snippets(state: State<'_, AppState>, snippets: Vec<Snippet>) -> Result<Vec<Snippet>> {
    let clean = clean_snippets(snippets)?;
    let entries: Vec<(String, Snippet)> = clean.iter().map(|s| (s.name.to_ascii_lowercase(), s.clone())).collect();
    state.db.with(|c| items::save_ordered(c, SNIPPET_PREFIX, &entries))?;
    Ok(clean)
}

// ---------- signatures ----------

/// Stored one per setting, `signature:<lowercase address>`.
const SIGNATURE_PREFIX: &str = "signature:";

/// An account's signature. Keyed by address rather than account id, so it survives signing
/// out and adding the account again (ids can be reused), and so send-as addresses can have
/// their own later.
#[derive(Debug, Clone, PartialEq, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Signature {
    pub address: String,
    /// Sanitized HTML.
    pub html: String,
    /// Also added to replies and forwards (always added to new messages).
    #[serde(default)]
    pub replies: bool,
    /// The organisation adds a signature on its mail server (CodeTwo, Exclaimer...), so
    /// PeetMail adds none, or recipients would get two. `html` is kept for turning it off.
    #[serde(default)]
    pub managed: bool,
}

/// A signature as stored (the address is in the key).
#[derive(Debug, Clone, PartialEq, serde::Serialize, Deserialize)]
struct StoredSignature {
    html: String,
    #[serde(default)]
    replies: bool,
    #[serde(default)]
    managed: bool,
}

/// The most a signature's HTML may be, logo included. The sync server takes 256 KB for a
/// setting once it's encrypted and in base64, and one that's over holds up all the others.
const MAX_SIGNATURE: usize = 160_000;

/// Lowercases addresses, sanitizes the HTML and drops empty signatures (unless the
/// organisation adds one); the last entry for an address wins.
fn clean_signatures(signatures: Vec<Signature>) -> Vec<Signature> {
    let mut out: Vec<Signature> = Vec::new();
    for s in signatures {
        let address = s.address.trim().to_lowercase();
        out.retain(|o| o.address != address);
        let html = crate::sanitize::clean_signature(&s.html);
        if !address.is_empty() && (html.is_some() || s.managed) {
            out.push(Signature { address, html: html.unwrap_or_default(), replies: s.replies, managed: s.managed });
        }
    }
    out
}

#[tauri::command]
pub fn list_signatures(state: State<'_, AppState>) -> Result<Vec<Signature>> {
    let stored = state.db.with(|c| items::load::<StoredSignature>(c, SIGNATURE_PREFIX))?;
    Ok(stored.into_iter().map(|(address, s)| Signature { address, html: s.html, replies: s.replies, managed: s.managed }).collect())
}

#[tauri::command]
pub fn set_signatures(state: State<'_, AppState>, signatures: Vec<Signature>) -> Result<Vec<Signature>> {
    let clean = clean_signatures(signatures);
    if clean.iter().any(|s| s.html.len() > MAX_SIGNATURE) {
        return Err(AppError::Other("The pictures in that signature are too big. Use a smaller logo.".into()));
    }
    let entries: Vec<(String, StoredSignature)> = clean
        .iter()
        .map(|s| (s.address.clone(), StoredSignature { html: s.html.clone(), replies: s.replies, managed: s.managed }))
        .collect();
    state.db.with(|c| items::replace(c, SIGNATURE_PREFIX, &entries))?;
    Ok(clean)
}

// ---------- recent opens ----------

#[tauri::command]
pub fn record_open(state: State<'_, AppState>, account_id: i64, conversation_id: String) -> Result<()> {
    state.db.with(|c| db::record_open(c, account_id, &conversation_id))
}

#[tauri::command]
pub fn recent_opens(state: State<'_, AppState>, limit: Option<i64>) -> Result<Vec<RecentOpen>> {
    state.db.with(|c| db::recent_opens(c, limit.unwrap_or(50).clamp(1, 200)))
}

// ---------- calendar ----------

/// Events overlapping a range: `from`/`to` are UTC instants for timed events, `from_date`/
/// `to_date` local dates (YYYY-MM-DD, end exclusive) for all-day events.
#[tauri::command]
pub fn list_events(
    state: State<'_, AppState>,
    from: String,
    to: String,
    from_date: String,
    to_date: String,
) -> Result<Vec<crate::calendar::Event>> {
    state.db.with(|c| crate::calendar::list_events(c, &from, &to, &from_date, &to_date))
}

/// Fetches the days of a range that are outside the synced calendar window, from every account
/// that has a calendar. Returns the addresses of those that couldn't be asked: their events are
/// missing, which mustn't look like a free day.
#[tauri::command]
pub async fn fetch_events(state: State<'_, AppState>, from: String, to: String, from_date: String, to_date: String) -> Result<Vec<String>> {
    let utc = |s: &str| {
        chrono::DateTime::parse_from_rfc3339(s)
            .map(|d| d.with_timezone(&chrono::Utc).format("%Y-%m-%dT%H:%M:%SZ").to_string())
            .map_err(|_| AppError::Other("That isn't a date".into()))
    };
    let range = crate::calendar::Range { from: utc(&from)?, to: utc(&to)?, from_date, to_date };
    let accounts = state.db.with(|c| db::list_accounts(c))?;
    let mut failed = Vec::new();
    for a in accounts.iter().filter(|a| a.signed_in && a.shared_via.is_none()) {
        if let Err(e) = crate::calendar::fetch_range(&state, a, &range).await {
            log::warn!("days outside the synced calendar failed for account {}: {e}", a.id);
            failed.push(a.email.clone());
        }
    }
    Ok(failed)
}

/// Creates an event (quick add). It shows at once; the outbox creates it on the server.
#[tauri::command]
pub fn create_event(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: i64,
    mut event: crate::outbox::NewEvent,
) -> Result<crate::calendar::Event> {
    if event.subject.trim().is_empty() {
        return Err(AppError::Other("an event needs a title".into()));
    }
    event.details.stamp_meeting_request();
    let created = state.db.with(|c| {
        let accounts = db::list_accounts(c)?;
        let me = accounts.iter().find(|a| a.id == account_id && a.shared_via.is_none()).ok_or_else(|| AppError::Other("unknown account".into()))?;
        crate::calendar::create(c, account_id, &event, (&me.email, me.display_name.as_deref()))
    })?;
    outbox::emit_status(&app, &state);
    outbox::kick(&app);
    let _ = app.emit(crate::calendar::EVENT_CALENDAR_CHANGED, serde_json::json!({ "accountId": account_id }));
    Ok(created)
}

/// The event behind a meeting invite (None for ordinary mail).
#[tauri::command]
pub async fn invite_event(state: State<'_, AppState>, message_id: i64) -> Result<Option<crate::calendar::Invite>> {
    crate::calendar::invite_for_message(&state, message_id).await
}

/// The event the editor works on, fresh from the server: the occurrence, or with
/// `series` its series master. `time_zone`: the user's IANA zone (for all-day dates).
#[tauri::command]
pub async fn event_for_edit(
    state: State<'_, AppState>,
    account_id: i64,
    remote_id: String,
    series: bool,
    time_zone: String,
) -> Result<crate::event_edit::EditableEvent> {
    crate::event_edit::load(&state, account_id, &remote_id, series, &time_zone).await
}

/// Saves an edit: shown at once, sent through the outbox (guests get an update).
/// `remote_id` is what the editor loaded (an occurrence or a series master).
#[tauri::command]
pub fn update_event(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: i64,
    remote_id: String,
    mut changes: crate::event_edit::EventChanges,
) -> Result<()> {
    if changes.is_empty() {
        return Ok(());
    }
    changes.stamp_meeting_request();
    if changes.subject.as_deref().is_some_and(|s| s.trim().is_empty()) {
        return Err(AppError::Other("an event needs a title".into()));
    }
    state.db.with(|c| {
        let tx = c.transaction()?;
        crate::event_edit::apply_locally(&tx, account_id, &remote_id, &changes)?;
        outbox::enqueue(&tx, account_id, Some(&remote_id), &Op::UpdateEvent { changes }, std::time::Duration::ZERO)?;
        tx.commit()?;
        Ok(())
    })?;
    outbox::emit_status(&app, &state);
    outbox::kick(&app);
    let _ = app.emit(crate::calendar::EVENT_CALENDAR_CHANGED, serde_json::json!({ "accountId": account_id }));
    Ok(())
}

/// Deletes an event (an occurrence, or a whole series via its master). `cancel`: you
/// organise it and it has guests: they get a cancellation (with `comment`).
#[tauri::command]
pub fn delete_calendar_event(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: i64,
    remote_id: String,
    cancel: bool,
    comment: Option<String>,
) -> Result<()> {
    state.db.with(|c| {
        let tx = c.transaction()?;
        crate::calendar::remove(&tx, account_id, &remote_id, cancel, comment)?;
        tx.commit()?;
        Ok(())
    })?;
    outbox::emit_status(&app, &state);
    outbox::kick(&app);
    let _ = app.emit(crate::calendar::EVENT_CALENDAR_CHANGED, serde_json::json!({ "accountId": account_id }));
    Ok(())
}

/// The online meeting a new event on this account can have ("teamsForBusiness",
/// "hangoutsMeet"...), or None.
#[tauri::command]
pub async fn meeting_provider(state: State<'_, AppState>, account_id: i64) -> Result<Option<String>> {
    crate::event_edit::meeting_provider(&state, account_id).await
}

/// Meeting rooms of a Microsoft 365 account (location suggestions); none for others.
#[tauri::command]
pub async fn list_rooms(state: State<'_, AppState>, account_id: i64) -> Result<crate::rooms::RoomList> {
    crate::rooms::list(&state, account_id).await
}

/// Everything the event popup shows beyond the cached row (description, repeat pattern...).
#[tauri::command]
pub async fn event_detail(state: State<'_, AppState>, account_id: i64, remote_id: String) -> Result<crate::calendar::EventDetail> {
    crate::calendar::event_detail(&state, account_id, &remote_id).await
}

/// RSVP to an event: updates the calendar at once and sends the reply in the background.
/// `series`: answer the whole series an occurrence belongs to.
#[tauri::command]
pub fn respond_to_event(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: i64,
    event_remote_id: String,
    response: crate::outbox::Rsvp,
    series: Option<bool>,
) -> Result<()> {
    let target = if series.unwrap_or(false) {
        state
            .db
            .with(|c| crate::calendar::event_by_remote(c, account_id, &event_remote_id))?
            .and_then(|e| e.series_master_id)
            .unwrap_or(event_remote_id)
    } else {
        event_remote_id
    };
    state.db.with(|c| crate::calendar::respond(c, account_id, &target, response))?;
    outbox::emit_status(&app, &state);
    outbox::kick(&app);
    let _ = app.emit(crate::calendar::EVENT_CALENDAR_CHANGED, serde_json::json!({ "accountId": account_id }));
    Ok(())
}

// ---------- images and attachments ----------

#[tauri::command]
pub async fn get_message_body_with_images(state: State<'_, AppState>, message_id: i64) -> Result<String> {
    mail::message_body_with_images(&state, message_id).await
}

#[tauri::command]
pub async fn list_attachments(state: State<'_, AppState>, message_id: i64) -> Result<Vec<mail::Attachment>> {
    mail::list_attachments(&state, message_id).await
}

/// Saves an attachment to Downloads and reveals it in Explorer. Returns the saved path
/// (Android: goes into Downloads through MediaStore, and returns the name it got there).
#[tauri::command]
pub async fn download_attachment(
    app: AppHandle,
    state: State<'_, AppState>,
    message_id: i64,
    attachment_id: String,
    name: String,
) -> Result<String> {
    let saved = save_attachment(&app, &state, message_id, &attachment_id, &name).await?;
    reveal_saved(&app, std::slice::from_ref(&saved));
    Ok(saved)
}

/// What became of saving all of a message's attachments.
#[derive(Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedAll {
    pub saved: Vec<String>,
    /// The names of those that couldn't be, and why the first couldn't.
    pub failed: Vec<String>,
    pub error: Option<String>,
}

/// Saves every attachment of a message to Downloads. One that fails doesn't stop the rest.
#[tauri::command]
pub async fn save_all_attachments(app: AppHandle, state: State<'_, AppState>, message_id: i64) -> Result<SavedAll> {
    let mut out = SavedAll::default();
    for a in mail::list_attachments(&state, message_id).await? {
        match save_attachment(&app, &state, message_id, &a.id, &a.name).await {
            Ok(path) => out.saved.push(path),
            Err(e) => {
                out.failed.push(a.name);
                out.error.get_or_insert(e.to_string());
            }
        }
    }
    reveal_saved(&app, &out.saved);
    Ok(out)
}

/// Puts an attachment in Downloads. Returns its path, or on Android its name.
async fn save_attachment(app: &AppHandle, state: &AppState, message_id: i64, attachment_id: &str, name: &str) -> Result<String> {
    // Android: apps can't write to Downloads directly; the file goes through the cache.
    #[cfg(target_os = "android")]
    if crate::testenv::get("PEETMAIL_DOWNLOAD_DIR").is_none() {
        let dir = attachments_dir(app)?.join("saving");
        let path = mail::download_attachment(state, message_id, attachment_id, name, &dir).await?;
        let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| name.to_string());
        let saved = crate::android::save_to_downloads(&path, &file).await;
        let _ = std::fs::remove_file(&path);
        return saved;
    }
    let dir = match crate::testenv::get("PEETMAIL_DOWNLOAD_DIR") {
        Some(d) => std::path::PathBuf::from(d),
        None => tauri::Manager::path(app).download_dir().map_err(|e| AppError::Other(e.to_string()))?,
    };
    let path = mail::download_attachment(state, message_id, attachment_id, name, &dir).await?;
    Ok(path.to_string_lossy().into_owned())
}

/// Shows saved files in Explorer or the file manager, selected. Android has its own way.
fn reveal_saved(app: &AppHandle, paths: &[String]) {
    if cfg!(target_os = "android") || paths.is_empty() || crate::testenv::get("PEETMAIL_DOWNLOAD_DIR").is_some() {
        return;
    }
    let _ = app.opener().reveal_items_in_dir(paths);
}

/// An attachment's bytes, to show in PeetMail. They reach the page as an ArrayBuffer.
#[tauri::command]
pub async fn attachment_preview(state: State<'_, AppState>, message_id: i64, attachment_id: String) -> Result<tauri::ipc::Response> {
    Ok(tauri::ipc::Response::new(mail::attachment_preview(&state, message_id, &attachment_id).await?))
}

/// The address of a message on Outlook's or Gmail's own site.
#[tauri::command]
pub async fn message_web_link(state: State<'_, AppState>, message_id: i64) -> Result<String> {
    mail::web_link(&state, message_id).await
}

/// Where attachments are copied to be opened. Windows: the user's own temp folder. Linux:
/// PeetMail's cache folder, kept private, since `/tmp` is shared by every user.
pub fn attachments_dir(app: &AppHandle) -> Result<std::path::PathBuf> {
    let paths = tauri::Manager::path(app);
    if cfg!(windows) {
        return Ok(paths.temp_dir().map_err(|e| AppError::Other(e.to_string()))?.join("PeetMail").join("attachments"));
    }
    let dir = paths.app_cache_dir().map_err(|e| AppError::Other(e.to_string()))?.join("attachments");
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

/// Opens an attachment in its default app (double-click), from a copy in PeetMail's temp
/// folder. Tests (PEETMAIL_OPEN_LOG) get the copy's path logged instead of an app opening.
#[tauri::command]
pub async fn open_attachment(
    app: AppHandle,
    state: State<'_, AppState>,
    message_id: i64,
    attachment_id: String,
    name: String,
) -> Result<()> {
    let dir = attachments_dir(&app)?;
    let path = mail::attachment_for_opening(&state, message_id, &attachment_id, &name, &dir).await?;
    open_file(&app, &path, &name).await
}

/// Opens a copy of a file in its default app.
pub async fn open_file(app: &AppHandle, path: &std::path::Path, name: &str) -> Result<()> {
    if let Some(log) = crate::testenv::get("PEETMAIL_OPEN_LOG") {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(log)?;
        writeln!(f, "{}", path.display())?;
        return Ok(());
    }
    #[cfg(target_os = "android")]
    {
        let _ = app;
        crate::android::open_file(path, name).await
    }
    #[cfg(not(target_os = "android"))]
    app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(|e| AppError::Other(format!("couldn't open {name}: {e}")))
}

#[cfg(test)]
mod tests {
    use crate::{db, items};

    #[test]
    fn file_bytes_arrive_raw_or_as_androids_json_array() {
        use tauri::ipc::InvokeBody;
        assert_eq!(super::body_bytes(&InvokeBody::Raw(vec![1, 2, 255])).as_deref(), Some(&[1u8, 2, 255][..]));
        assert_eq!(super::body_bytes(&InvokeBody::Json(serde_json::json!([1, 2, 255]))).as_deref(), Some(&[1u8, 2, 255][..]));
        assert_eq!(super::body_bytes(&InvokeBody::Json(serde_json::json!([1, 256]))), None, "not bytes");
        assert_eq!(super::body_bytes(&InvokeBody::Json(serde_json::json!({ "a": 1 }))), None);
    }

    #[test]
    fn a_send_keeps_exactly_what_goes_out_in_its_draft() {
        use crate::drafts::{self, DraftDoc};
        use crate::outbox::{Draft, DraftKind};
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = crate::db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            // Written in Outlook, opened here, and changed after the last save.
            let doc = DraftDoc { subject: "Plan".into(), body: "old".into(), imported: true, conversation_id: Some("c1".into()), ..Default::default() };
            let id = drafts::apply_remote(c, a, "R1", "v1", &Default::default(), &doc)?.unwrap();
            let going = Draft { kind: DraftKind::New, to: vec!["p@x.com".into(), "s@x.com".into()], subject: "Plan B".into(), body: "new".into(), draft_id: Some(id), ..Default::default() };
            assert_eq!(super::keep_as_draft(c, a, None, &going)?, id);
            let row = drafts::get(c, id)?.unwrap();
            assert_eq!((row.hidden, row.dirty, row.remote_id.as_deref()), (true, true, Some("R1")));
            assert_eq!((row.doc.to.as_str(), row.doc.subject.as_str(), row.doc.body.as_str()), ("p@x.com, s@x.com", "Plan B", "new"));
            assert_eq!((row.doc.imported, row.doc.conversation_id.as_deref()), (true, Some("c1")), "still sent through Outlook's copy");

            // One that was discarded meanwhile, or never saved, gets a draft of its own.
            drafts::delete(c, id, true)?;
            let again = super::keep_as_draft(c, a, Some("c2".into()), &going)?;
            assert_ne!(again, id);
            assert_eq!(drafts::list(c)?, [], "out of the list while it's on its way");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn signatures_are_sanitized_keyed_by_lowercase_address_and_empty_ones_dropped() {
        use super::{clean_signatures, Signature};
        let sig = |address: &str, html: &str, replies: bool, managed: bool| Signature { address: address.into(), html: html.into(), replies, managed };
        let clean = clean_signatures(vec![
            sig(" Boris@Peetmail.test ", "<p>Old</p>", false, false),
            sig("boris@peetmail.test", r#"<p onclick="x()">Boris</p>"#, true, false),
            sig("home@outlook.com", "<p></p>", true, false),
            sig("work@contoso.com", "<p></p>", false, true),
            sig("", "<p>Nobody</p>", false, false),
        ]);
        assert_eq!(clean, vec![sig("boris@peetmail.test", "<p>Boris</p>", true, false), sig("work@contoso.com", "", false, true)]);
    }

    #[test]
    fn snippets_are_trimmed_blank_rows_dropped_and_names_unique() {
        use super::{clean_snippets, Snippet};
        let snip = |name: &str, body: &str| Snippet { name: name.into(), body: body.into() };
        let clean = clean_snippets(vec![snip(" thanks ", "Thanks {first_name}!\n\n"), snip("", "  "), snip("intro", "Hi")]).unwrap();
        assert_eq!(clean, vec![snip("thanks", "Thanks {first_name}!"), snip("intro", "Hi")]);
        assert!(clean_snippets(vec![snip("a", "x"), snip("A", "y")]).unwrap_err().to_string().contains("already"));
        assert!(clean_snippets(vec![snip("", "body only")]).unwrap_err().to_string().contains("needs a name"));
        assert!(clean_snippets(vec![snip("two words", "x")]).unwrap_err().to_string().contains("spaces"));
    }

    #[test]
    fn signing_out_takes_the_shared_mailboxes_tab_unless_another_pc_may_use_it() {
        use crate::shared_mailboxes as shared;
        let set_up = |c: &mut rusqlite::Connection| -> crate::error::Result<(i64, i64)> {
            let own = db::upsert_account(c, "microsoft", "sam@contoso.com", None, b"t")?;
            let mailbox = shared::remember(c, &own, "support@contoso.com", None)?;
            let split = |n: &str, q: &str| (n.to_lowercase(), super::StoredSplit { name: n.into(), query: q.into() });
            items::save_ordered(c, super::SPLIT_PREFIX, &[split("Support", "account:support@contoso.com"), split("Other", "is:other")])?;
            Ok((own.id, mailbox.id))
        };
        let tabs = |c: &rusqlite::Connection| -> crate::error::Result<Vec<String>> { Ok(items::load_ordered::<super::StoredSplit>(c, super::SPLIT_PREFIX)?.into_iter().map(|(_, s)| s.name).collect()) };
        // (signs out the owner, settings sync is on, everywhere) -> (tabs left, still on the list)
        for (owner, syncs, everywhere, left, listed) in [
            (false, false, false, vec!["Other"], true),
            (true, false, false, vec!["Other"], true),
            (false, true, false, vec!["Support", "Other"], true),
            (true, true, true, vec!["Other"], false),
            (false, true, true, vec!["Other"], false),
        ] {
            db::Db::open_in_memory()
                .unwrap()
                .with(|c| {
                    let (own, mailbox) = set_up(c)?;
                    if syncs {
                        db::set_setting(c, crate::sync::store::KEY_SECRET, "sealed")?;
                    }
                    super::forget_account(c, if owner { own } else { mailbox }, everywhere)?;
                    assert_eq!(tabs(c)?, left, "{owner} {syncs} {everywhere}");
                    assert_eq!(shared::stored(c, "support@contoso.com")?.is_some(), listed);
                    Ok(())
                })
                .unwrap();
        }
        // One this PC was only offered goes with its account too, and nobody else's does.
        db::Db::open_in_memory()
            .unwrap()
            .with(|c| {
                let own = db::upsert_account(c, "microsoft", "Sam@contoso.com", None, b"t")?.id;
                for (mailbox, via) in [("support@contoso.com", "sam@contoso.com"), ("sales@contoso.com", "ana@contoso.com")] {
                    db::set_setting(c, &shared::key(mailbox), &format!(r#"{{"via":"{via}"}}"#))?;
                }
                let split = |n: &str| (n.to_string(), super::StoredSplit { name: n.into(), query: format!("account:{n}@contoso.com") });
                items::save_ordered(c, super::SPLIT_PREFIX, &[split("support"), split("sales")])?;
                super::forget_account(c, own, true)?;
                assert_eq!(tabs(c)?, ["sales"]);
                assert_eq!((shared::stored(c, "support@contoso.com")?, shared::stored(c, "sales@contoso.com")?.is_some()), (None, true));
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn splits_keep_their_ids_and_new_ones_get_one() {
        let split = |id: Option<&str>, n: &str, q: &str| super::Split { id: id.map(String::from), name: n.into(), query: q.into() };
        let clean = super::clean_splits(vec![
            split(Some("other"), " Other ", "is:other"),
            split(None, "Boss", "from:boss@contoso.com"),
            split(Some("other"), "Copy", "is:unread"),
            split(Some("bad key!"), "Odd", "is:flagged"),
            split(None, "  ", "dropped"),
        ]);
        let names: Vec<(&str, &str)> = clean.iter().map(|(id, s)| (id.as_str(), s.name.as_str())).collect();
        assert_eq!(names[0], ("other", "Other"));
        assert_eq!(names.len(), 4, "the blank split is dropped");
        let ids: std::collections::HashSet<&str> = names.iter().map(|n| n.0).collect();
        assert_eq!(ids.len(), 4, "a duplicate or unusable id gets a fresh one");
        assert!(!ids.contains("bad key!"));
    }

    #[test]
    fn validates_guids() {
        assert!(super::is_guid("e7f36417-119b-4407-8631-35b13727823a"));
        assert!(!super::is_guid("e7f36417119b4407863135b13727823a"));
        assert!(!super::is_guid("e7f36417-119b-4407-8631-35b13727823"));
        assert!(!super::is_guid("g7f36417-119b-4407-8631-35b13727823a"));
        assert!(!super::is_guid("--------------------------------e7f3"));
    }
}
