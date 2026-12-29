//! Messages as they arrive, for people whose settings sync runs on their own server
//! (docs/CHAT.md → Live messages).
//!
//! Microsoft reports changes only to a public address, which the sync server has: a hook.
//! PeetMail subscribes each connected account's chats to one and keeps the subscription
//! going; the server passes on which chat changed, and PeetMail fetches it. Nothing here asks
//! Teams whether something changed without having been told so, or having missed being told.
//!
//! What the server said counts as heard only once it's dealt with. A connection that drops
//! halfway starts again from there.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use reqwest::Method;
use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{mpsc, Notify};
use tokio::task::JoinSet;

use super::{acct_of, download, get, keep, list_pages, me, now, url, Me, AHEAD, CHATS_QUERY, SENDING};
use crate::error::{AppError, Result};
use crate::graph;
use crate::mail::graph_call;
use crate::notify::{self, Toast};
use crate::state::AppState;
use crate::sync::client::{Client, LiveEvent};
use crate::sync::engine::{self, Joined};

/// Chats changed: `{accountId, chats, changed}`, the second being the chats whose messages did.
const EVENT_LIVE: &str = "chat-live";
/// `{accountId, state, detail}`.
const EVENT_STATUS: &str = "chat-live-status";

/// Graph takes three days at most for chats.
const LIFE_MS: i64 = (3 * 24 * 60 - 10) * 60_000;
/// The server says something every 25 seconds.
const SILENCE: Duration = Duration::from_secs(70);
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(300);
/// Until a server that's too old, or a subscription Teams refused, is tried again.
const REFUSED_WAIT: Duration = Duration::from_secs(3600);
/// Timers stand still while the PC sleeps, so the clock is looked at now and then.
const LOOK_AT_CLOCK: Duration = Duration::from_secs(600);
/// Teams can be a moment behind its own announcement.
const NOT_YET: Duration = Duration::from_millis(1500);
/// Failures in a row before it's worth mentioning.
const PATIENCE: u32 = 3;

static WAKE: Notify = Notify::const_new();

/// Accounts, or settings sync, changed: start over.
pub fn wake() {
    WAKE.notify_one();
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    /// No sync server, so nothing arrives by itself.
    #[default]
    Off,
    Connecting,
    Live,
    /// `detail` says what's wrong.
    Problem,
    /// Being signed out: its subscription mustn't be made again.
    Leaving,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Status {
    state: Phase,
    detail: Option<String>,
}

pub type Statuses = std::sync::Mutex<HashMap<i64, Status>>;

fn status(state: &AppState, account_id: i64) -> Status {
    state.chat_live.lock().unwrap_or_else(|e| e.into_inner()).get(&account_id).cloned().unwrap_or_default()
}

fn set_status(app: &AppHandle, account_id: i64, phase: Phase, detail: Option<String>) {
    let new = Status { state: phase, detail };
    let state = app.state::<AppState>();
    let mut all = state.chat_live.lock().unwrap_or_else(|e| e.into_inner());
    let old = all.get(&account_id);
    // Leaving is final: `listen` forgets the account once it's gone.
    if old == Some(&new) || (old.is_some_and(|o| o.state == Phase::Leaving) && phase != Phase::Off) {
        return;
    }
    let _ = app.emit(EVENT_STATUS, json!({ "accountId": account_id, "state": new.state, "detail": new.detail }));
    if phase == Phase::Off { all.remove(&account_id) } else { all.insert(account_id, new) };
}

/// Whether an account's messages arrive by themselves. Local: no network.
#[tauri::command]
pub async fn chat_live(state: State<'_, AppState>, account_id: i64) -> Result<Status> {
    Ok(status(&state, account_id))
}

/// Where the stream was left, on which device's sign-in.
#[derive(Default)]
struct Place {
    device: String,
    id: Option<String>,
    /// It has been live since the last failure.
    live: bool,
}

enum Ended {
    /// Nothing to listen for until something changes here.
    Idle,
    ServerTooOld,
    Dropped(AppError),
}

pub fn start(app: &AppHandle) {
    // There's no chat on phones yet.
    if cfg!(mobile) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // Let startup's own work go first.
        tokio::time::sleep(Duration::from_secs(3)).await;
        let mut place = Place::default();
        // What arrived while PeetMail was closed isn't announced.
        let since = now();
        let mut failures = 0;
        loop {
            let ended = tokio::select! {
                ended = session(&app, &mut place, since) => ended,
                _ = WAKE.notified() => {
                    failures = 0;
                    continue;
                }
            };
            let wait = match ended {
                Ended::Idle => {
                    WAKE.notified().await;
                    continue;
                }
                Ended::ServerTooOld => {
                    everyone(&app, Phase::Problem, Some("Your sync server is too old to pass on messages. Ask whoever runs it to update it."));
                    REFUSED_WAIT
                }
                Ended::Dropped(e) => {
                    failures = if std::mem::take(&mut place.live) { 1 } else { failures + 1 };
                    log::warn!("live chat: {}", crate::scrub::scrub(&e.to_string()));
                    if failures >= PATIENCE {
                        everyone(&app, Phase::Problem, Some(&e.to_string()));
                    } else {
                        everyone(&app, Phase::Connecting, None);
                    }
                    FIRST_WAIT.saturating_mul(1 << (failures - 1).min(10)).min(LONGEST_WAIT)
                }
            };
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = WAKE.notified() => failures = 0,
            }
        }
    });
}

