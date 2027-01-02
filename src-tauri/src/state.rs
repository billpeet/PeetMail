use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::auth::{self, TokenSet};
use crate::db::{self, Db};
use crate::error::{AppError, Result};
use crate::secure;
use crate::testenv;

pub const KEY_CLIENT_ID: &str = "ms_client_id";

/// The OAuth app compiled into this build (CI sets these from repo secrets).
pub const APP_BUILTIN: &str = "builtin";
/// The user's own app, set under Settings → Advanced.
pub const APP_CUSTOM: &str = "custom";

fn present(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// The built-in app for a provider: (client ID, secret). Debug builds can stand one in
/// (PEETMAIL_BUILTIN_*) so tests cover the built-in sign-in path.
pub fn builtin_client(provider: &str) -> Option<(String, Option<String>)> {
    let (id, secret) = if provider == "google" {
        (
            testenv::get("PEETMAIL_BUILTIN_GOOGLE_CLIENT_ID").or_else(|| option_env!("PEETMAIL_GOOGLE_CLIENT_ID").map(String::from)),
            testenv::get("PEETMAIL_BUILTIN_GOOGLE_CLIENT_SECRET").or_else(|| option_env!("PEETMAIL_GOOGLE_CLIENT_SECRET").map(String::from)),
        )
    } else {
        (testenv::get("PEETMAIL_BUILTIN_MS_CLIENT_ID").or_else(|| option_env!("PEETMAIL_MS_CLIENT_ID").map(String::from)), None)
    };
    present(id).map(|id| (id, present(secret)))
}
pub const KEY_GOOGLE_CLIENT_ID: &str = "google_client_id";
pub const KEY_GOOGLE_CLIENT_SECRET: &str = "google_client_secret";
pub const KEY_CACHE_DAYS: &str = "cache_days";
pub const KEY_BODY_CACHE_MB: &str = "body_cache_mb";

pub const KEY_HIDE_EMPTY_SPLITS: &str = "hide_empty_splits";
pub const KEY_SHOW_RIGHT_PANE: &str = "show_right_pane";
pub const KEY_RIGHT_PANE_WIDTH: &str = "right_pane_width";
pub const DEFAULT_RIGHT_PANE_WIDTH: i64 = 320;
pub const KEY_LAYOUT: &str = "layout";
pub const KEY_LIST_WIDTH: &str = "list_width";
pub const DEFAULT_LIST_WIDTH: i64 = 420;
pub const KEY_RIGHT_PANE_TAB: &str = "right_pane_tab";
pub const KEY_WEEK_STARTS_ON: &str = "week_starts_on";
pub const KEY_UNDO_SEND_SECS: &str = "undo_send_secs";
pub const KEY_MESSAGE_ZOOM: &str = "message_zoom";
pub const KEY_AFTER_TRIAGE: &str = "after_triage";
pub const KEY_NOTIFY: &str = "notify";
pub const KEY_EVENT_REMINDERS: &str = "event_reminders";
pub const KEY_NOTIFY_FOLDERS: &str = "notify_folders";
pub const KEY_NOTIFY_CHAT: &str = "notify_chat";
pub const KEY_CLOSE_TO_TRAY: &str = "close_to_tray";
pub const KEY_CHECK_MAIL: &str = "check_mail";
pub const DEFAULT_UNDO_SEND_SECS: i64 = 10;

pub const DEFAULT_CACHE_DAYS: i64 = 90;
/// A phone has less room, and its storage is shared with photos and apps.
pub const DEFAULT_BODY_CACHE_MB: i64 = if cfg!(target_os = "android") { 100 } else { 500 };

static SYNCS: SyncQueue = SyncQueue::new();
pub(crate) static OUTBOX_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static SETTLED: crate::outbox::Settled = crate::outbox::Settled::new();

/// Runs one sync at a time. Whoever asks while one is running shares the next: one of their own
/// each would only fetch the same again. A first sync can take minutes, and everything you do
/// meanwhile asks for one.
pub struct SyncQueue {
    running: tokio::sync::Mutex<()>,
    began: AtomicU64,
    /// The last one that got to its end, by its number in `began`.
    finished: AtomicU64,
}

impl SyncQueue {
    const fn new() -> Self {
        Self { running: tokio::sync::Mutex::const_new(()), began: AtomicU64::new(0), finished: AtomicU64::new(0) }
    }

    /// Runs `sync`, or waits for one that began after this was asked for: it has whatever made
    /// you ask. One that was already running may have been past it.
    pub async fn run(&self, sync: impl Future<Output = Result<()>>) -> Result<()> {
        let asked = self.began.load(Ordering::SeqCst);
        let _running = self.running.lock().await;
        if self.finished.load(Ordering::SeqCst) > asked {
            return Ok(());
        }
        let this = self.began.fetch_add(1, Ordering::SeqCst) + 1;
        sync.await?;
        self.finished.store(this, Ordering::SeqCst);
        Ok(())
    }
}

pub struct AppState {
    pub db: Db,
    /// Chat's own database, opened when the chat window first asks for something.
    pub chats: crate::chat::store::Store,
    pub http: reqwest::Client,
    tokens: tokio::sync::Mutex<HashMap<i64, TokenSet>>,
    /// Sign-ins the provider lately turned down for good: the refresh token, what it said, when.
    refused: std::sync::Mutex<HashMap<i64, (String, String, std::time::Instant)>>,
    /// Serializes sync runs so the timer and "sync now" never overlap. One per process, not
    /// per state: on Android a background job's state can sit beside the app's (context.rs).
    pub syncs: &'static SyncQueue,
    /// Cancels the sign-in currently waiting on the browser, if any.
    pub sign_in_cancel: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    /// Held while the outbox worker drains, so only one drain runs (per process, as above:
    /// two drains could send the same message twice).
    pub outbox_lock: &'static tokio::sync::Mutex<()>,
    /// Changes that reached the server lately, which an older answer mustn't undo (per
    /// process, as above).
    pub settled: &'static crate::outbox::Settled,
    /// The draft you're writing in just now, which nobody else may change meanwhile.
    pub writing: std::sync::Mutex<Option<i64>>,
    /// Most recent undoable actions, newest last.
    /// Each with what `agent_changes` was then.
    pub undo: std::sync::Mutex<Vec<(u64, crate::actions::UndoGroup)>>,
    /// Goes up whenever an agent changes something, or that's taken back (`agent::steps::together`).
    pub agent_changes: AtomicU64,
    /// What agents asked you to send.
    #[cfg(desktop)]
    pub requests: crate::agent::requests::Requests,
    /// Held while bodies are prefetched in the background, so runs don't pile up.
    pub prefetch_lock: tokio::sync::Mutex<()>,
    /// Settings sync's state in memory: a sign-in waiting for its passphrase, the last run.
    pub settings_sync: std::sync::Mutex<crate::sync::engine::Memory>,
    /// Serializes settings sync runs (timer, "sync now", turning it on).
    pub settings_sync_lock: tokio::sync::Mutex<()>,
    /// Whether each account's chat messages arrive by themselves (chat/live.rs).
    pub chat_live: crate::chat::live::Statuses,
    /// Held while drafts are pushed to or pulled from a server, so a pull never sees a
    /// server draft whose id a push hasn't stored yet (and takes it for a new one).
    pub drafts_lock: tokio::sync::Mutex<()>,
    /// Conversations a snooze just brought back, which were announced as such.
    pub woke: std::sync::Mutex<Vec<(std::time::Instant, (i64, String))>>,
}

/// UI preferences that live in the settings table.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preferences {
    /// Hide split tabs with no conversations (the Inbox tab always shows).
    pub hide_empty_splits: bool,
    /// Show the right-hand pane (Recent Opens). On by default.
    pub show_right_pane: bool,
    /// Right pane width in CSS pixels (the UI clamps it to fit the window).
    pub right_pane_width: i64,
    /// "list" (list, Enter opens a conversation) or "preview" (list + reading pane).
    pub layout: String,
    /// Width of the list in the preview layout, in CSS pixels.
    pub list_width: i64,
    /// How large messages are shown, in percent. Each PC's own: it's about its screen.
    pub message_zoom: i64,
    /// What the right pane shows: "calendar" (day view, the default) or "recent" (Recent Opens).
    pub right_pane_tab: String,
    /// First day of the week in the calendar: 0 = Sunday, 1 = Monday ... 6 = Saturday.
    pub week_starts_on: i64,
    /// How long a sent message waits, so it can be undone. 0 sends at once.
    pub undo_send_secs: i64,
    /// What shows once the open conversation is archived, deleted or moved: "next" (default),
    /// "previous" or "list".
    pub after_triage: String,
    /// New-mail notifications: "off", "focused" (default; not Other) or "all".
    pub notify: String,
    /// New-mail notifications also for mail that arrives in a custom folder (default off).
    pub notify_folders: bool,
    /// Remind about calendar events (default on).
    pub event_reminders: bool,
    /// Closing the window keeps PeetMail running in the tray (default on).
    pub close_to_tray: bool,
    /// Phones: how often to check for mail with PeetMail closed: "15" (minutes, the
    /// default), "60", or "open" (only while it's open). See background.rs.
    pub check_mail: String,
    /// Notifications for chats (default on).
    pub notify_chat: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheLimits {
    /// Only mail received in the last N days is cached locally.
    pub cache_days: i64,
    /// Upper bound for cached message bodies; least-recently-read are evicted first.
    pub body_cache_mb: i64,
}

/// How long a connection may take to open.
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
/// How long a request may go without receiving anything, waiting for the response (which
/// includes uploading the request: a big message on a slow phone link) or between chunks of
/// it. Without a limit, a request that starts while Android has cut PeetMail off the network
/// (it does in the background) waited forever, holding the sync lock, so no sync ran again.
const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// The client every Graph and Gmail call goes through.
fn http_client(connect: std::time::Duration, read: std::time::Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("PeetMail/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(connect)
        .read_timeout(read)
        .build()
        .expect("http client")
}

/// How long a sign-in that was turned down isn't tried again: less than a sync tick, so each
/// sync still finds out if it works again (a policy can depend on the network you're on).
const REFUSED_FOR: std::time::Duration = std::time::Duration::from_secs(45);

impl AppState {
    pub fn new(db: Db) -> Self {
        let http = http_client(CONNECT_TIMEOUT, READ_TIMEOUT);
        Self {
            chats: crate::chat::store::Store::beside(db.path()),
            db,
            http,
            tokens: Default::default(),
            refused: Default::default(),
            // Tests run side by side, each with its own database: one's sync isn't another's.
            syncs: if cfg!(test) { Box::leak(Box::new(SyncQueue::new())) } else { &SYNCS },
            sign_in_cancel: Default::default(),
            outbox_lock: &OUTBOX_LOCK,
            settled: &SETTLED,
            writing: Default::default(),
            agent_changes: Default::default(),
            #[cfg(desktop)]
            requests: Default::default(),
            undo: Default::default(),
            prefetch_lock: Default::default(),
            woke: Default::default(),
            drafts_lock: Default::default(),
            settings_sync: Default::default(),
            settings_sync_lock: Default::default(),
            chat_live: Default::default(),
        }
    }

    /// The user's own OAuth app for a provider (Settings → Advanced): (client ID, secret).
    /// The secret of a Google Desktop-app client isn't confidential (Google says so), but
    /// Google may still require it on token requests.
    pub fn custom_client(&self, provider: &str) -> Result<Option<(String, Option<String>)>> {
        let (id, secret) = self.db.with(|c| {
            Ok(if provider == "google" {
                (db::get_setting(c, KEY_GOOGLE_CLIENT_ID)?, db::get_setting(c, KEY_GOOGLE_CLIENT_SECRET)?)
            } else {
                (db::get_setting(c, KEY_CLIENT_ID)?, None)
            })
        })?;
        Ok(present(id).map(|id| (id, present(secret))))
    }

    /// The app a new sign-in uses unless one is chosen: the built-in one when this build
    /// has it, otherwise the user's own.
    pub fn default_app(&self, provider: &str) -> &'static str {
        if builtin_client(provider).is_some() { APP_BUILTIN } else { APP_CUSTOM }
    }

    /// How a provider signs in with a given app.
    pub fn oauth_for_app(&self, provider: &str, app: &str) -> Result<auth::OAuthConfig> {
        let name = if provider == "google" { "Google" } else { "Microsoft" };
        let client = if app == APP_CUSTOM {
            self.custom_client(provider)?.ok_or_else(|| AppError::Other(format!("Set up your own {name} app first (Settings → Advanced).")))?
        } else {
            builtin_client(provider).ok_or_else(|| AppError::Other(format!("This build has no built-in {name} app. Set up your own under Settings → Advanced.")))?
        };
        Ok(if provider == "google" {
            auth::OAuthConfig::google(&client.0, client.1.as_deref())
        } else if app != APP_CUSTOM && cfg!(target_os = "android") {
            // Only the built-in app has PeetMail's own redirect registered; your own app keeps
            // the loopback redirect, which needs nothing extra registered.
            auth::OAuthConfig::microsoft(&client.0).with_app_redirect()
        } else {
            auth::OAuthConfig::microsoft(&client.0)
        })
    }

    /// How an existing account refreshes and reconnects: with the app it signed in with.
    pub fn oauth_for_account(&self, account_id: i64) -> Result<auth::OAuthConfig> {
        let (provider, app) = self.db.with(|c| db::account_app(c, account_id))?;
        self.oauth_for_app(&provider, &app)
    }

    pub fn cache_limits(&self) -> Result<CacheLimits> {
        self.db.with(|c| {
            let get = |k, d: i64| -> Result<i64> {
                Ok(db::get_setting(c, k)?.and_then(|v| v.parse().ok()).unwrap_or(d))
            };
            Ok(CacheLimits {
                cache_days: get(KEY_CACHE_DAYS, DEFAULT_CACHE_DAYS)?,
                body_cache_mb: get(KEY_BODY_CACHE_MB, DEFAULT_BODY_CACHE_MB)?,
            })
        })
    }

    pub fn preferences(&self) -> Result<Preferences> {
        self.db.with(|c| {
            Ok(Preferences {
                hide_empty_splits: db::get_setting(c, KEY_HIDE_EMPTY_SPLITS)?.as_deref() == Some("1"),
                show_right_pane: db::get_setting(c, KEY_SHOW_RIGHT_PANE)?.as_deref() != Some("0"),
                right_pane_width: db::get_setting(c, KEY_RIGHT_PANE_WIDTH)?
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(DEFAULT_RIGHT_PANE_WIDTH),
                layout: match db::get_setting(c, KEY_LAYOUT)?.as_deref() {
                    Some("preview") => "preview".into(),
                    _ => "list".into(),
                },
                list_width: db::get_setting(c, KEY_LIST_WIDTH)?.and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_LIST_WIDTH),
                message_zoom: db::get_setting(c, KEY_MESSAGE_ZOOM)?.and_then(|v| v.parse::<i64>().ok()).map_or(100, |z| z.clamp(50, 300)),
                right_pane_tab: match db::get_setting(c, KEY_RIGHT_PANE_TAB)?.as_deref() {
                    // Calendar unless Recent Opens was chosen.
                    Some("recent") => "recent".into(),
                    _ => "calendar".into(),
                },
                week_starts_on: db::get_setting(c, KEY_WEEK_STARTS_ON)?
                    .and_then(|v| v.parse::<i64>().ok())
                    .filter(|d| (0..7).contains(d))
                    .unwrap_or(1),
                undo_send_secs: db::get_setting(c, KEY_UNDO_SEND_SECS)?
                    .or_else(|| crate::testenv::get("PEETMAIL_UNDO_SEND_SECS"))
                    .and_then(|v| v.parse::<i64>().ok())
                    .map(|s| s.clamp(0, 60))
                    .unwrap_or(DEFAULT_UNDO_SEND_SECS),
                after_triage: match db::get_setting(c, KEY_AFTER_TRIAGE)?.as_deref() {
                    Some("previous") => "previous".into(),
                    Some("list") => "list".into(),
                    _ => "next".into(),
                },
                notify: match db::get_setting(c, KEY_NOTIFY)?.as_deref() {
                    Some("off") => "off".into(),
                    Some("all") => "all".into(),
                    _ => "focused".into(),
                },
                notify_folders: db::get_setting(c, KEY_NOTIFY_FOLDERS)?.as_deref() == Some("1"),
                event_reminders: db::get_setting(c, KEY_EVENT_REMINDERS)?.as_deref() != Some("0"),
                close_to_tray: db::get_setting(c, KEY_CLOSE_TO_TRAY)?.as_deref() != Some("0"),
                check_mail: match db::get_setting(c, KEY_CHECK_MAIL)?.as_deref() {
                    Some("60") => "60".into(),
                    Some("open") => "open".into(),
                    _ => "15".into(),
                },
                notify_chat: db::get_setting(c, KEY_NOTIFY_CHAT)?.as_deref() != Some("0"),
            })
        })
    }

    pub fn set_preferences(&self, p: &Preferences) -> Result<()> {
        let flag = |b: bool| if b { "1" } else { "0" };
        self.db.with(|c| {
            db::set_setting(c, KEY_HIDE_EMPTY_SPLITS, flag(p.hide_empty_splits))?;
            db::set_setting(c, KEY_SHOW_RIGHT_PANE, flag(p.show_right_pane))?;
            db::set_setting(c, KEY_RIGHT_PANE_WIDTH, &p.right_pane_width.clamp(160, 2000).to_string())?;
            db::set_setting(c, KEY_LAYOUT, if p.layout == "preview" { "preview" } else { "list" })?;
            db::set_setting(c, KEY_LIST_WIDTH, &p.list_width.clamp(200, 2000).to_string())?;
            db::set_setting(c, KEY_MESSAGE_ZOOM, &p.message_zoom.clamp(50, 300).to_string())?;
            db::set_setting(c, KEY_RIGHT_PANE_TAB, if p.right_pane_tab == "recent" { "recent" } else { "calendar" })?;
            db::set_setting(c, KEY_WEEK_STARTS_ON, &p.week_starts_on.rem_euclid(7).to_string())?;
            db::set_setting(c, KEY_UNDO_SEND_SECS, &p.undo_send_secs.clamp(0, 60).to_string())?;
            db::set_setting(c, KEY_AFTER_TRIAGE, match p.after_triage.as_str() { "previous" => "previous", "list" => "list", _ => "next" })?;
            db::set_setting(c, KEY_NOTIFY, match p.notify.as_str() { "off" => "off", "all" => "all", _ => "focused" })?;
            db::set_setting(c, KEY_NOTIFY_FOLDERS, flag(p.notify_folders))?;
            db::set_setting(c, KEY_EVENT_REMINDERS, flag(p.event_reminders))?;
            db::set_setting(c, KEY_CLOSE_TO_TRAY, flag(p.close_to_tray))?;
            db::set_setting(c, KEY_NOTIFY_CHAT, flag(p.notify_chat))?;
            db::set_setting(c, KEY_CHECK_MAIL, match p.check_mail.as_str() { "60" => "60", "open" => "open", _ => "15" })
        })
    }

    pub fn store_tokens_blob(tokens: &TokenSet) -> Result<Vec<u8>> {
        secure::protect(&serde_json::to_vec(tokens)?)
    }

    /// The account whose tokens this one uses: a shared mailbox has none of its own.
    pub fn signer(&self, account_id: i64) -> Result<i64> {
        self.db.with(|c| db::signs_in_as(c, account_id))
    }

    pub async fn remember_tokens(&self, account_id: i64, tokens: TokenSet) {
        self.tokens.lock().await.insert(account_id, tokens);
        self.refused.lock().unwrap_or_else(|e| e.into_inner()).remove(&account_id);
    }

    /// Marks the cached access token as expired so the next call refreshes it.
    /// Loads from the DB first so the refresh token survives.
    pub async fn invalidate_access_token(&self, account_id: i64) {
        let account_id = self.signer(account_id).unwrap_or(account_id);
        let mut cache = self.tokens.lock().await;
        if let Some(t) = cache.get_mut(&account_id) {
            t.expires_at = 0;
        } else if let Ok(Some(blob)) = self.db.with(|c| db::get_token_blob(c, account_id))
            && let Ok(mut t) = secure::unprotect(&blob).and_then(|b| Ok(serde_json::from_slice::<TokenSet>(&b)?)) {
            t.expires_at = 0;
            cache.insert(account_id, t);
        }
    }

    pub async fn forget_all_tokens(&self) {
        self.tokens.lock().await.clear();
    }

    pub async fn forget_tokens(&self, account_id: i64) {
        self.tokens.lock().await.remove(&account_id);
    }

    /// The scopes an account's tokens were granted (the provider's defaults for older sign-ins).
    pub async fn granted_scopes(&self, account_id: i64) -> Result<String> {
        let account_id = self.signer(account_id)?;
        self.access_token(account_id).await?;
        let cached = self.tokens.lock().await.get(&account_id).and_then(|t| t.scopes.clone());
        Ok(match cached {
            Some(s) => s,
            None => self.oauth_for_account(account_id)?.scopes().to_string(),
        })
    }

    /// What an account's saved sign-in was granted, without going to the network. None when
    /// it has no saved sign-in, or one from before scopes were recorded.
    pub async fn stored_scopes(&self, account_id: i64) -> Result<Option<String>> {
        let account_id = self.signer(account_id)?;
        if let Some(t) = self.tokens.lock().await.get(&account_id) {
            return Ok(t.scopes.clone());
        }
        let Some(blob) = self.db.with(|c| db::get_token_blob(c, account_id))? else { return Ok(None) };
        Ok(serde_json::from_slice::<TokenSet>(&secure::unprotect(&blob)?)?.scopes)
    }

    /// A just-issued OpenID id_token for an account, and its provider: settings sync's proof
    /// of who the account is (the server accepts only fresh ones). Always refreshes.
    pub async fn fresh_id_token(&self, account_id: i64) -> Result<(String, String)> {
        let mut cache = self.tokens.lock().await;
        let current: TokenSet = match cache.get(&account_id) {
            Some(t) => t.clone(),
            None => {
                let blob = self
                    .db
                    .with(|c| db::get_token_blob(c, account_id))?
                    .ok_or_else(|| AppError::Auth("account has no stored credentials".into()))?;
                serde_json::from_slice(&secure::unprotect(&blob)?)?
            }
        };
        let provider = self.db.with(|c| db::account_provider(c, account_id))?;
        let (fresh, id_token) = auth::refresh_with_id_token(&self.http, &self.oauth_for_account(account_id)?, &current).await?;
        let blob = Self::store_tokens_blob(&fresh)?;
        self.db.with(|c| db::set_token_blob(c, account_id, &blob))?;
        cache.insert(account_id, fresh);
        let id_token = id_token.ok_or_else(|| AppError::Other("the account's sign-in didn't say who it is; reconnect it under Settings → Accounts".into()))?;
        Ok((if provider == "google" { "google".into() } else { "microsoft".into() }, id_token))
    }

    /// A refresh, unless the provider just said this sign-in is over: then the same answer
    /// again. Only the user can put that right, and a sync alone would ask hundreds of times.
    async fn refresh(&self, account_id: i64, cfg: &auth::OAuthConfig, current: &TokenSet) -> Result<TokenSet> {
        if let Some(said) = self.refusal(account_id, &current.refresh_token) {
            return Err(AppError::Auth(said));
        }
        let provider = self.db.with(|c| db::account_provider(c, account_id))?;
        let p = if provider == "google" { "google" } else { "microsoft" };
        let attrs = vec![crate::telemetry::attr(crate::telemetry::Key::Provider, p)];
        let fresh = crate::telemetry::traced("auth.refresh", attrs, auth::refresh(&self.http, cfg, current)).await;
        if let Err(AppError::Auth(said)) = &fresh
            && (said.starts_with("invalid_grant") || said.starts_with("interaction_required")) {
            self.refuse(account_id, &current.refresh_token, said);
        }
        fresh
    }

    pub(crate) fn refuse(&self, account_id: i64, refresh_token: &str, said: &str) {
        let refusal = (refresh_token.to_string(), said.to_string(), std::time::Instant::now());
        self.refused.lock().unwrap_or_else(|e| e.into_inner()).insert(account_id, refusal);
    }

    fn refusal(&self, account_id: i64, refresh_token: &str) -> Option<String> {
        let refused = self.refused.lock().unwrap_or_else(|e| e.into_inner());
        refused.get(&account_id).filter(|(token, _, at)| token == refresh_token && at.elapsed() < REFUSED_FOR).map(|(_, said, _)| said.clone())
    }

    /// Whether an account has to sign in again, as far as its last request showed.
    pub fn sign_in_refused(&self, account_id: i64) -> bool {
        let account_id = self.signer(account_id).unwrap_or(account_id);
        self.refused.lock().unwrap_or_else(|e| e.into_inner()).get(&account_id).is_some_and(|(_, _, at)| at.elapsed() < REFUSED_FOR)
    }

    /// Returns a valid access token, refreshing and persisting a new token set if needed.
    pub async fn access_token(&self, account_id: i64) -> Result<String> {
        let account_id = self.signer(account_id)?;
        let mut cache = self.tokens.lock().await;
        let current = match cache.get(&account_id) {
            Some(t) => t.clone(),
            None => {
                let blob = self
                    .db
                    .with(|c| db::get_token_blob(c, account_id))?
                    .ok_or_else(|| AppError::Auth("account has no stored credentials".into()))?;
                serde_json::from_slice(&secure::unprotect(&blob)?)?
            }
        };
        if !current.expires_soon() {
            cache.insert(account_id, current.clone());
            return Ok(current.access_token);
        }
        let fresh = self.refresh(account_id, &self.oauth_for_account(account_id)?, &current).await?;
        let blob = Self::store_tokens_blob(&fresh)?;
        self.db.with(|c| db::set_token_blob(c, account_id, &blob))?;
        let token = fresh.access_token.clone();
        cache.insert(account_id, fresh);
        Ok(token)
    }
}

