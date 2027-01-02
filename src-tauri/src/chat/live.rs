//! What arrives by itself, whichever service it's from: how that's going per account, telling
//! the window, and notifications. Listening is each service's own (teams/live.rs).

use std::collections::HashMap;

use serde::Serialize;
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager, State};

use super::model::Chat;
use super::now;
use super::provider::{AccountId, Provider};
use crate::error::Result;
use crate::notify::{self, Toast};
use crate::state::AppState;

/// Chats changed: `{accountId, chats, changed}`, the second being the chats whose messages did.
pub const EVENT_LIVE: &str = "chat-live";

/// Which accounts there are has changed.
const EVENT_ACCOUNTS: &str = "chat-accounts";

/// `{accountId, state, detail}`.
const EVENT_STATUS: &str = "chat-live-status";

/// A notification was clicked: `chat_wanted` says which account it was about.
#[cfg(desktop)]
const EVENT_WANTED: &str = "chat-wanted";

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    /// Nothing arrives by itself (Teams without a sync server).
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
    pub state: Phase,
    pub detail: Option<String>,
}

pub type Statuses = std::sync::Mutex<HashMap<AccountId, Status>>;

/// How it's going for an account.
pub fn status(state: &AppState, account_id: AccountId) -> Status {
    state.chat_live.lock().unwrap_or_else(|e| e.into_inner()).get(&account_id).cloned().unwrap_or_default()
}

pub fn set_status(app: &AppHandle, account_id: AccountId, phase: Phase, detail: Option<String>) {
    let new = Status { state: phase, detail };
    let state = app.state::<AppState>();
    let mut all = state.chat_live.lock().unwrap_or_else(|e| e.into_inner());
    let old = all.get(&account_id);
    // Leaving is final until the account is off.
    if old == Some(&new) || (old.is_some_and(|o| o.state == Phase::Leaving) && phase != Phase::Off) {
        return;
    }
    let _ = app.emit(EVENT_STATUS, json!({ "accountId": account_id, "state": new.state, "detail": new.detail }));
    if phase == Phase::Off { all.remove(&account_id) } else { all.insert(account_id, new) };
}

/// The accounts of one service that are listened to, or have a problem.
pub fn followed(state: &AppState, provider: Provider) -> Vec<AccountId> {
    state.chat_live.lock().unwrap_or_else(|e| e.into_inner()).keys().filter(|a| a.provider == provider).copied().collect()
}

/// Shows the window chats as they are now, and says which had their messages change.
pub fn tell_window(app: &AppHandle, account_id: AccountId, chats: Vec<Chat>, changed: &[String]) {
    let _ = app.emit(EVENT_LIVE, json!({ "accountId": account_id, "chats": chats, "changed": changed }));
}

/// An account was added or signed out: the window looks at which there are.
pub fn accounts_changed(app: &AppHandle) {
    let _ = app.emit(EVENT_ACCOUNTS, ());
}

/// Whether an account's messages arrive by themselves. Local: no network.
#[tauri::command]
pub async fn chat_live(state: State<'_, AppState>, account_id: AccountId) -> Result<Status> {
    Ok(status(&state, account_id))
}

/// The account a clicked notification was about, until the window has taken it.
static WANTED: std::sync::Mutex<Option<AccountId>> = std::sync::Mutex::new(None);

/// The window is about to come up over a notification: at this account.
#[cfg(desktop)]
pub fn want(app: &AppHandle, account_id: Option<AccountId>) {
    *WANTED.lock().unwrap_or_else(|e| e.into_inner()) = account_id;
    let _ = app.emit(EVENT_WANTED, ());
}

/// The account a notification was clicked for since the last call, if there was one.
#[tauri::command]
pub async fn chat_wanted() -> Result<Option<AccountId>> {
    Ok(WANTED.lock().unwrap_or_else(|e| e.into_inner()).take())
}

/// A message an agent wrote, for the user to finish in the chat's text box.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Handed {
    pub account_id: AccountId,
    pub chat_id: String,
    pub text: String,
    pub quote: Option<super::model::Quote>,
}

/// Until the window has taken them.
static HANDED: std::sync::Mutex<Vec<Handed>> = std::sync::Mutex::new(Vec::new());

