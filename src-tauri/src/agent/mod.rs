//! Coding agents on this PC using PeetMail, through `peetmail-cli` (docs/AGENT-ACCESS.md).
//! They ask over a local socket (socket.rs) for what's in `peetmail_cli::Request`, and only
//! about the accounts the user ticked for them (access.rs) under Settings → Agents (settings.rs).

mod access;
mod chat_cards;
mod chats;
mod drafts;
mod mail;
pub mod program;
pub mod requests;
pub mod settings;
mod socket;
pub mod steps;
mod text;
mod triage;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use peetmail_cli::client::Left;
use peetmail_cli::{Code, Failure, Request};
use serde_json::{json, Value};

use crate::actions::Action;
use crate::context::Core;
use crate::error::{AppError, Result};
use crate::telemetry::{attr, count, Key};
use access::Access;
use triage::Change;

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

/// Forgets what agents did too long ago to undo.
pub fn forget_old_steps(c: &rusqlite::Connection) -> Result<()> {
    steps::forget_old(c)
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

/// What an operation can do. Worked out here, and never taken from the other end.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Read,
    /// A step that can be undone.
    Undoable,
    /// The user is asked first, each time.
    Sends,
    /// Something the agent asked for before. Its answer looks at what agents may use by itself.
    Asked,
}

fn kind(request: &Request) -> Kind {
    match request {
        Request::Accounts
        | Request::Search(_)
        | Request::Thread(_)
        | Request::Drafts(_)
        | Request::People(_)
        | Request::Folders(_)
        | Request::Chats(_)
        | Request::Chat(_)
        | Request::ChatSearch(_) => Kind::Read,
        Request::Archive(_)
        | Request::Inbox(_)
        | Request::Read(_)
        | Request::Unread(_)
        | Request::Flag(_)
        | Request::Unflag(_)
        | Request::Snooze(_)
        | Request::Move(_)
        | Request::Label(_)
        | Request::Unlabel(_)
        | Request::Trash(_)
        | Request::DraftNew(_)
        | Request::DraftReply(_)
        | Request::DraftForward(_)
        | Request::DraftEdit(_)
        | Request::DraftDelete(_)
        | Request::ChatDone(_)
        | Request::ChatSnooze(_)
        | Request::ChatInbox(_)
        | Request::Undo(_) => Kind::Undoable,
        Request::Send(_) | Request::ChatSend(_) | Request::ChatReact(_) | Request::ChatMarkRead(_) => Kind::Sends,
        Request::Request(_) | Request::Wait(_) | Request::Withdraw(_) => Kind::Asked,
    }
}

async fn checked(core: &Core, request: &Request) -> Answered {
    let allowed = || Access::load(core.state())?.ok_or_else(|| Failure::new(Code::Off, "Agent access was turned off in PeetMail."));
    let access = allowed()?;
    match kind(request) {
        Kind::Undoable | Kind::Sends => {
            // It looks at that again as it changes something (`Access::still`). After that it's done,
            // and the answer has to say so.
            access.changes()?;
            return perform(core, &access, request).await;
        }
        Kind::Asked => return perform(core, &access, request).await,
        Kind::Read => {}
    }
    let answered = perform(core, &access, request).await;
    // Fetching a message's text can take a while, and the user can untick its account meanwhile.
    if allowed()? != access {
        return Err(Failure::new(Code::TryAgain, "The accounts agents may use have just changed. Ask again."));
    }
    answered
}

/// A time to come: with its offset, or else as this PC's clock shows it.
fn a_time(text: &str) -> std::result::Result<chrono::DateTime<chrono::Utc>, Failure> {
    let bad = |why: &str| Failure::new(Code::Usage, format!("--until: {why}. Give a time like 2026-10-05T09:00, on this PC's clock."));
    let here = ["%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M"].iter().find_map(|f| chrono::NaiveDateTime::parse_from_str(text, f).ok());
    let at = match here {
        // The first of the two when the clocks go back, and the next one there is when they go forward.
        Some(t) => t.and_local_timezone(chrono::Local).earliest().or_else(|| (t + chrono::Duration::hours(1)).and_local_timezone(chrono::Local).earliest()).map(|t| t.to_utc()),
        None => chrono::DateTime::parse_from_rfc3339(text).ok().map(|t| t.to_utc()),
    };
    match at {
        None => Err(bad("that isn't a time")),
        Some(t) if t <= chrono::Utc::now() => Err(bad("that time has passed")),
        Some(t) => Ok(t),
    }
}