fn everyone(app: &AppHandle, phase: Phase, detail: Option<&str>) {
    let ids: Vec<i64> = app.state::<AppState>().chat_live.lock().unwrap_or_else(|e| e.into_inner()).keys().copied().collect();
    for id in ids {
        set_status(app, id, phase, detail.map(String::from));
    }
}

/// An account whose chats are listened to.
struct Watched {
    account_id: i64,
    me: Me,
    /// The hook's name: the same on all my devices, and nothing the server can read.
    hook: String,
    /// When its subscription is next looked at, and whether it's renewed regardless.
    tend_at: i64,
    renew: bool,
    /// Something may have been missed.
    behind: bool,
    refusals: u32,
}

fn hook_name(j: &Joined, me: &Me) -> String {
    j.key.item_id(&format!("hook:chat:{}", me.id))
}

/// Listens until the connection drops.
async fn session(app: &AppHandle, place: &mut Place, since: i64) -> Ended {
    match listen(app, place, since).await {
        Ok(ended) => ended,
        Err(e) => Ended::Dropped(e),
    }
}

async fn listen(app: &AppHandle, place: &mut Place, since: i64) -> Result<Ended> {
    let state = app.state::<AppState>();
    let joined = state.db.with(|c| engine::joined(c))?;
    let accounts: Vec<i64> = if joined.is_some() { super::connected(&state).await? } else { vec![] };
    let gone: Vec<i64> = state.chat_live.lock().unwrap_or_else(|e| e.into_inner()).keys().filter(|id| !accounts.contains(id)).copied().collect();
    for id in gone {
        set_status(app, id, Phase::Off, None);
    }
    let Some(j) = joined.filter(|_| !accounts.is_empty()) else { return Ok(Ended::Idle) };
    for &id in &accounts {
        // One with a problem keeps saying so until that's solved.
        if status(&state, id).state != Phase::Problem {
            set_status(app, id, Phase::Connecting, None);
        }
    }

    let api = j.client(&state.http);
    if !api.health().await?.has_live() {
        return Ok(Ended::ServerTooOld);
    }
    let mut watched = Vec::new();
    for account_id in accounts {
        match me(&state, account_id).await {
            Ok(me) => watched.push(Watched { account_id, hook: hook_name(&j, &me), me, tend_at: 0, renew: false, behind: false, refusals: 0 }),
            Err(e) if passing(&e) => return Err(e),
            Err(e) => set_status(app, account_id, Phase::Problem, Some(e.to_string())),
        }
    }
    let device = format!("{} {}", j.server, j.device_id);
    if place.device != device {
        *place = Place { device, ..Default::default() };
    }
    let stream = api.listen(place.id.as_deref()).await?;
    let (tx, rx) = mpsc::unbounded_channel();
    let ended = tokio::select! {
        e = read(stream, tx) => e,
        e = work(app, &api, &j, watched, rx, place, since) => e,
    };
    Ok(Ended::Dropped(ended))
}