#[cfg(test)]
mod tests {

    #[tokio::test]
    async fn a_request_that_never_gets_an_answer_times_out() {
        // A server that accepts the connection and then says nothing, as a request does when
        // Android cuts PeetMail off the network mid-way.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _server = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });
        let http = super::http_client(std::time::Duration::from_secs(5), std::time::Duration::from_millis(300));
        let started = std::time::Instant::now();
        let err = http.get(format!("http://{addr}/")).send().await.expect_err("no answer should be an error");
        assert!(err.is_timeout(), "{err}");
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
    }
    use super::*;

    #[test]
    fn check_mail_defaults_to_every_15_minutes_and_keeps_only_known_choices() {
        let state = AppState::new(Db::open_in_memory().unwrap());
        assert_eq!(state.preferences().unwrap().check_mail, "15");
        let mut p = state.preferences().unwrap();
        p.check_mail = "open".into();
        state.set_preferences(&p).unwrap();
        assert_eq!(state.preferences().unwrap().check_mail, "open");
        p.check_mail = "5".into();
        state.set_preferences(&p).unwrap();
        assert_eq!(state.preferences().unwrap().check_mail, "15", "Android can't run it more often than every 15 minutes");
    }

    #[tokio::test]
    async fn a_sign_in_thats_over_is_asked_about_once_until_you_sign_in_again() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cfg = crate::auth::OAuthConfig::with_token_url(&format!("http://{}/token", listener.local_addr().unwrap()));
        let asked = std::sync::Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let _ = socket.read(&mut [0; 4096]).await;
                count.fetch_add(1, Ordering::SeqCst);
                let body = r#"{"error":"invalid_grant","error_description":"AADSTS50078: Presented multi-factor authentication has expired."}"#;
                let answer = format!("HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                let _ = socket.write_all(answer.as_bytes()).await;
            }
        });
        let state = AppState::new(Db::open_in_memory().unwrap());
        let a = state.db.with(|c| Ok(db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id)).unwrap();
        let tokens = |refresh: &str| TokenSet { access_token: "a".into(), refresh_token: refresh.into(), expires_at: 0, scopes: None };
        assert!(!state.sign_in_refused(a));
        for _ in 0..200 {
            let r = state.refresh(a, &cfg, &tokens("old")).await;
            assert!(matches!(&r, Err(AppError::Auth(m)) if m.contains("AADSTS50078")));
        }
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert!(state.sign_in_refused(a));

        state.remember_tokens(a, tokens("new")).await;
        assert!(!state.sign_in_refused(a));
        assert!(state.refresh(a, &cfg, &tokens("new")).await.is_err());
        assert_eq!(asked.load(Ordering::SeqCst), 2, "a new sign-in gets its own answer");
    }
}