async fn perform(core: &Core, access: &Access, request: &Request) -> Answered {
    let state = core.state();
    let apply = |messages: &[peetmail_cli::ids::Message], action| triage::change(core, access, messages, |_| Ok(Change::Apply(action)));
    match request {
        Request::Accounts => {
            let (mail, since) = mail::accounts(state, access)?;
            let mut all = json!({ "mail": mail, "chat": chats::accounts(state, access)?, "since": since, "mayChange": access.changes().is_ok() });
            if access.is_empty() {
                all["note"] = "No accounts are ticked for agents in PeetMail, under Settings → Agents.".into();
            }
            Ok(all)
        }
        Request::Search(r) => mail::search(state, access, r).await,
        Request::Thread(r) => mail::thread(core, access, r).await,
        Request::Drafts(r) => mail::drafts(state, access, r),
        Request::People(r) => mail::people(state, access, r),
        Request::Folders(r) => triage::folders(state, access, r),
        Request::Archive(r) => apply(&r.messages, Action::Archive),
        Request::Inbox(r) => triage::change(core, access, &r.messages, |_| Ok(Change::ToInbox)),
        Request::Read(r) => apply(&r.messages, Action::MarkRead),
        Request::Unread(r) => apply(&r.messages, Action::MarkUnread),
        Request::Flag(r) => apply(&r.messages, Action::Flag),
        Request::Unflag(r) => apply(&r.messages, Action::Unflag),
        Request::Trash(r) => apply(&r.messages, Action::Trash),
        Request::Snooze(r) => {
            let until = a_time(&r.until)?;
            triage::change(core, access, &r.messages, |_| Ok(Change::Snooze(until)))
        }
        Request::Move(r) => triage::change(core, access, &r.messages, |c| access.place(c, &r.to).map(Change::Move)),
        Request::Label(r) | Request::Unlabel(r) => {
            let on = matches!(request, Request::Label(_));
            triage::change(core, access, &r.messages, |c| match access.place(c, &r.label)? {
                place @ access::Place::Label { .. } => Ok(Change::Label(place, on)),
                access::Place::Folder { .. } => Err(Failure::new(Code::Usage, "That's a folder. Use `move` for it.")),
            })
        }
        Request::DraftNew(r) => drafts::new(core, access, r),
        Request::DraftReply(r) => drafts::reply(core, access, r),
        Request::DraftForward(r) => drafts::forward(core, access, r),
        Request::DraftEdit(r) => drafts::edit(core, access, r),
        Request::DraftDelete(r) => drafts::delete(core, access, r),
        Request::Send(r) => requests::send(core, access, r).await,
        Request::Request(r) => requests::about(core, access, r),
        Request::Wait(r) => requests::wait(core, access, r).await,
        Request::Withdraw(r) => requests::withdraw(core, access, r),
        Request::ChatDone(r) => chats::put(core, access, &r.chat, Some(&r.last), chats::Put::Done),
        Request::ChatSnooze(r) => chats::put(core, access, &r.chat, Some(&r.last), chats::Put::Until(a_time(&r.until)?)),
        Request::ChatInbox(r) => chats::put(core, access, &r.chat, None, chats::Put::Inbox),
        Request::ChatSend(r) => requests::in_chat(core, access, chat_cards::send(state, access, r)?).await,
        Request::ChatReact(r) => requests::in_chat(core, access, chat_cards::react(state, access, r)?).await,
        Request::ChatMarkRead(r) => requests::in_chat(core, access, chat_cards::read(state, access, r)?).await,
        Request::Undo(r) => triage::undo(core, access, &r.step),
        Request::Chats(r) => chats::list(state, access, r),
        Request::Chat(r) => chats::read(state, access, r),
        Request::ChatSearch(r) => chats::search(state, access, r),
    }
}

#[cfg(test)]
mod chat_requests_tests;
#[cfg(test)]
mod requests_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod triage_tests;
#[cfg(test)]
mod writing_tests;