type Said = (Option<String>, LiveEvent);

/// One server-sent event. None for a comment, or something a newer server says.
fn parse_event(frame: &str) -> Option<Said> {
    let field = |name: &str| frame.lines().find_map(|l| l.strip_prefix(name)).map(str::trim);
    let event = serde_json::from_str(field("data:")?).ok()?;
    Some((field("id:").map(String::from), event))
}

/// Passes on what the server says. Returns why it stopped.
async fn read(mut stream: reqwest::Response, tx: mpsc::UnboundedSender<Said>) -> AppError {
    let mut buf = Vec::new();
    loop {
        match tokio::time::timeout(SILENCE, stream.chunk()).await {
            Err(_) => return AppError::Other("the sync server went quiet".into()),
            Ok(Err(e)) => return e.without_url().into(),
            Ok(Ok(None)) => return AppError::Other("the sync server closed the connection".into()),
            Ok(Ok(Some(bytes))) => buf.extend_from_slice(&bytes),
        }
        while let Some(end) = buf.windows(2).position(|w| w == b"\n\n") {
            let frame: Vec<u8> = buf.drain(..end + 2).collect();
            if let Some(said) = parse_event(&String::from_utf8_lossy(&frame)) {
                let _ = tx.send(said);
            }
        }
    }
}

/// The chat and message in Graph's name for a change: `chats('19:…')/messages('179…')`.
fn changed(resource: &str) -> Option<(String, String)> {
    static NAME: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)chats\('([^']+)'\)/messages\('([^']+)'\)").expect("a regex"));
    let m = NAME.captures(resource)?;
    Some((m[1].to_string(), m[2].to_string()))
}

/// Acts on what `read` passes on, and keeps the subscriptions going. Returns when something
/// goes wrong that a new connection may put right.
async fn work(app: &AppHandle, api: &Client<'_>, j: &Joined, mut watched: Vec<Watched>, mut rx: mpsc::UnboundedReceiver<Said>, place: &mut Place, since: i64) -> AppError {
    let state = app.state::<AppState>();
    let mut ready = false;
    let mut heard = None;
    // Per account, the chats that changed.
    let mut chats: HashMap<i64, BTreeMap<String, Changes>> = HashMap::new();
    loop {
        let due = watched.iter().map(|w| w.tend_at).min().unwrap_or(i64::MAX);
        let mut said = Vec::new();
        if ready {
            let wait = Duration::from_millis(due.saturating_sub(now()).max(0) as u64).min(LOOK_AT_CLOCK);
            tokio::select! {
                s = rx.recv() => said.extend(s),
                _ = tokio::time::sleep(wait) => {}
            }
        } else {
            said.extend(rx.recv().await);
        }
        // A burst is dealt with in one go.
        while let Ok(s) = rx.try_recv() {
            said.push(s);
        }

        for (id, event) in said {
            heard = id.or(heard);
            match event {
                LiveEvent::Gap => watched.iter_mut().for_each(|w| w.behind = true),
                LiveEvent::Ready => ready = true,
                LiveEvent::Renew { hook } => {
                    for w in watched.iter_mut().filter(|w| w.hook == hook) {
                        (w.tend_at, w.renew) = (0, true);
                        // Said while we were away: Microsoft has been holding changes back since.
                        w.behind |= !ready;
                    }
                }
                LiveEvent::Change { hook, change_type, resource } => {
                    let (Some(w), Some((chat, message))) = (watched.iter().find(|w| w.hook == hook), changed(&resource)) else { continue };
                    let c = chats.entry(w.account_id).or_default().entry(chat).or_default();
                    if change_type == "created" { c.new.push(message) } else { c.other = true }
                }
                LiveEvent::Unknown => {}
            }
        }
        // The rest of what was missed is on its way.
        if !ready {
            continue;
        }

        // One being signed out isn't subscribed again, or asked about.
        watched.retain(|w| status(&state, w.account_id).state != Phase::Leaving);
        for w in &mut watched {
            let changes = chats.remove(&w.account_id).unwrap_or_default();
            if w.tend_at <= now() {
                let hook = match api.hook(&w.hook).await {
                    Ok(hook) => hook,
                    Err(e) => return e.into(),
                };
                match tend(&state, &hook_url(j, &hook.id), &hook.secret, w).await {
                    Ok(made) => {
                        w.behind |= made;
                        w.refusals = 0;
                        set_status(app, w.account_id, Phase::Live, None);
                    }
                    Err(e) if passing(&e) => return e,
                    Err(e) => {
                        log::warn!("live chat: subscribing: {}", crate::scrub::scrub(&e.to_string()));
                        w.refusals += 1;
                        w.tend_at = now() + (REFUSED_WAIT / 60).saturating_mul(1 << w.refusals.min(10)).min(REFUSED_WAIT).as_millis() as i64;
                        // An AppError blames "the mail server", which this isn't.
                        let why = match &e {
                            AppError::Graph { status, message } => format!("{} ({status})", message.trim_end_matches('.')),
                            e => e.to_string(),
                        };
                        set_status(app, w.account_id, Phase::Problem, Some(format!("Teams won't tell PeetMail about new messages: {why}")));
                    }
                }
            }
            let done = if w.behind || changes.len() > AHEAD { catch_up(app, w).await } else { take(app, w, changes).await };
            match done {
                Ok(()) => w.behind = false,
                Err(e) if passing(&e) => return e,
                // Asking again won't change it.
                Err(e) => {
                    log::warn!("live chat: fetching what changed: {}", crate::scrub::scrub(&e.to_string()));
                    w.behind = false;
                }
            }
            announce(app, &w.me, since);
        }
        place.id = heard.take().or(place.id.take());
        place.live = true;
    }
}