/// `chat_handed` has something.
#[cfg(desktop)]
const EVENT_HANDED: &str = "chat-handed";

#[cfg(desktop)]
pub fn hand(core: &crate::context::Core, message: Handed) {
    HANDED.lock().unwrap_or_else(|e| e.into_inner()).push(message);
    let _ = core.emit(EVENT_HANDED, ());
}

/// What was handed over since the last call.
#[tauri::command]
pub async fn chat_handed() -> Result<Vec<Handed>> {
    Ok(std::mem::take(&mut *HANDED.lock().unwrap_or_else(|e| e.into_inner())))
}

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

/// Notifies about what somebody wrote since the last time, and since `since`.
pub fn announce(app: &AppHandle, account_id: AccountId, acct: &str, since: i64) {
    match app.state::<AppState>().chats.tell(acct, since) {
        Ok(chats) => toast(app, toasts_for(&chats, account_id)),
        Err(e) => log::error!("chat notifications: {e}"),
    }
}

/// Up to three chats get a toast each; more become one summary.
fn toasts_for(chats: &[Chat], account_id: AccountId) -> Vec<Toast> {
    let who = |c: &Chat| c.preview_from.clone().unwrap_or_else(|| "Someone".into());
    if chats.len() > 3 {
        let names: Vec<&str> = chats.iter().take(3).map(|c| c.title.as_str()).collect();
        return vec![Toast::chat(format!("New messages in {} chats", chats.len()), format!("{} and {} more", names.join(", "), chats.len() - 3), Some(account_id))];
    }
    let one = |c: &Chat| {
        let title = if c.kind == "oneOnOne" { c.title.clone() } else { format!("{} in {}", who(c), c.title) };
        Toast::chat(title, c.preview.chars().take(120).collect(), Some(account_id))
    };
    chats.iter().map(one).collect()
}

/// Something about the connection that the user should know.
#[cfg(desktop)]
pub fn mention(app: &AppHandle, title: String, body: String) {
    toast(app, vec![Toast::chat(title, body, None)]);
}

fn reminders_for(chats: &[(Option<AccountId>, Chat)]) -> Vec<Toast> {
    chats.iter().map(|(account, c)| Toast::chat(format!("Reminder: {}", c.title), "Back in your chat inbox".into(), *account)).collect()
}

/// Reminds about the snoozed chats whose time has come. Local, and cheap: run every second
/// (lib.rs). The window brings them back by itself.
pub fn wake_snoozes(app: &AppHandle) {
    match app.state::<AppState>().chats.woken(now()) {
        Ok(chats) if chats.is_empty() => {}
        Ok(chats) => {
            let state = app.state::<AppState>();
            let whose: Vec<_> = chats.into_iter().map(|(acct, c)| (AccountId::by_key(&state, &acct), c)).collect();
            toast(app, reminders_for(&whose));
        }
        Err(e) => log::error!("waking snoozed chats: {e}"),
    }
}

/// Turns notifications for one chat off or on. Only here: Teams, for one, doesn't let apps see its own.
#[tauri::command]
pub async fn chat_mute(state: State<'_, AppState>, account_id: AccountId, chat_id: String, muted: bool) -> Result<()> {
    let (acct, chat_id) = super::here(&state, account_id, &chat_id)?;
    state.chats.set_muted(&acct, &chat_id, muted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_toast_says_who_and_where_and_many_become_one() {
        let chat = |kind: &str, title: &str| Chat {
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
        let teams = AccountId::teams(3);
        let opens = |title: &str, body: &str| (title.to_string(), body.to_string(), Some(notify::Target::Chat(Some(teams))));
        let two = [chat("oneOnOne", "Sam Carter"), chat("group", "Launch crew")];
        assert_eq!(all(toasts_for(&two, teams)), [opens("Sam Carter", "Lunch?"), opens("Sam Carter in Launch crew", "Lunch?")]);
        assert_eq!(all(reminders_for(&[(Some(teams), two[0].clone())])), [opens("Reminder: Sam Carter", "Back in your chat inbox")]);
        let many = toasts_for(&["A", "B", "C", "D", "E"].map(|n| chat("group", n)), teams);
        assert_eq!(all(many), [opens("New messages in 5 chats", "A, B, C and 2 more")]);
    }
}