#[cfg(test)]
mod sync_queue_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    #[tokio::test]
    async fn everyone_who_asks_during_a_sync_shares_the_next() {
        let (q, runs) = (SyncQueue::new(), AtomicUsize::new(0));
        let sync = || q.run(async {
            runs.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(20)).await;
            Ok(())
        });
        // The first is running when the others ask, so it may have missed what they're after.
        let (a, b, c, d) = tokio::join!(sync(), sync(), sync(), sync());
        assert!([a, b, c, d].iter().all(|r| r.is_ok()));
        assert_eq!(runs.load(Ordering::SeqCst), 2);
        sync().await.unwrap();
        assert_eq!(runs.load(Ordering::SeqCst), 3, "asked for later, it's a new one");
    }

    #[tokio::test]
    async fn a_sync_that_didnt_finish_does_for_nobody() {
        let (q, runs) = (SyncQueue::new(), AtomicUsize::new(0));
        let good = || q.run(async {
            runs.fetch_add(1, Ordering::SeqCst);
            tokio::task::yield_now().await;
            Ok(())
        });
        let bad = q.run(async { Err(AppError::Other("the database is busy".into())) });
        let (first, failed, after) = tokio::join!(good(), bad, good());
        assert!(first.is_ok() && failed.is_err() && after.is_ok());
        assert_eq!(runs.load(Ordering::SeqCst), 2);
        // Stopped halfway, as Android does to a background run.
        let cut = tokio::time::timeout(Duration::from_millis(5), q.run(std::future::pending()));
        let (cut, after) = tokio::join!(cut, good());
        assert!(cut.is_err() && after.is_ok());
        assert_eq!(runs.load(Ordering::SeqCst), 3);
    }
}