/// Worth another try as it is: the network, or Microsoft having a bad moment.
fn passing(e: &AppError) -> bool {
    match e {
        AppError::Http(_) => true,
        AppError::Graph { status, .. } => *status == 429 || *status >= 500,
        _ => false,
    }
}

// ---------- subscriptions ----------

fn hook_url(j: &Joined, id: &str) -> String {
    format!("{}/v1/hooks/{id}", j.server.as_str().trim_end_matches('/'))
}

/// This account's subscriptions that PeetMail made.
async fn subscriptions(state: &AppState, account_id: i64) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    let mut next = Some(url(&["subscriptions"])?.to_string());
    while let Some(link) = next.take() {
        let v = get(state, account_id, &link).await?;
        out.extend(v["value"].as_array().into_iter().flatten().cloned());
        next = v["@odata.nextLink"].as_str().map(super::next_page).transpose()?;
    }
    Ok(out)
}

fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).unwrap_or_default().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Makes sure the account's chats are subscribed to, for at least half as long as they can
/// be. True when they weren't until now.
async fn tend(state: &AppState, to: &str, secret: &str, w: &mut Watched) -> Result<bool> {
    let have = subscriptions(state, w.account_id).await?;
    let mut made = true;
    if let Some(s) = have.iter().find(|s| s["notificationUrl"] == to) {
        let until = s["expirationDateTime"].as_str().and_then(super::parse::millis).unwrap_or(0);
        // Another of my devices may have just seen to it.
        if !w.renew && until - now() > LIFE_MS / 2 {
            w.tend_at = until - LIFE_MS / 2;
            return Ok(false);
        }
        let id = s["id"].as_str().unwrap_or_default();
        match graph_call(state, w.account_id, Method::PATCH, url(&["subscriptions", id])?.as_str(), Some(&json!({ "expirationDateTime": iso(now() + LIFE_MS) })), &[]).await {
            Ok(_) => made = false,
            // It ran out meanwhile.
            Err(AppError::Graph { status: 404, .. }) => {}
            Err(e) => return Err(e),
        }
    }
    if made {
        let body = json!({
            "changeType": "created,updated,deleted",
            "resource": format!("/users/{}/chats/getAllMessages", w.me.id),
            "notificationUrl": to,
            // Without one Graph takes an hour at most.
            "lifecycleNotificationUrl": to,
            "clientState": secret,
            "expirationDateTime": iso(now() + LIFE_MS),
        });
        let at = url(&["subscriptions"])?;
        let create = || graph_call(state, w.account_id, Method::POST, at.as_str(), Some(&body), &[]);
        match create().await {
            // One to a server used before, or a hook given up since. There can be only one.
            Err(AppError::Graph { status: 409, .. }) => {
                for s in have.iter().filter(|s| s["notificationUrl"] != to && s["resource"].as_str().is_some_and(|r| r.to_lowercase().contains("chats/getallmessages"))) {
                    unsubscribe(state, w.account_id, s).await?;
                }
                create().await?;
            }
            other => {
                other?;
            }
        }
    }
    w.renew = false;
    w.tend_at = now() + LIFE_MS / 2;
    Ok(made)
}

