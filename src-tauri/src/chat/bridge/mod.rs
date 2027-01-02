//! The chat bridge (docs/CHAT-BRIDGE.md): a service on the user's own server that's the linked
//! device for all their PCs. It writes what arrives to a log on the sync server, which every PC
//! reads (engine.rs), and does what they ask for.
//!
//! To the rest of chat, an account that comes through it is like any other. Its session
//! (signal/link.rs) has a line to signal-helper, and doesn't mind that this is at the other end
//! instead (line.rs).

pub mod db;
mod engine;
mod line;

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

pub use engine::{connect, link, of, on, picture, refresh, start, wake};
pub use line::end;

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

fn show(app: &AppHandle, now: Shown) {
    let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    if shown.as_ref() != Some(&now) {
        let _ = app.emit(EVENT, &now);
        *shown = Some(now);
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

/// Gives up linking a phone.
pub fn cancel_link(id: i64) {
    tauri::async_runtime::spawn(engine::cancel_link(id));
}
