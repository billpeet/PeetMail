//! Coding agents on this PC using PeetMail, through `peetmail-cli` (docs/AGENT-ACCESS.md).
//! They ask over a local socket (socket.rs) for what's in `peetmail_cli::Request`, and only
//! about the accounts the user ticked for them (access.rs) under Settings → Agents (settings.rs).

mod access;
mod chats;
mod mail;
pub mod program;
pub mod settings;
mod socket;
mod text;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use peetmail_cli::client::Left;
use peetmail_cli::{Code, Failure, Request};
use serde_json::{json, Value};

use crate::context::Core;
use crate::error::{AppError, Result};
use crate::telemetry::{attr, count, Key};
use access::Access;

/// About how long an answer gets, in characters. Agents' shells cut off what's longer than some
/// 30,000, which leaves JSON that can't be read.
const ROOM: usize = 27_000;

/// How long this is in an answer.
fn length(part: &Value) -> usize {
    part.to_string().chars().count()
}

/// The start of a text that takes up no more than `most` in an answer, where a quote and a line
/// break are two characters each. Flags aren't cut in half.
fn start_of(text: &str, most: usize) -> &str {
    let mut room = most;
    for (i, c) in text.char_indices() {
        let takes = match c {
            '"' | '\\' | '\n' | '\t' | '\r' => 2,
            c if c.is_ascii_control() => 6,
            _ => 1,
        };
        if takes > room && !text::tag(c) {
            return &text[..i];
        }
        room = room.saturating_sub(takes);
    }
    text
}

/// Keeps the first ones, as many as fit (one at least). Whether any went.
fn fit(parts: &mut Vec<Value>) -> bool {
    let mut room = ROOM;
    let fits = parts.iter().take_while(|p| {
        room = room.saturating_sub(length(p));
        room > 0
    });
    let fits = fits.count().max(1);
    let over = parts.len() > fits;
    parts.truncate(fits);
    over
}

type Answered = std::result::Result<Value, Failure>;

impl From<AppError> for Failure {
    fn from(e: AppError) -> Self {
        Self::new(Code::Failed, e.to_string())
    }
}

/// Open sockets, by data folder (PeetMail has one; tests each have their own).
static OPEN: LazyLock<Mutex<HashMap<PathBuf, socket::Open>>> = LazyLock::new(Default::default);

/// Opens the socket or closes it, whichever the settings say. Closing ends every connection.
/// Called as PeetMail starts, whenever the setting changes, and when somebody looks at it.
pub fn refresh(core: &Core) -> Result<()> {
    let Some(data) = core.state().db.path().and_then(|p| p.parent()).map(PathBuf::from) else { return Ok(()) };
    let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    // Only now: it can have changed while this waited.
    let on = core.state().db.with(|c| Access::is_on(c))?;
    let left = Left { on, address: socket::address(&data), program: program() };
    // What an earlier run said stays when it ends, so it has to be set right as well.
    let said = Left::read(&data);
    if on == open.contains_key(&data) && (said.as_ref() == Some(&left) || (!on && said.is_none_or(|l| !l.on))) {
        return Ok(());
    }
    if !on {
        open.remove(&data);
        log::info!("agents: off");
    } else if !open.contains_key(&data) {
        // First, so that nobody is told of a socket that isn't there.
        open.insert(data.clone(), socket::Open::new(core.clone(), &left.address)?);
        log::info!("agents: listening");
    }
    if let Err(e) = left.write(&data) {
        // Nobody can find it.
        open.remove(&data);
        return Err(e.into());
    }
    Ok(())
}

/// PeetMail is starting.
pub fn start(core: &Core) {
    if let Err(e) = refresh(core) {
        log::error!("agents can't reach PeetMail: {e}");
    }
    // After an update the program has to be replaced too. Reading it takes a moment.
    let core = core.clone();
    std::thread::spawn(move || program::settle(core.state()));
}

/// An update is about to replace PeetMail, or that failed. An agent mustn't start PeetMail
/// meanwhile, when its file would be in use. The PeetMail that starts next says where it is again.
pub fn updating(core: &Core, now: bool) {
    UPDATING.store(now, Ordering::Relaxed);
    if let Err(e) = refresh(core) {
        log::warn!("agents: saying that PeetMail is being updated: {e}");
    }
}

static UPDATING: AtomicBool = AtomicBool::new(false);

/// PeetMail is quitting.
pub fn quit() {
    OPEN.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// What starts this PeetMail again. An AppImage runs from a folder that goes when it quits, and
/// a dev build does nothing without `pnpm tauri dev`.
fn program() -> Option<PathBuf> {
    if tauri::is_dev() { None } else { installed() }
}

fn installed() -> Option<PathBuf> {
    if UPDATING.load(Ordering::Relaxed) {
        return None;
    }
    std::env::var_os("APPIMAGE").filter(|_| cfg!(target_os = "linux")).map(PathBuf::from).or_else(|| std::env::current_exe().ok())
}

/// Does what an agent asks. The log and telemetry get the operation's name and how it went.
pub async fn answer(core: &Core, request: &Request) -> Answered {
    let started = Instant::now();
    let answered = checked(core, request).await;
    let outcome = match &answered {
        Ok(_) => "ok",
        Err(e) => match e.code {
            Code::Off => "off",
            Code::NotFound => "not_found",
            Code::TryAgain => "try_again",
            _ => "error",
        },
    };
    log::info!("agents: {} {outcome} in {} ms", request.name(), started.elapsed().as_millis());
    count("peetmail.agent.requests", 1, &[attr(Key::Op, request.name()), attr(Key::Outcome, outcome)]);
    answered.map(text::seen)
}

async fn checked(core: &Core, request: &Request) -> Answered {
    let allowed = || Access::load(core.state())?.ok_or_else(|| Failure::new(Code::Off, "Agent access was turned off in PeetMail."));
    let access = allowed()?;
    let answered = perform(core, &access, request).await;
    // Fetching a message's text can take a while, and the user can untick its account meanwhile.
    if allowed()? != access {
        return Err(Failure::new(Code::TryAgain, "The accounts agents may use have just changed. Ask again."));
    }
    answered
}

async fn perform(core: &Core, access: &Access, request: &Request) -> Answered {
    let state = core.state();
    match request {
        Request::Accounts => {
            let (mail, since) = mail::accounts(state, access)?;
            let mut all = json!({ "mail": mail, "chat": chats::accounts(state, access)?, "since": since });
            if access.is_empty() {
                all["note"] = "No accounts are ticked for agents in PeetMail, under Settings → Agents.".into();
            }
            Ok(all)
        }
        Request::Search(r) => mail::search(state, access, r).await,
        Request::Thread(r) => mail::thread(core, access, r).await,
        Request::Drafts(r) => mail::drafts(state, access, r),
        Request::People(r) => mail::people(state, access, r),
        Request::Chats(r) => chats::list(state, access, r),
        Request::Chat(r) => chats::read(state, access, r),
        Request::ChatSearch(r) => chats::search(state, access, r),
    }
}

#[cfg(test)]
mod tests;