async fn unsubscribe(state: &AppState, account_id: i64, s: &Value) -> Result<()> {
    let id = s["id"].as_str().unwrap_or_default();
    match graph_call(state, account_id, Method::DELETE, url(&["subscriptions", id])?.as_str(), None, &[]).await {
        Ok(_) | Err(AppError::Graph { status: 404, .. }) => Ok(()),
        Err(e) => Err(e),
    }
}

/// An account is about to be signed out here, or settings sync turned off: Microsoft stops
/// calling the server about it. My other devices hear of it and subscribe again. Best effort,
/// and brief: without it the subscription runs out by itself in three days.
pub async fn leave(state: &AppState, account_id: i64) {
    if status(state, account_id).state == Phase::Off {
        return;
    }
    state.chat_live.lock().unwrap_or_else(|e| e.into_inner()).insert(account_id, Status { state: Phase::Leaving, detail: None });
    let stop = async {
        let Some(j) = state.db.with(|c| engine::joined(c))? else { return Ok(()) };
        let api = j.client(&state.http);
        let hook = api.hook(&hook_name(&j, &me(state, account_id).await?)).await?;
        let to = hook_url(&j, &hook.id);
        for s in subscriptions(state, account_id).await?.iter().filter(|s| s["notificationUrl"] == to.as_str()) {
            unsubscribe(state, account_id, s).await?;
        }
        api.remove_hook(&hook.id).await?;
        Ok::<_, AppError>(())
    };
    match tokio::time::timeout(Duration::from_secs(5), stop).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => log::warn!("live chat: ending a subscription: {}", crate::scrub::scrub(&e.to_string())),
        Err(_) => log::warn!("live chat: ending a subscription took too long"),
    }
}

/// `leave` for every account: settings sync is being turned off.
pub async fn leave_all(state: &AppState) {
    let ids: Vec<i64> = state.chat_live.lock().unwrap_or_else(|e| e.into_inner()).keys().copied().collect();
    for id in ids {
        leave(state, id).await;
    }
}

// ---------- what changed ----------

/// What happened in one chat.
#[derive(Default)]
struct Changes {
    /// Messages said to be new.
    new: Vec<String>,
    /// Something was edited, deleted or reacted to.
    other: bool,
}

fn tell_window(app: &AppHandle, w: &Watched, listed: Vec<super::Chat>, changed: &[String]) {
    let _ = app.emit(EVENT_LIVE, json!({ "accountId": w.account_id, "chats": listed, "changed": changed }));
}

