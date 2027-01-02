//! The chat bridge (docs/CHAT-BRIDGE.md): a service on the user's own server that's the linked
//! device for all their PCs. It writes what arrives to a log on the sync server, which every PC
//! reads (engine.rs), and does what they ask for.
//!
//! To the rest of chat, an account that comes through it is like any other. Its session
//! (signal/link.rs) has a line to signal-helper, and doesn't mind that this is at the other end
//! instead (line.rs). What Signal and WhatsApp each need is in service.rs.

pub mod db;
mod engine;
mod line;
mod service;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use engine::link;
pub use engine::older::{recount, Older};
pub use engine::{connect, of, on, picture, refresh, settling, start, wake};
pub use line::end;

use crate::chat::provider::{AccountId, Provider};
use crate::error::Result;
use crate::state::AppState;

/// `Shown`, whenever it changes.
const EVENT: &str = "chat-bridge";

/// How the bridge is, for Settings and for the dialog that links a phone.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    pub state: Phase,
    /// What's wrong.
    pub detail: Option<String>,
    /// One that's waiting for its bridge.
    pub code: Option<String>,
    /// There's a bridge that has been paired.
    pub paired: bool,
    /// The PC that unlocked it, its version, and when it started (milliseconds since 1970).
    pub unlocked_by: Option<String>,
    pub version: Option<String>,
    pub started_at: Option<i64>,
    /// The same on every PC that goes by the same keys.
    pub fingerprint: Option<String>,
    /// There are new keys that it hasn't heard of yet.
    pub replacing: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    /// There's no settings sync, or its server doesn't do this. `detail` says which.
    #[default]
    Off,
    Connecting,
    /// There's none yet.
    None,
    /// It isn't there.
    Away,
    On,
    Problem,
}

static SHOWN: std::sync::Mutex<Option<Shown>> = std::sync::Mutex::new(None);

fn shown() -> Shown {
    SHOWN.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
}

/// Starts linking a phone: to the bridge if there's one. None when this PC has to link it itself.
pub fn link_instead(app: &AppHandle, service: Provider) -> Result<Option<i64>> {
    if on() {
        return link(app, service).map(Some);
    }
    // One that this PC has read from before, and hasn't heard from since it started. Linking this PC
    // itself now would take a place of its own.
    let starting = SHOWN.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_none_or(|s| s.state == Phase::Connecting);
    if starting && app.state::<AppState>().chats.reads_logs()? {
        return Err(crate::error::AppError::Other("PeetMail is still connecting to your chat bridge. Try again in a moment.".into()));
    }
    Ok(None)
}

fn show(app: &AppHandle, now: Shown) {
    let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    if shown.as_ref() == Some(&now) {
        return;
    }
    let _ = app.emit(EVENT, &now);
    let other = shown.replace(now.clone()).is_some_and(|s| s.paired) != now.paired;
    drop(shown);
    if other {
        // An account that's linked to this PC itself can use it, or can't any more.
        crate::chat::live::accounts_changed(app);
    }
}

#[tauri::command]
pub async fn chat_bridge() -> Result<Shown> {
    Ok(shown())
}

/// Adds a bridge, or pairs the one there is again. Returns the code for it. `broken_into`: the one
/// there is isn't believed any more from here on.
#[tauri::command]
pub async fn chat_bridge_pair(app: AppHandle, broken_into: bool) -> Result<String> {
    engine::pair(&app, broken_into).await
}

/// The code won't be used.
#[tauri::command]
pub async fn chat_bridge_cancel(app: AppHandle) -> Result<()> {
    engine::cancel_pairing(&app).await
}

/// Removes the bridge with its logs: the messages PCs have stay there. Returns what the user still
/// has to do, if anything.
#[tauri::command]
pub async fn chat_bridge_remove(state: State<'_, AppState>) -> Result<Option<String>> {
    engine::remove(&state).await
}

/// Makes new chat keys, after losing a PC. The bridge gets them once it's there (`replacing`).
#[tauri::command]
pub async fn chat_bridge_replace() -> Result<()> {
    engine::replace().await
}

/// An account that this PC is linked to itself goes on through the bridge, with the messages it
/// has. False when the bridge has to be linked to that phone first: nothing has changed then.
#[tauri::command]
pub async fn chat_bridge_use(account_id: AccountId) -> Result<bool> {
    if account_id.provider == Provider::Teams {
        return Err(crate::error::AppError::Other("Teams doesn't need the chat bridge.".into()));
    }
    engine::take_over(account_id).await
}

/// What this PC could add for the others, or is adding.
#[tauri::command]
pub async fn chat_bridge_older() -> Result<Vec<Older>> {
    Ok(engine::older::shown())
}

/// `what`: "add" it, "stop" with what's been added so far, or "decline".
#[tauri::command]
pub async fn chat_bridge_older_do(account_id: AccountId, what: String) -> Result<()> {
    engine::older::act(account_id, &what).await
}

/// Gives up linking a phone.
pub fn cancel_link(id: i64) {
    tauri::async_runtime::spawn(engine::cancel_link(id));
}