/// Fetches the chats that changed.
async fn take(app: &AppHandle, w: &Watched, mut chats: BTreeMap<String, Changes>) -> Result<()> {
    let state = app.state::<AppState>();
    // One I'm sending from here is announced too. Teams' answer to the send brings it in.
    if !chats.is_empty() {
        let _ = tokio::time::timeout(Duration::from_secs(5), SENDING.lock()).await;
    }
    let mut known = Vec::new();
    for (chat, c) in &chats {
        if !c.other && state.chats.missing(&w.me.acct, chat, &c.new)?.is_empty() {
            known.push(chat.clone());
        }
    }
    known.iter().for_each(|c| drop(chats.remove(c)));
    if chats.is_empty() {
        return Ok(());
    }

    let mut fetching = JoinSet::new();
    for chat in chats.keys().cloned() {
        let (app, me, account_id) = (app.clone(), w.me.clone(), w.account_id);
        fetching.spawn(async move {
            let got = download(&app.state::<AppState>(), account_id, &me, &chat).await;
            (chat, got)
        });
    }
    // The chats with new messages are on top of the list, with who's in them and what's read.
    let top = format!("{}/me/chats?{CHATS_QUERY}&$top={}", graph::base(), (chats.len() * 2 + 3).min(25));
    list_pages(&state, w.account_id, &w.me, top.clone(), |_| true).await?;
    let mut changed = Vec::new();
    while let Some(done) = fetching.join_next().await {
        let (chat, got) = done.map_err(|e| AppError::Other(e.to_string()))?;
        match got {
            Ok(got) => keep(&state, &w.me, &chat, got)?,
            Err(e) if passing(&e) => return Err(e),
            // One chat I was just taken out of, say, mustn't hold up the others.
            Err(e) => {
                log::warn!("live chat: fetching a chat: {}", crate::scrub::scrub(&e.to_string()));
                continue;
            }
        }
        changed.push(chat);
    }
    let mut late = Vec::new();
    for chat in &changed {
        if !state.chats.missing(&w.me.acct, chat, &chats[chat].new)?.is_empty() || state.chats.list_is_behind(&w.me.acct, chat)? {
            late.push(chat);
        }
    }
    if !late.is_empty() {
        tokio::time::sleep(NOT_YET).await;
        list_pages(&state, w.account_id, &w.me, top, |_| true).await?;
        for chat in late {
            super::fetch(&state, w.account_id, &w.me, chat).await?;
        }
    }
    let mut rows = Vec::new();
    for chat in &changed {
        rows.extend(state.chats.chat(&w.me.acct, chat)?);
    }
    tell_window(app, w, rows, &changed);
    Ok(())
}

/// Something may have been missed: the whole list, and whatever is new in the inbox.
async fn catch_up(app: &AppHandle, w: &Watched) -> Result<()> {
    let state = app.state::<AppState>();
    super::refresh_list(&state, w.account_id, &w.me).await?;
    tell_window(app, w, state.chats.chats(&w.me.acct)?, &[]);
    for chat in state.chats.stale(&w.me.acct, AHEAD)? {
        match super::fetch(&state, w.account_id, &w.me, &chat).await {
            Ok(()) => tell_window(app, w, state.chats.chat(&w.me.acct, &chat)?.into_iter().collect(), &[chat]),
            Err(e) if passing(&e) => return Err(e),
            Err(e) => log::warn!("live chat: fetching a chat: {}", crate::scrub::scrub(&e.to_string())),
        }
    }
    Ok(())
}

// ---------- notifications ----------

/// True when the user is looking at the chat window: its list says it all.
fn in_front(app: &AppHandle) -> bool {
    app.get_webview_window("chat").is_some_and(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false))
}

/// Shows toasts, unless they're turned off or the chat window is in front.
fn toast(app: &AppHandle, toasts: Vec<Toast>) {
    let on = app.state::<AppState>().preferences().map(|p| p.notify_chat).unwrap_or(true);
    if on && !in_front(app) {
        notify::deliver(app, toasts);
    }
}

fn announce(app: &AppHandle, me: &Me, since: i64) {
    match app.state::<AppState>().chats.tell(&me.acct, since) {
        Ok(chats) => toast(app, toasts_for(&chats)),
        Err(e) => log::error!("chat notifications: {e}"),
    }
}

/// Up to three chats get a toast each; more become one summary.
fn toasts_for(chats: &[super::Chat]) -> Vec<Toast> {
    let who = |c: &super::Chat| c.preview_from.clone().unwrap_or_else(|| "Someone".into());
    if chats.len() > 3 {
        let names: Vec<&str> = chats.iter().take(3).map(|c| c.title.as_str()).collect();
        return vec![Toast::chat(format!("New messages in {} chats", chats.len()), format!("{} and {} more", names.join(", "), chats.len() - 3))];
    }
    let one = |c: &super::Chat| {
        let title = if c.kind == "oneOnOne" { c.title.clone() } else { format!("{} in {}", who(c), c.title) };
        Toast::chat(title, c.preview.chars().take(120).collect())
    };
    chats.iter().map(one).collect()
}

fn reminders_for(chats: &[super::Chat]) -> Vec<Toast> {
    chats.iter().map(|c| Toast::chat(format!("Reminder: {}", c.title), "Back in your chat inbox".into())).collect()
}

/// Reminds about the snoozed chats whose time has come. Local, and cheap: run every second
/// (lib.rs). The window brings them back by itself.
pub fn wake_snoozes(app: &AppHandle) {
    match app.state::<AppState>().chats.woken(now()) {
        Ok(chats) if chats.is_empty() => {}
        Ok(chats) => toast(app, reminders_for(&chats)),
        Err(e) => log::error!("waking snoozed chats: {e}"),
    }
}

/// Turns notifications for one chat off or on. Only here: Teams doesn't let apps see its own.
#[tauri::command]
pub async fn chat_mute(state: State<'_, AppState>, account_id: i64, chat_id: String, muted: bool) -> Result<()> {
    state.chats.set_muted(&acct_of(&state, account_id)?, &chat_id, muted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_read_with_their_ids_and_comments_skipped() {
        let (id, e) = parse_event("id: a1-7\ndata: {\"type\":\"renew\",\"hook\":\"h\"}\n\n").unwrap();
        assert_eq!((id.as_deref(), e), (Some("a1-7"), LiveEvent::Renew { hook: "h".into() }));
        assert_eq!(parse_event("data: {\"type\":\"gap\"}\n\n").unwrap(), (None, LiveEvent::Gap));
        assert!(parse_event(":\n\n").is_none());
        // From a newer server: nothing to do, but it has been heard.
        assert_eq!(parse_event("id: a1-8\ndata: {\"type\":\"typing\",\"who\":\"Sam\"}\n\n").unwrap(), (Some("a1-8".into()), LiveEvent::Unknown));
    }

    #[test]
    fn a_change_names_its_chat_and_message() {
        assert_eq!(changed("chats('19:sam@unq.gbl.spaces')/messages('1796083200000')"), Some(("19:sam@unq.gbl.spaces".into(), "1796083200000".into())));
        assert_eq!(changed("Users('u')/Chats('19:a@thread.v2')/Messages('5')"), Some(("19:a@thread.v2".into(), "5".into())));
        assert_eq!(changed("teams('t')/channels('c')/messages('5')"), None);
    }

    #[test]
    fn only_what_may_pass_is_tried_again() {
        let graph = |status| AppError::Graph { status, message: String::new() };
        assert!([429, 500, 503].map(graph).iter().all(passing));
        assert!(![400, 403, 404].map(graph).iter().any(passing));
    }

    #[test]
    fn a_toast_says_who_and_where_and_many_become_one() {
        let chat = |kind: &str, title: &str| super::super::Chat {
            id: title.into(),
            kind: kind.into(),
            title: title.into(),
            members: vec![],
            tenant_id: None,
            preview: "Lunch?".into(),
            preview_from: Some("Sam Carter".into()),
            preview_mine: false,
            preview_event: false,
            last_at: "2026-12-01T00:00:00Z".into(),
            unread: true,
            done: false,
            wake_at: None,
            read_at: None,
            muted: false,
            web_url: None,
        };
        // Each opens the chat window when it's clicked.
        let all = |t: Vec<Toast>| t.into_iter().map(|t| (t.title, t.body, t.open)).collect::<Vec<_>>();
        let opens = |title: &str, body: &str| (title.to_string(), body.to_string(), Some(notify::Target::Chat));
        let two = [chat("oneOnOne", "Sam Carter"), chat("group", "Launch crew")];
        assert_eq!(all(toasts_for(&two)), [opens("Sam Carter", "Lunch?"), opens("Sam Carter in Launch crew", "Lunch?")]);
        assert_eq!(all(reminders_for(&two[..1])), [opens("Reminder: Sam Carter", "Back in your chat inbox")]);
        let many = toasts_for(&["A", "B", "C", "D", "E"].map(|n| chat("group", n)));
        assert_eq!(all(many), [opens("New messages in 5 chats", "A, B, C and 2 more")]);
    }
}
