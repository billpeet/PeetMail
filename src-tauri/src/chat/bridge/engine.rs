//! Reads what the bridge wrote, and talks to it.
//!
//! One connection to the sync server at a time (`session`). While it lasts, `Engine` has the
//! keys, the conversation with the bridge, and what's being waited for. When something goes
//! wrong that another connection may put right, it ends and starts over: everything that has to
//! last is in `chat.db`, and hearing something twice is harmless.

pub(super) mod older;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use peetmail_bridge_protocol::chat_keys::ChatKeys;
use peetmail_bridge_protocol::file::{StoredFile, PIECE};
use peetmail_bridge_protocol::keys::{Key, KeyId, Token};
use peetmail_bridge_protocol::line::{Heard, Line};
use peetmail_bridge_protocol::log::{End, Entry, Event, LogId, Mark, Read};
use peetmail_bridge_protocol::say::{Command, FromBridge, Op, Said, Status, ToBridge};
use peetmail_bridge_protocol::{clock, Error, PROTOCOL};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::{mpsc, oneshot, Mutex as Turn, Notify};

use super::db::{Gone, Noted};
use super::{line, service, show, shown, Phase, Shown};
use crate::chat::kept::{Linked, DROPPED};
use crate::chat::live::{self, accounts_changed};
use crate::chat::phone::{self, EVENT_LINK};
use crate::chat::provider::{AccountId, Provider};
use crate::chat::signal::wire::WANTS;
use crate::chat::teams::live::{read as read_stream, Said as Heard_};
use crate::error::{AppError, Result};
use crate::state::AppState;
use crate::sync::bridge::{ChatKeysResult, LogInfo};
use crate::sync::client::{CallError, LiveEvent};
use crate::sync::engine::Joined;

const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(300);
/// Until a server without a bridge is asked again.
const WITHOUT: Duration = Duration::from_secs(3600);
/// How often to look whether something was deleted here.
const TIDY: Duration = Duration::from_secs(3);
/// The bridge has to have been away for this long before the user is told, and looked for.
const ANSWERS: Duration = Duration::from_secs(20);
const MISSED_MS: i64 = 24 * 3_600_000;
const LOOKED_FOR: Duration = Duration::from_secs(300);
/// Until the bridge is given new keys again, if it didn't take them.
const AGAIN: Duration = Duration::from_secs(60);
/// Records asked for at once, and removed.
const PAGE: usize = 500;
const MOST_GONE: usize = 50_000;
/// What the bridge passes on at most.
const MAX_FILE: u64 = 105 * 1024 * 1024;

const SYNC_OFF: &str = "Your chat bridge needs settings sync. Turn it on under Settings → Sync.";
const SERVER_OFF: &str = "Your sync server isn't set up for a chat bridge: it needs BRIDGE_PORT.";
const AWAY: &str = "Your chat bridge isn't connected, so nothing is sent or received at the moment. Check that it's running.";
const NEWER: &str = "Your chat bridge, or another of your PCs, is newer than this PeetMail. Update PeetMail.";
const SPLIT: &str = "Your sync server has changed or mixed up messages from your chat bridge. PeetMail has stopped reading them.";
const HELD_BACK: &str = "Your sync server has fewer messages than your chat bridge wrote. Some may be missing.";
const REPLACED: &str = "Another PC has made new keys, so this chat bridge doesn't count any more. Pair it again under Settings → Chat bridge.";
/// An account wasn't changed over, in words.
const EVENT_STAYS: &str = "chat-bridge-stays";

const REMOVED: &str = "The chat bridge was removed. Your messages are still here; link your phone again to send and receive.";
const NOT_LINKED: &str = "Your chat bridge isn't linked to your phone. Your messages are still here; link it again to send and receive.";

const LOST: &str = "PeetMail lost the connection to your sync server. If your phone says that it's linked, your chats show up by themselves. If not, try again.";

/// A phone that said yes as the connection went: the next one carries on with it.
static CARRIED: Mutex<Option<Linking>> = Mutex::new(None);

static WAKE: Notify = Notify::const_new();
static NOW: Mutex<Option<Arc<Engine>>> = Mutex::new(None);

/// Settings sync changed: start over.
pub fn wake() {
    WAKE.notify_one();
}

fn now() -> Option<Arc<Engine>> {
    NOW.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Whether phones are linked through a bridge.
pub fn on() -> bool {
    shown().paired
}

fn other(text: &str) -> AppError {
    AppError::Other(text.into())
}

/// For a log: no error of the protocol's has anything in it that tells of anybody.
fn odd(what: &str, e: &Error) {
    log::warn!(target: "bridge", "{what}: {e}");
}

enum Ended {
    Off(&'static str),
    Again,
    Dropped(AppError),
}

pub fn start(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // Let startup's own work go first.
        tokio::time::sleep(Duration::from_secs(2)).await;
        let mut failures: u32 = 0;
        loop {
            let began = Instant::now();
            let ended = tokio::select! {
                ended = session(&app) => ended,
                () = WAKE.notified() => Ended::Again,
            };
            let over = NOW.lock().unwrap_or_else(|e| e.into_inner()).take();
            over.iter().for_each(|e| e.leave_linking());
            let wait = match ended {
                Ended::Again => {
                    failures = 0;
                    continue;
                }
                Ended::Off(why) => {
                    everyone(&app, Some(why));
                    show(&app, Shown { detail: Some(why.into()), ..Shown::default() });
                    WITHOUT
                }
                Ended::Dropped(e) => {
                    log::warn!(target: "bridge", "{}", crate::scrub::scrub(&e.to_string()));
                    failures = if began.elapsed() > Duration::from_secs(60) { 1 } else { failures + 1 };
                    if failures > 2 {
                        everyone(&app, Some(&e.to_string()));
                        show(&app, Shown { state: Phase::Problem, detail: Some(e.to_string()), ..shown() });
                    } else {
                        everyone(&app, None);
                    }
                    FIRST_WAIT.saturating_mul(1 << (failures - 1).min(10)).min(LONGEST_WAIT)
                }
            };
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = WAKE.notified() => failures = 0,
            }
        }
    });
}

/// Every account that could.
fn links(state: &AppState) -> Result<Vec<Linked>> {
    Ok(service::ALL.into_iter().map(|p| state.chats.links(service::name(p))).collect::<Result<Vec<_>>>()?.concat())
}

/// The accounts that come through a bridge.
fn bridged(state: &AppState) -> Vec<Linked> {
    links(state).unwrap_or_default().into_iter().filter(|a| a.bridge.is_some()).collect()
}

/// Says how it is for every account: connecting, or with words what's wrong.
fn everyone(app: &AppHandle, words: Option<&str>) {
    for a in bridged(&app.state::<AppState>()) {
        say_of(app, &a, words);
    }
}

fn say_of(app: &AppHandle, a: &Linked, words: Option<&str>) {
    if !line::say(a.id, &json!({ "type": "bridge", "words": words })) {
        let phase = if words.is_some() { live::Phase::Problem } else { live::Phase::Connecting };
        live::set_status(app, service::id(a), phase, words.map(Into::into));
    }
}

async fn session(app: &AppHandle) -> Ended {
    let state = app.state::<AppState>();
    let joined = match state.db.with(|c| crate::sync::engine::joined(c)) {
        Ok(Some(j)) => j,
        Ok(None) => return Ended::Off(SYNC_OFF),
        Err(e) => return Ended::Dropped(e),
    };
    // Messages mustn't be read from here into nowhere.
    if !state.chats.durable_if_used() {
        return Ended::Off("PeetMail can't write to its chat database at the moment. Restart PeetMail.");
    }
    let api = joined.client(&state.http);
    match api.health().await {
        Ok(h) if h.has_bridge() => {}
        Ok(_) => return Ended::Off(SERVER_OFF),
        Err(e) => return Ended::Dropped(e.into()),
    }
    let stream = match api.listen(None).await {
        Ok(s) => s,
        Err(e) => return Ended::Dropped(e.into()),
    };
    if !shown().paired {
        show(app, Shown { state: Phase::Connecting, ..Shown::default() });
    }
    let wrap = Key::from_bytes(joined.key.chat_keys());
    let engine = Arc::new(Engine { app: app.clone(), joined, wrap, inner: Mutex::new(Inner { linking: CARRIED.lock().unwrap_or_else(|e| e.into_inner()).take(), ..Inner::default() }), waiting: Mutex::default(), read: Notify::new(), hand_over: Notify::new(), reading: Turn::default(), uploading: Turn::default(), older: Notify::new(), reading_older: Turn::default(), began: Instant::now() });
    let (tell, heard) = mpsc::unbounded_channel();
    *NOW.lock().unwrap_or_else(|e| e.into_inner()) = Some(engine.clone());
    tokio::select! {
        e = read_stream(stream, tell) => Ended::Dropped(e),
        e = engine.hear(heard) => e,
        e = engine.keep_reading() => Ended::Dropped(e),
        e = engine.keep_tidy() => Ended::Dropped(e),
        () = engine.keep_handing_over() => unreachable!("it goes on for ever"),
        () = engine.keep_older() => unreachable!("it goes on for ever"),
    }
}

/// What's known of the bridge.
struct Known {
    id: String,
    keys: ChatKeys,
    /// What the server has, and which version that is.
    there: Option<ChatKeys>,
    version: i64,
    line: Line,
    /// What it last said of itself, on this connection.
    status: Option<Status>,
    asked_at: Instant,
    away: bool,
    trouble: Option<&'static str>,
}

/// A code that's waiting for its bridge. It's kept in `chat.db`, sealed.
#[derive(Serialize, Deserialize)]
struct Pairing {
    code: String,
    set: KeyId,
    device: i64,
}

/// A phone being linked.
struct Linking {
    service: Provider,
    /// What the window knows it by.
    id: i64,
    /// The command.
    about: String,
    /// The phone has said yes, and this is where its messages are.
    log: Option<LogId>,
}

#[derive(Default)]
struct Inner {
    known: Option<Known>,
    pairing: Option<Pairing>,
    linking: Option<Linking>,
    /// An account this PC is linked to itself, whose phone was linked to the bridge from here. It
    /// goes over to that as soon as the bridge gets what comes.
    moving: Option<AccountId>,
    /// Everything that was there has been read.
    caught_up: bool,
    /// Logs that can't be read on, this time.
    stuck: HashSet<String>,
    /// Logs closed at this mark.
    closed: HashMap<String, Mark>,
    /// It's known what this PC has that the others don't.
    counted: bool,
    /// Why older messages aren't getting on.
    older_trouble: Option<String>,
    /// How much that is, by account: messages and pictures.
    lacking: HashMap<String, (u32, u32)>,
    /// Logs of other PCs that can't be read, this time, and how often others weren't.
    stuck_pcs: HashSet<String>,
    failed: HashMap<String, u32>,
    /// A picture on its way to the server, by its log and address: cut off, it goes on as the same file.
    putting: Option<(String, StoredFile)>,
}

type Answer = std::result::Result<Value, String>;

/// A command that hasn't been answered yet.
struct Waiting {
    tell: oneshot::Sender<Answer>,
    command: Command,
}

pub struct Engine {
    app: AppHandle,
    joined: Joined,
    /// What the chat keys are encrypted with on the server.
    wrap: Key,
    inner: Mutex<Inner>,
    waiting: Mutex<HashMap<String, Waiting>>,
    /// There may be something new in the logs.
    read: Notify,
    /// There may be keys the bridge hasn't heard of.
    hand_over: Notify,
    reading: Turn<()>,
    uploading: Turn<()>,
    /// There may be something to do about older messages (older.rs).
    older: Notify,
    reading_older: Turn<()>,
    began: Instant,
}

/// Something that only makes sense once a bridge is known.
fn none() -> AppError {
    other("There's no chat bridge.")
}

impl Engine {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn state(&self) -> tauri::State<'_, AppState> {
        self.app.state()
    }

    /// For what takes a while in chat.db.
    async fn blocking<T: Send + 'static>(&self, f: impl FnOnce(&AppState) -> Result<T> + Send + 'static) -> Result<T> {
        let app = self.app.clone();
        tokio::task::spawn_blocking(move || f(&app.state::<AppState>())).await.map_err(|e| other(&e.to_string()))?
    }

    fn with<T>(&self, f: impl FnOnce(&mut Known) -> T) -> Result<T> {
        self.inner().known.as_mut().map(f).ok_or_else(none)
    }

    // ---------- keys ----------

    /// Takes in which bridge there is, and the keys the server has for it. False when there's none.
    async fn look(&self) -> Result<bool> {
        let state = self.state();
        let all = self.joined.client(&state.http).bridges().await?;
        // The oldest: PeetMail only makes one.
        let Some(there) = all.into_iter().next() else {
            if state.chats.bridge()?.is_some() {
                self.gone()?;
            }
            return Ok(false);
        };
        let mine = match state.chats.bridge()? {
            Some((id, keys)) if id == there.id => Some(ChatKeys::unwrap(&id, &self.wrap, &keys).map_err(|_| other("The keys to your chat bridge are damaged."))?),
            Some(_) => {
                self.gone()?;
                None
            }
            None => None,
        };
        let theirs = there.keys.as_deref().map(|k| ChatKeys::unwrap(&there.id, &self.wrap, k));
        let theirs = match theirs.transpose() {
            Ok(keys) => keys,
            Err(Error::Newer) => return Err(other(NEWER)),
            Err(_) => return Err(other("The keys to your chat bridge on the sync server can't be read.")),
        };
        {
            let mut inner = self.inner();
            let known = inner.known.get_or_insert_with(|| Known {
                id: there.id.clone(),
                keys: mine.unwrap_or_else(|| ChatKeys::new(&there.id)),
                there: None,
                version: 0,
                line: Line::new(&crate::sync::commands::device_name()),
                status: None,
                asked_at: Instant::now(),
                away: false,
                trouble: None,
            });
            if let Some(theirs) = &theirs {
                known.keys.merge(theirs).map_err(|_| none())?;
            }
            (known.there, known.version) = (theirs, there.version);
        }
        self.upload().await?;
        if self.inner().pairing.is_none()
            && let Some(sealed) = state.chats.pairing(&there.id)?
        {
            let p: Option<Pairing> = crate::secure::unprotect(&sealed).ok().and_then(|raw| serde_json::from_slice(&raw).ok());
            // Another PC may have made one since. If the bridge came meanwhile, that shows when it's heard.
            let good = p.filter(|p| self.with(|k| k.keys.waits(p.set) || k.keys.stands(p.set)).unwrap_or(false));
            if good.is_none() {
                state.chats.save_pairing(&there.id, None)?;
            }
            self.inner().pairing = good;
        }
        Ok(true)
    }

    /// Saves the keys here, and there too if they're not the same as what's there.
    async fn upload(&self) -> Result<()> {
        let _one = self.uploading.lock().await;
        let state = self.state();
        loop {
            let (id, keys, version, same) = self.with(|k| (k.id.clone(), k.keys.clone(), k.version, k.there.as_ref() == Some(&k.keys)))?;
            let blob = keys.wrap(&self.wrap);
            state.chats.save_bridge(&id, &blob)?;
            if same {
                return Ok(());
            }
            let (there, version) = match self.joined.client(&state.http).set_chat_keys(&id, &blob, version).await? {
                ChatKeysResult::Ok { version } => (keys, version),
                ChatKeysResult::Conflict { version, keys } => match keys.as_deref().map(|k| ChatKeys::unwrap(&id, &self.wrap, k)) {
                    Some(Ok(theirs)) => (theirs, version),
                    Some(Err(Error::Newer)) => return Err(other(NEWER)),
                    Some(Err(_)) => return Err(other("The keys to your chat bridge on the sync server can't be read.")),
                    None => (ChatKeys::new(&id), version),
                },
            };
            self.with(|k| {
                let merged = k.keys.merge(&there);
                (k.there, k.version) = (Some(there), version);
                merged
            })?
            .map_err(|_| none())?;
        }
    }

    /// Changes the keys, and uploads them when that made a difference.
    async fn change<T>(&self, f: impl FnOnce(&mut Known) -> T) -> Result<T> {
        let (got, changed) = self.with(|k| {
            let before = k.keys.clone();
            let got = f(k);
            (got, k.keys != before)
        })?;
        if changed {
            self.upload().await?;
        }
        Ok(got)
    }

    /// The bridge isn't on the server any more.
    fn gone(&self) -> Result<()> {
        let state = self.state();
        for a in bridged(&state) {
            state.chats.link_stopped(a.id, false, Some(("unlinked", REMOVED)))?;
            say_of(&self.app, &a, Some(REMOVED));
            state.chats.link_apart(a.id)?;
            service::leave(service::id(&a));
            live::set_status(&self.app, service::id(&a), live::Phase::Problem, Some(REMOVED.into()));
        }
        accounts_changed(&self.app);
        state.chats.forget_bridge()?;
        older::show(&self.app, vec![]);
        Ok(())
    }

    // ---------- the conversation ----------

    async fn hear(&self, mut heard: mpsc::UnboundedReceiver<Heard_>) -> Ended {
        loop {
            let Some((_, event)) = heard.recv().await else { return Ended::Dropped(other("the sync server closed the connection")) };
            let done = match event {
                LiveEvent::Ready => self.begin().await,
                LiveEvent::Bridges => return Ended::Again,
                LiveEvent::Keys { .. } => self.look().await.map(|_| {
                    self.tell();
                    // Another PC may have finished a log.
                    self.older.notify_one();
                    self.hand_over.notify_one();
                }),
                LiveEvent::Log { .. } => {
                    self.read.notify_one();
                    Ok(())
                }
                // One that's just there says so itself, and one that isn't the right one as well.
                LiveEvent::Bridge { connected, .. } => if connected { self.ask().await } else { self.ask().await.map(|()| self.tell()) },
                LiveEvent::Say { device, word, .. } => self.word(device, &word).await,
                LiveEvent::Change { .. } | LiveEvent::Renew { .. } | LiveEvent::Gap | LiveEvent::Unknown => Ok(()),
            };
            if let Err(e) = done {
                return Ended::Dropped(e);
            }
        }
    }

    async fn begin(&self) -> Result<()> {
        if !self.look().await? {
            // Nobody can use one that isn't there.
            everyone(&self.app, Some(REMOVED));
            self.tell();
            return Ok(());
        }
        for a in bridged(&self.state()) {
            service::connect(&self.app, service::id(&a));
        }
        self.tell();
        self.read.notify_one();
        self.ask().await
    }

    async fn say(&self, word: &ToBridge) -> std::result::Result<(), CallError> {
        let state = self.state();
        let id = self.with(|k| k.id.clone()).map_err(CallError::Other)?;
        self.joined.client(&state.http).say_to_bridge(&id, &serde_json::to_string(word).map_err(|e| CallError::Other(e.into()))?).await
    }

    /// "How are you?"
    async fn ask(&self) -> Result<()> {
        let word = self.with(|k| k.line.ask())?;
        let away = match self.say(&word).await {
            Ok(()) => false,
            Err(e) if e.code() == Some("bridge_away") => true,
            Err(e) => return Err(e.into()),
        };
        self.with(|k| (k.away, k.asked_at) = (away, Instant::now()))?;
        if away {
            self.restarts()?;
        }
        self.tell();
        Ok(())
    }

    /// Whatever it was doing, it isn't any more.
    fn restarts(&self) -> Result<()> {
        self.with(|k| {
            k.status = None;
            k.line.reconnected();
        })?;
        self.waiting().clear();
        Ok(())
    }

    async fn word(&self, device: i64, word: &str) -> Result<()> {
        let Ok(word) = serde_json::from_str::<FromBridge>(word) else {
            self.with(|k| k.trouble = Some(NEWER))?;
            self.tell();
            return Ok(());
        };
        let hear = |k: &mut Known| k.line.hear(&mut k.keys, &word, clock::now());
        let before = self.with(|k| k.keys.fingerprint())?;
        let mut got = self.change(hear).await?;
        if got == Err(Error::UnknownKey) {
            // Another PC may have made new ones.
            self.look().await?;
            got = self.change(hear).await?;
        }
        if matches!(got, Ok(Heard::Said(_))) && self.with(|k| k.keys.fingerprint())? != before {
            self.say_again().await?;
        }
        match got {
            Ok(Heard::Locked(unlock)) => {
                self.restarts()?;
                match self.say(&unlock).await {
                    Ok(()) => log::info!(target: "bridge", "unlocked the chat bridge"),
                    Err(e) if e.code() == Some("bridge_away") => {}
                    Err(e) => return Err(e.into()),
                }
            }
            Ok(Heard::Ask) => self.ask().await?,
            Ok(Heard::Nothing) => {}
            Ok(Heard::Said(Said::Status(s))) => self.status(device, s).await?,
            Ok(Heard::Said(Said::Answer { to, result })) => {
                if let Some(who) = self.waiting().remove(&to) {
                    let _ = who.tell.send(result);
                }
            }
            Ok(Heard::Said(Said::Live { about, event })) => self.linking(&about, &event),
            Err(Error::Replaced) => {
                // It's the one from before another was paired, unless there's none besides.
                let alone = self.with(|k| k.status.is_none())?;
                if alone {
                    self.with(|k| k.trouble = Some(REPLACED))?;
                    self.tell();
                }
            }
            Err(Error::Newer) => {
                self.with(|k| k.trouble = Some(NEWER))?;
                self.tell();
            }
            Err(Error::Again) => {}
            Err(e) => odd("something the bridge said", &e),
        }
        Ok(())
    }

    async fn status(&self, device: i64, s: Status) -> Result<()> {
        let id = self.with(|k| {
            (k.away, k.trouble) = (false, (s.protocol > PROTOCOL).then_some(NEWER));
            k.status = Some(s);
            k.id.clone()
        })?;
        self.state().chats.bridge_seen(&id)?;
        self.paired(device).await?;
        self.tell();
        self.read.notify_one();
        // Any PC can: the one that made them may be off.
        self.hand_over.notify_one();
        Ok(())
    }

    /// If this is the bridge that was being paired, those before it are signed out.
    async fn paired(&self, device: i64) -> Result<()> {
        let waited = {
            let mut inner = self.inner();
            let used = |i: &Inner| i.pairing.as_ref().is_some_and(|p| p.device == device && i.known.as_ref().is_some_and(|k| !k.keys.waits(p.set) && k.keys.stands(p.set)));
            if used(&inner) { inner.pairing.take() } else { None }
        };
        let Some(p) = waited else { return Ok(()) };
        log::info!(target: "bridge", "a chat bridge was paired");
        let state = self.state();
        let api = self.joined.client(&state.http);
        let id = self.with(|k| k.id.clone())?;
        state.chats.save_pairing(&id, None)?;
        for d in api.bridges().await?.into_iter().filter(|b| b.id == id).flat_map(|b| b.devices).filter(|d| d.id != p.device) {
            api.revoke(d.id).await?;
        }
        Ok(())
    }

    /// Gives the bridge the keys it hasn't heard of yet, whenever it's there.
    async fn keep_handing_over(&self) {
        loop {
            tokio::select! {
                () = self.hand_over.notified() => {}
                () = tokio::time::sleep(AGAIN) => {}
            }
            // Only those the server has: if this PC goes, another has to have them.
            let new = self.with(|k| {
                k.status.as_ref()?;
                let there = k.there.as_ref()?.new_keys()?.set();
                k.keys.new_keys().filter(|n| n.set() == there)
            });
            let Ok(Some(new)) = new else { continue };
            let these = new.set();
            // Another PC may be quicker. Then the bridge doesn't answer what's signed with the old ones.
            let over = async {
                loop {
                    self.hand_over.notified().await;
                    if self.with(|k| k.keys.new_keys().is_none_or(|n| n.set() != these)).unwrap_or(true) {
                        return;
                    }
                }
            };
            tokio::select! {
                got = self.command(Op::Replace(new)) => match got {
                    Ok(_) => log::info!(target: "bridge", "the chat bridge has new keys"),
                    Err(code) => log::warn!(target: "bridge", "the chat bridge didn't take new keys: {code}"),
                },
                // There may be newer ones by now.
                () = over => self.hand_over.notify_one(),
            }
            self.tell();
        }
    }

    /// The keys have changed: what the bridge hasn't answered, it may not have taken any more.
    async fn say_again(&self) -> Result<()> {
        let again: Vec<Command> = {
            let mut waiting = self.waiting();
            waiting.retain(|_, w| !w.tell.is_closed());
            waiting.values().map(|w| w.command.clone()).filter(|c| !matches!(c.op, Op::Replace(_))).collect()
        };
        for c in again {
            let Ok(sealed) = self.with(|k| k.line.seal(&k.keys, &c))? else { continue };
            if let Err(e) = self.say(&sealed).await {
                log::warn!(target: "bridge", "a command wasn't passed on: {}", crate::scrub::scrub(&e.to_string()));
            }
        }
        Ok(())
    }

    fn waiting(&self) -> MutexGuard<'_, HashMap<String, Waiting>> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Has the bridge do something, and returns what came of it: an error is a code (wire.rs).
    async fn command(&self, op: Op) -> Answer {
        let away = || "away".to_string();
        let (command, sealed) = self.with(|k| self::command(k, op)).map_err(|_| away())?.map_err(|_| away())?;
        let (id, (tell, answer)) = (command.id.clone(), oneshot::channel());
        self.waiting().insert(id.clone(), Waiting { tell, command });
        if let Err(e) = self.say(&sealed).await {
            self.waiting().remove(&id);
            log::warn!(target: "bridge", "a command wasn't passed on: {}", crate::scrub::scrub(&e.to_string()));
            return Err(away());
        }
        let got = tokio::time::timeout(WANTS, answer).await;
        self.waiting().remove(&id);
        match got {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err(away()),
            Err(_) => Err("slow".into()),
        }
    }

    // ---------- how it is ----------

    /// Tells the windows how the bridge is, and every account that comes through it.
    fn tell(&self) {
        let (now, words) = {
            let inner = self.inner();
            // Another PC may have cancelled it since.
            let waits = |p: &&Pairing| inner.known.as_ref().is_some_and(|k| k.keys.waits(p.set));
            let code = inner.pairing.as_ref().filter(waits).map(|p| p.code.clone());
            match &inner.known {
                None => (Shown { state: Phase::None, ..Shown::default() }, None),
                Some(k) => {
                    let fingerprint = k.keys.fingerprint();
                    let (state, words) = match (k.trouble, &k.status) {
                        (Some(t), _) => (Phase::Problem, Some(t)),
                        (None, Some(_)) => (Phase::On, None),
                        (None, None) if k.away => (Phase::Away, Some(AWAY)),
                        (None, None) => (Phase::Connecting, None),
                    };
                    let paired = fingerprint.is_some();
                    let status = k.status.as_ref();
                    let now = Shown {
                        // Until it has been there, it isn't missed.
                        state: if paired { state } else { Phase::None },
                        detail: words.filter(|_| paired).map(Into::into),
                        code,
                        paired,
                        unlocked_by: status.and_then(|s| s.unlocked_by.clone()),
                        version: status.map(|s| s.version.clone()),
                        started_at: status.and(k.line.up_for(clock::now())).map(|up| (crate::chat::now() - up) / 1000 * 1000),
                        fingerprint,
                        replacing: k.keys.new_keys().is_some(),
                    };
                    (now, words)
                }
            }
        };
        // It wavers by a little each time it's worked out.
        let before = shown();
        let steady = match (before.started_at, now.started_at) {
            (Some(a), Some(b)) if (a - b).abs() < 60_000 => Some(a),
            (_, b) => b,
        };
        show(&self.app, Shown { started_at: steady, ..now });
        if let Err(e) = self.accounts(words) {
            log::error!(target: "bridge", "{e}");
        }
    }

    fn accounts(&self, words: Option<&'static str>) -> Result<()> {
        let state = self.state();
        let (status, caught_up, stuck) = {
            let inner = self.inner();
            (inner.known.as_ref().and_then(|k| k.status.clone()), inner.caught_up, inner.stuck.clone())
        };
        let mut changed = false;
        for a in bridged(&state) {
            let Some(status) = status.as_ref().filter(|_| words.is_none()) else {
                say_of(&self.app, &a, words);
                continue;
            };
            let head = status.logs.iter().find(|h| h.account == a.acct);
            let now = head.map(|h| h.now.as_slice()).unwrap_or_default();
            let what = now.first().and_then(|v| v["type"].as_str());
            let linked = head.is_some() && !matches!(what, Some("loggedOut" | "oldCopy"));
            if a.linked != linked {
                changed = true;
                state.chats.link_stopped(a.id, linked, (!linked).then_some(("unlinked", NOT_LINKED)))?;
            }
            match what {
                _ if head.is_some_and(|h| stuck.contains(h.log.as_str())) => say_of(&self.app, &a, Some(SPLIT)),
                Some("connected") => {
                    service::connect(&self.app, service::id(&a));
                    for v in service::going(service::of(&a.acct), now, caught_up) {
                        line::say(a.id, &v);
                    }
                }
                Some("refused") => say_of(&self.app, &a, Some(&service::refused(service::of(&a.acct), &now[0]))),
                Some("oldCopy") => say_of(&self.app, &a, Some("Your chat bridge was put back to an older copy, and can't go on from that. Unlink it on your phone, then link it again.")),
                Some("notStored") => say_of(&self.app, &a, Some("Your sync server can't store messages at the moment, so none arrive. Its disk may be full.")),
                Some("loggedOut") | None => say_of(&self.app, &a, Some(NOT_LINKED)),
                Some(_) => say_of(&self.app, &a, None),
            }
        }
        if changed {
            accounts_changed(&self.app);
        }
        Ok(())
    }

    // ---------- linking ----------

    fn linking(&self, about: &str, event: &Value) {
        let Some((id, which)) = self.inner().linking.as_ref().filter(|l| l.about == about).map(|l| (l.id, l.service)) else { return };
        match event["type"].as_str() {
            Some("code") => match phone::square(event["code"].as_str().unwrap_or_default()) {
                Some((size, path)) => drop(self.app.emit(EVENT_LINK, json!({ "id": id, "state": "code", "size": size, "path": path }))),
                None => self.not_linked(id, "PeetMail couldn't draw the code to scan."),
            },
            Some("failed") => self.not_linked(id, service::unlinkable(which, event["why"].as_str().unwrap_or_default())),
            Some("linked") => {
                let log = serde_json::from_value(event["log"].clone()).ok();
                if let Some(l) = &mut self.inner().linking {
                    l.log = log;
                }
                self.read.notify_one();
            }
            _ => {}
        }
    }

    fn not_linked(&self, id: i64, words: &str) {
        self.inner().linking.take_if(|l| l.id == id);
        let _ = self.state().chats.link_gone(id);
        let _ = self.app.emit(EVENT_LINK, json!({ "id": id, "state": "failed", "error": words }));
    }

    /// The account that was being linked is here now.
    fn finish_linking(&self) -> Result<()> {
        let state = self.state();
        let Some((id, log)) = self.inner().linking.as_ref().and_then(|l| Some((l.id, l.log.clone()?))) else { return Ok(()) };
        let Some(place) = state.chats.log_place(&log)? else { return Ok(()) };
        let Some(acct) = place.acct else { return Ok(()) };
        if place.ignored {
            // Its messages were deleted from this PC. Linked again here, they're wanted again.
            state.chats.ignore_logs(&acct, false)?;
            self.read.notify_one();
            return Ok(());
        }
        let Some(a) = links(&state)?.into_iter().find(|a| a.acct == acct) else { return Ok(()) };
        if a.bridge.is_none() {
            // This PC had that phone itself. There's nothing more to scan: now it can let go of it.
            self.inner().moving = Some(service::id(&a));
        }
        self.inner().linking = None;
        if a.id != id {
            state.chats.link_gone(id)?;
        }
        let _ = self.app.emit(EVENT_LINK, json!({ "id": id, "state": "done", "accountId": service::id(&a) }));
        accounts_changed(&self.app);
        Ok(())
    }

    /// The dialog that links a phone is open, and this connection is over.
    fn leave_linking(&self) {
        let Some(l) = self.inner().linking.take() else { return };
        if l.log.is_some() {
            *CARRIED.lock().unwrap_or_else(|e| e.into_inner()) = Some(l);
        } else {
            self.not_linked(l.id, LOST);
        }
    }

    /// Changes an account over whose phone was just linked to the bridge, once the bridge gets
    /// what comes. If that doesn't work, the user is told, and can do it later.
    fn move_on(&self) -> Result<()> {
        let Some(id) = self.inner().moving else { return Ok(()) };
        let acct = self.state().chats.link(service::name(id.provider), id.id)?.map(|a| a.acct).unwrap_or_default();
        let settled = self.with(|k| k.status.as_ref().and_then(|s| what(s, &acct)).is_some_and(|w| matches!(w, "connected" | "refused" | "loggedOut" | "oldCopy")))?;
        if settled && self.inner().moving.take().is_some() {
            let app = self.app.clone();
            tauri::async_runtime::spawn(async move {
                let why = match take_over(id).await {
                    Ok(true) => return,
                    Ok(false) => NOT_LINKED.into(),
                    Err(e) => e.to_string(),
                };
                let _ = app.emit(EVENT_STAYS, format!("This PC doesn't use your chat bridge yet. {why}"));
            });
        }
        Ok(())
    }

    // ---------- the logs ----------

    async fn keep_reading(&self) -> AppError {
        loop {
            self.read.notified().await;
            if let Err(e) = self.read_logs().await {
                return e;
            }
        }
    }

    /// Reads every log as far as it goes.
    async fn read_logs(&self) -> Result<()> {
        let _one = self.reading.lock().await;
        let state = self.state();
        let Ok((bridge, status)) = self.with(|k| (k.id.clone(), k.status.clone())) else { return Ok(()) };
        let logs: Vec<LogInfo> = self.joined.client(&state.http).logs().await?.into_iter().filter(|l| l.bridge == bridge && l.writer == "bridge").collect();
        let mut all: Vec<(LogId, u64)> = vec![];
        for l in &logs {
            let Ok(id) = serde_json::from_value::<LogId>(l.id.clone().into()) else { continue };
            // Only its key says for sure who wrote it.
            if self.with(|k| k.keys.by_pc(&id))? {
                continue;
            }
            // The server keeps it, for when no PC has heard it from the bridge.
            if let Some(hello) = l.hello.as_deref().and_then(|h| serde_json::from_str(h).ok())
                && let Err(e) = self.change(|k| k.keys.greet(&hello)).await?
                && e != Error::UnknownKey
            {
                odd("the bridge of a log", &e);
            }
            all.push((id, l.head));
        }
        // Where a log ends is in the one after it. So the newest first.
        for (log, _) in all.iter().rev() {
            if state.chats.log_place(log)?.is_none() {
                self.first(&bridge, log).await?;
            }
        }
        for (log, head) in &all {
            self.read_log(log, *head, &bridge).await?;
        }
        if self.with(|k| k.id != bridge).unwrap_or(true) {
            // It was removed meanwhile.
            return Ok(());
        }
        // What the bridge had written by then has to be there.
        let held_back = |h: &peetmail_bridge_protocol::say::Head| all.iter().find(|(l, _)| *l == h.log).is_none_or(|(_, head)| *head < h.seq);
        if let Some(h) = status.iter().flat_map(|s| &s.logs).find(|h| held_back(h)) {
            log::warn!(target: "bridge", "the server has less of a log than the bridge wrote");
            bridged(&state).iter().filter(|a| a.acct == h.account).for_each(|a| say_of(&self.app, a, Some(HELD_BACK)));
            return Ok(());
        }
        DROPPED.store(true, Ordering::SeqCst);
        self.inner().caught_up = true;
        self.finish_linking()?;
        self.move_on()?;
        self.tell();
        self.older.notify_one();
        Ok(())
    }

    /// Reads whose log it is, and where the one before it ended.
    async fn first(&self, bridge: &str, log: &LogId) -> Result<()> {
        let state = self.state();
        // If the server lost the first, the bridge says so, and then whose it is once more.
        let page = self.joined.client(&state.http).log::<Entry>(log.as_str(), 0, 3).await?;
        let mut at = Mark::default();
        for entry in &page.entries {
            let read = self.with(|k| k.keys.read(log, &at, entry).or_else(|e| if e == Error::NotClosed { k.keys.read_unclosed(log, &at, entry) } else { Err(e) }))?;
            match read {
                Ok((Read::Record(r), _)) if matches!(r.event, Event::Begin { .. }) => return self.begun(bridge, log, &r.event).await,
                Ok((_, after)) => at = after,
                Err(Error::Gap { .. }) => {}
                Err(e) => {
                    odd("the first of a log", &e);
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    async fn begun(&self, bridge: &str, log: &LogId, event: &Event) -> Result<()> {
        let Event::Begin { service, account, .. } = event else { return Ok(()) };
        // One from a newer bridge, for something this PeetMail doesn't have.
        if service::named(service).is_none_or(|p| service::of(account) != p) {
            return Ok(());
        }
        match self.change(|k| k.keys.begun(log, event)).await? {
            Ok(()) => {}
            // It isn't known yet whether that can be believed: it's looked at again the next time.
            // A bridge from before another was paired is believed up to where its logs are closed,
            // and those before this one are closed as well.
            Err(Error::Replaced) if self.with(|k| !k.keys.should_close(log))? => return Ok(()),
            Err(Error::Replaced) => {}
            Err(e) => odd("where a log ends", &e),
        }
        self.state().chats.log_of(bridge, log, account)
    }

    async fn read_log(&self, log: &LogId, head: u64, bridge: &str) -> Result<()> {
        let state = self.state();
        if self.inner().stuck.contains(log.as_str()) {
            return Ok(());
        }
        let mut r = Reader { log: log.clone(), at: Mark::default(), held: vec![], from: 0, asked: false, written: 0, pc: false };
        match state.chats.log_place(log)? {
            // The first record wasn't readable: it says so again further on, if the server lost it.
            None => {}
            Some(p) if p.ignored => return Ok(()),
            Some(p) => {
                let link = links(&state)?.into_iter().find(|a| Some(&a.acct) == p.acct.as_ref());
                match link {
                    // This PC has that phone's messages from itself (docs/CHAT-BRIDGE.md → Changing over).
                    Some(a) if a.bridge.is_none() && a.linked => return Ok(()),
                    Some(a) => {
                        if a.bridge.is_none() {
                            if !state.chats.link_through(a.id, bridge)? {
                                return Ok(());
                            }
                            self.inner().counted = false;
                            accounts_changed(&self.app);
                        }
                        r.at = p.mark;
                    }
                    // The first time, and it says itself whose it is.
                    None => {}
                }
            }
        }
        r.from = r.at.seq;
        while r.from < head {
            let page = self.joined.client(&state.http).log::<Entry>(log.as_str(), r.from, PAGE).await?;
            if page.entries.is_empty() {
                break;
            }
            for entry in &page.entries {
                r.from = entry.seq;
                if !self.entry(&mut r, entry, bridge).await? {
                    return Ok(());
                }
            }
        }
        if r.at.seq < r.from {
            // A record that says what was lost comes with the bridge's next one.
            log::warn!(target: "bridge", "the server has lost some of a log");
        }
        self.close(log, &r.at).await
    }

    /// Every PC closes the log of a bridge that was replaced where it had read it to.
    async fn close(&self, log: &LogId, at: &Mark) -> Result<()> {
        let wanted = at.seq > 0 && self.inner().closed.get(log.as_str()) != Some(at) && self.with(|k| k.keys.should_close(log))?;
        if wanted {
            self.change(|k| k.keys.close(End { log: log.clone(), at: *at })).await?;
            self.inner().closed.insert(log.as_str().into(), *at);
        }
        Ok(())
    }

    /// Deals with one entry. False when the log can't be read any further.
    async fn entry(&self, r: &mut Reader, entry: &Entry, bridge: &str) -> Result<bool> {
        match self.open(r, entry).await? {
            Opened::Not { stop } => return Ok(!stop),
            Opened::Removed(after) => {
                if r.held.is_empty() {
                    self.state().chats.log_read(&r.log, &after, &[])?;
                }
                r.at = after;
            }
            Opened::Lost(after) => r.at = after,
            Opened::Event(event, file, after) => {
                if !self.take(r, entry.seq, event, file, after, bridge).await? {
                    return Ok(false);
                }
                r.at = after;
            }
        }
        Ok(true)
    }

    /// Checks and decrypts one entry.
    async fn open(&self, r: &mut Reader, entry: &Entry) -> Result<Opened> {
        let stop = |stop| Ok(Opened::Not { stop });
        // Another bridge was paired, and nobody has closed this log yet. Its container has been signed
        // out, so what's there is all there is: it's read to the end, and closed there.
        let read = |k: &mut Known| match k.keys.read(&r.log, &r.at, entry) {
            Err(Error::NotClosed) if k.keys.should_close(&r.log) => k.keys.read_unclosed(&r.log, &r.at, entry),
            read => read,
        };
        let mut got = self.with(read)?;
        if matches!(got, Err(Error::UnknownKey | Error::NotClosed | Error::PastEnd)) && !r.asked {
            // Another PC may know more. Asking once per log is enough.
            r.asked = true;
            self.look().await?;
            got = self.with(read)?;
        }
        let (read, after) = match got {
            Ok(got) => got,
            Err(Error::Gap { .. }) => return stop(false),
            Err(Error::PastEnd | Error::NotClosed) => return stop(true),
            Err(e) if entry.removed && e != Error::Newer => match self.with(|k| k.keys.skip_removed(&r.at, entry))? {
                Ok(after) => {
                    odd("a removed record nobody can vouch for", &e);
                    (Read::Removed, after)
                }
                Err(Error::Gap { .. }) => return stop(false),
                Err(e) => return self.stuck(r, &e).and_then(|()| stop(true)),
            },
            Err(e) => return self.stuck(r, &e).and_then(|()| stop(true)),
        };
        if let Read::Record(rec) = &read {
            r.written = rec.at;
        }
        Ok(match read {
            Read::Removed => Opened::Removed(after),
            Read::Record(rec) => match rec.event {
                Event::Big(file) => match self.fetch(&file).await? {
                    Some(data) => match serde_json::from_slice::<Event>(&data) {
                        Ok(event) => Opened::Event(event, Some(file.id), after),
                        Err(_) => return self.stuck(r, &Error::Newer).and_then(|()| stop(true)),
                    },
                    // Lost with an older copy of the server, or removed a moment ago.
                    None => Opened::Lost(after),
                },
                event => Opened::Event(event, None, after),
            },
        })
    }

    fn stuck(&self, r: &Reader, e: &Error) -> Result<()> {
        odd("a log can't be read on", e);
        if r.pc {
            // That's only about older messages. The bridge is fine.
            self.inner().stuck_pcs.insert(r.log.as_str().into());
            return Ok(());
        }
        if *e == Error::Newer {
            self.with(|k| k.trouble = Some(NEWER))?;
        } else {
            self.inner().stuck.insert(r.log.as_str().into());
        }
        self.tell();
        Ok(())
    }

    /// Passes an event on to where it belongs. False to leave the log alone.
    async fn take(&self, r: &mut Reader, seq: u64, event: Event, file: Option<String>, after: Mark, bridge: &str) -> Result<bool> {
        let state = self.state();
        if !r.held.is_empty() && !goes_on(&r.held, &event) {
            // The rest of that part is lost. What there is of it is still wanted.
            let at = r.at;
            if let Some((noted, v)) = cut_off(&mut r.held)
                && !self.pass_on(&r.log, &noted, v, at).await?
            {
                return Ok(false);
            }
        }
        match event {
            Event::Begin { .. } => {
                self.begun(bridge, &r.log, &event).await?;
                state.chats.log_read(&r.log, &after, &[])?;
            }
            Event::Missing { from, to } => {
                log::warn!(target: "bridge", "the server lost {} records of a log", to.saturating_sub(from) + 1);
                state.chats.log_read(&r.log, &after, &[])?;
            }
            Event::Picture(p) => {
                if let Some(acct) = state.chats.log_place(&r.log)?.and_then(|p| p.acct) {
                    state.chats.save_bridge_picture(&acct, &p.chat, &p.message, p.n, &p.file)?;
                    let about = service::about_picture(service::of(&acct), &p.chat, &p.message);
                    state.chats.log_read(&r.log, &after, &[Noted { seq, about, file: Some(p.file.id) }])?;
                    // It may have come after its message went.
                    DROPPED.store(true, Ordering::SeqCst);
                }
            }
            // It has been read already.
            Event::Big(_) => {}
            Event::Service(v) => {
                if v["type"] == "linked" {
                    if !self.account(&r.log, &v, bridge)? {
                        return Ok(false);
                    }
                    state.chats.log_history(&r.log, r.written)?;
                    state.chats.log_read(&r.log, &after, &[])?;
                    return Ok(true);
                }
                let which = state.chats.log_place(&r.log)?.and_then(|p| p.acct).map_or(Provider::Signal, |a| service::of(&a));
                r.held.push((Noted { seq, about: service::about(which, &v), file }, v));
                let Some((noted, v)) = together(&mut r.held) else { return Ok(true) };
                if v["type"] == "past" {
                    state.chats.log_history(&r.log, r.written)?;
                }
                return self.pass_on(&r.log, &noted, v, after).await;
            }
        }
        Ok(true)
    }

    /// Gives something to the account's session, and remembers it once that has it. False when
    /// the account isn't here any more.
    async fn pass_on(&self, log: &LogId, noted: &[Noted], v: Value, after: Mark) -> Result<bool> {
        let state = self.state();
        let acct = state.chats.log_place(log)?.filter(|p| !p.ignored).and_then(|p| p.acct);
        let Some(a) = bridged(&state).into_iter().find(|a| Some(&a.acct) == acct.as_ref()) else { return Ok(false) };
        service::connect(&self.app, service::id(&a));
        line::tell(a.id, v, noted.last().map_or(after.seq, |n| n.seq)).await?;
        state.chats.log_read(log, &after, noted)?;
        Ok(true)
    }

    /// Makes sure that the account is here. False when this PC has it from the phone itself.
    fn account(&self, log: &LogId, v: &Value, bridge: &str) -> Result<bool> {
        let state = self.state();
        let Some(acct) = state.chats.log_place(log)?.and_then(|p| p.acct) else { return Ok(false) };
        let which = service::of(&acct);
        match links(&state)?.into_iter().find(|a| a.acct == acct) {
            Some(a) if a.bridge.is_some() => {}
            Some(a) if a.linked => return Ok(false),
            // It had been linked itself, and goes on through the bridge.
            Some(a) => {
                if !state.chats.link_through(a.id, bridge)? {
                    return Ok(false);
                }
            }
            None => {
                let id = match self.inner().linking.as_ref().filter(|l| l.log.as_ref() == Some(log)).map(|l| l.id) {
                    Some(id) => id,
                    None => state.chats.new_link(service::name(which))?,
                };
                if !service::linked(&state, which, id, v)? || !state.chats.link_through(id, bridge)? {
                    return Ok(false);
                }
            }
        }
        self.inner().counted = false;
        accounts_changed(&self.app);
        Ok(true)
    }

    /// Gets a file from the server. None when it isn't there.
    async fn fetch(&self, file: &StoredFile) -> Result<Option<Vec<u8>>> {
        if file.size > MAX_FILE {
            return Ok(None);
        }
        let state = self.state();
        let api = self.joined.client(&state.http);
        let mut data = Vec::new();
        for n in 0..file.pieces() {
            match api.piece(&file.id, n).await {
                Ok(sealed) => data.extend_from_slice(&file.open(n, &sealed).map_err(|_| other("That file came through damaged. Try again."))?),
                Err(e) if e.code() == Some("not_found") => return Ok(None),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(Some(data))
    }

    // ---------- gone means gone ----------

    async fn keep_tidy(&self) -> AppError {
        loop {
            tokio::time::sleep(TIDY).await;
            if let Err(e) = self.tidy().await {
                return e;
            }
        }
    }

    async fn tidy(&self) -> Result<()> {
        let state = self.state();
        let quiet = |k: &mut Known| {
            // Something's connected that doesn't answer: the one from before it was paired again.
            let quiet = k.status.is_none() && !k.away && k.asked_at.elapsed() > ANSWERS;
            k.away |= quiet;
            (k.id.clone(), k.status.is_none(), quiet)
        };
        let Ok((id, away, quiet)) = self.with(quiet) else { return Ok(()) };
        if quiet {
            self.tell();
        }
        if away && self.began.elapsed() > LOOKED_FOR && shown().paired && state.chats.bridge_missed(&id, MISSED_MS)? {
            live::mention(&self.app, "Your chat bridge has been away for a day".into(), "Until it's back, no PC sends or receives messages through it. Check that it's running.".into());
        }
        // Only once everything's here: what comes later can still be about what's gone.
        if !self.inner().caught_up || !DROPPED.swap(false, Ordering::SeqCst) {
            return Ok(());
        }
        // One log that nothing can be removed from yet doesn't keep the others waiting.
        let mut later: HashSet<String> = HashSet::new();
        loop {
            let gone: Vec<Gone> = self.blocking(|s| s.chats.gone_records(MOST_GONE)).await?.into_iter().filter(|g| !later.contains(&g.log)).take(PAGE).collect();
            let Some(log) = gone.first().map(|g| g.log.clone()) else { return Ok(()) };
            if !self.remove(&gone).await? {
                later.insert(log);
            }
        }
    }

    /// Has the server remove these, all in one log or the first of them. False to leave it for now.
    async fn remove(&self, gone: &[Gone]) -> Result<bool> {
        let state = self.state();
        let api = self.joined.client(&state.http);
        let log = &gone[0].log;
        let these: Vec<Gone> = gone.iter().filter(|g| g.log == *log).cloned().collect();
        let Ok(id) = serde_json::from_value::<LogId>(log.clone().into()) else { return Ok(false) };
        let (mut proofs, mut i) = (vec![], 0);
        while i < these.len() {
            // Those that follow one another come in one go. A page can end before all of them are in
            // it: then the rest is asked for again. Any the server doesn't have are gone already.
            let run = (i..these.len()).take_while(|j| these[*j].seq == these[i].seq + (*j - i) as u64).count();
            let page = match api.log::<Entry>(log, these[i].seq - 1, run).await {
                // An older copy of the server was put back, from before there was such a log.
                Err(e) if e.code() == Some("not_found") => {
                    state.chats.records_removed(&these)?;
                    return Ok(true);
                }
                page => page?,
            };
            for e in page.entries.iter().filter(|e| these[i..i + run].iter().any(|g| g.seq == e.seq) && !e.removed) {
                match self.with(|k| k.keys.remove(&id, e))? {
                    Ok(proof) => proofs.push(json!({ "seq": proof.seq, "blob": proof.blob })),
                    // Nobody would believe it yet.
                    Err(Error::Away) => return Ok(false),
                    Err(e) => {
                        odd("removing a record", &e);
                        return Ok(false);
                    }
                }
            }
            let through = page.entries.last().map_or(u64::MAX, |e| e.seq);
            i += these[i..i + run].iter().take_while(|g| g.seq <= through).count().max(1);
        }
        let files: Vec<String> = these.iter().filter_map(|g| g.file.clone()).collect();
        api.remove_records(log, &proofs, &files).await?;
        state.chats.records_removed(&these)?;
        log::info!(target: "bridge", "{} records of messages that are gone were removed", these.len());
        Ok(true)
    }
}

/// What an entry turned out to be.
enum Opened {
    Event(Event, Option<String>, Mark),
    Removed(Mark),
    /// There's nothing left of it.
    Lost(Mark),
    /// It can't be read: nor what follows, with `stop`.
    Not { stop: bool },
}

/// One log being read.
struct Reader {
    log: LogId,
    at: Mark,
    /// Messages of a chat from the phone's history, until what goes for all of them comes.
    held: Vec<(Noted, Value)>,
    /// How far the server's copy has been looked at.
    from: u64,
    asked: bool,
    /// When the record it's at was written.
    written: i64,
    /// It's one that another PC wrote (older.rs).
    pc: bool,
}

fn part(v: &Value) -> bool {
    v["type"] == "past" && v["more"] == true
}

/// Whether this belongs to the part of the history that's being put together.
fn goes_on(held: &[(Noted, Value)], event: &Event) -> bool {
    let Event::Service(v) = event else { return false };
    v["type"] == "past" && held.last().is_none_or(|(_, h)| h["past"]["chat"] == v["past"]["chat"])
}

/// A part of the history that lacks its end: its messages, without how the chat was.
fn cut_off(held: &mut Vec<(Noted, Value)>) -> Option<(Vec<Noted>, Value)> {
    let chat = held.last()?.1["past"]["chat"].clone();
    held.push((Noted { seq: held.last()?.0.seq, about: None, file: None }, json!({ "type": "past", "past": { "chat": chat, "messages": [] } })));
    let (mut noted, v) = together(held)?;
    noted.pop();
    Some((noted, v))
}

/// A part of the phone's history came as a record for each message, and one for the rest: puts
/// those together again. None while there's more to come.
fn together(held: &mut Vec<(Noted, Value)>) -> Option<(Vec<Noted>, Value)> {
    let (_, last) = held.last()?;
    if part(last) {
        return None;
    }
    let (noted, mut all): (Vec<Noted>, Vec<Value>) = std::mem::take(held).into_iter().unzip();
    let mut whole = all.pop()?;
    if !all.is_empty() && whole["type"] == "past" {
        let mut messages: Vec<Value> = all.into_iter().filter_map(|mut v| Some(v["past"]["messages"].get_mut(0)?.take())).collect();
        messages.extend(whole["past"]["messages"].as_array().cloned().unwrap_or_default());
        whole["past"]["messages"] = messages.into();
    }
    Some((noted, whole))
}

// ---------- what the rest of chat wants ----------

/// Something the user did, for a session: in the helper's words, and so is the answer.
pub async fn carry_out(acct: &str, op: &str, mut what: Value) -> Answer {
    let away = || "away".to_string();
    let engine = now().ok_or_else(away)?;
    let log = engine.inner().known.as_ref().and_then(|k| Some(k.status.as_ref()?.logs.iter().find(|h| h.account == acct)?.log.clone())).ok_or_else(away)?;
    let failed = |e: AppError| {
        log::warn!(target: "bridge", "a file for the bridge: {}", crate::scrub::scrub(&e.to_string()));
        "files".to_string()
    };
    // Pictures don't fit in a command.
    if let Some(images) = what["images"].as_array_mut() {
        for image in images {
            let Value::String(data) = image["data"].take() else { continue };
            let data = STANDARD.decode(data).map_err(|_| "other".to_string())?;
            let file = engine.put(&data, None).await.map_err(failed)?;
            image["file"] = serde_json::to_value(file).map_err(|_| "other".to_string())?;
            if let Some(o) = image.as_object_mut() {
                o.remove("data");
            }
        }
    }
    let mut got = engine.command(Op::Service { log, op: op.into(), what }).await?;
    if op == "download" {
        let file: StoredFile = serde_json::from_value(got["file"].take()).map_err(|_| "other".to_string())?;
        let data = engine.fetch(&file).await.map_err(failed)?.ok_or("files")?;
        // It goes by itself in an hour, too.
        let _ = engine.joined.client(&engine.state().http).delete_file(&file.id).await;
        return Ok(json!({ "data": STANDARD.encode(data) }));
    }
    Ok(got)
}

impl Engine {
    /// `log`: one of this PC's, that it stays with.
    async fn put(&self, data: &[u8], log: Option<&LogId>) -> Result<StoredFile> {
        let file = StoredFile::new(data.len() as u64);
        self.put_as(&file, data, log).await?;
        Ok(file)
    }

    async fn put_as(&self, file: &StoredFile, data: &[u8], log: Option<&LogId>) -> Result<()> {
        let state = self.state();
        let api = self.joined.client(&state.http);
        for (n, piece) in data.chunks(PIECE as usize).enumerate() {
            let sealed = file.seal(n as u64, piece).map_err(|e| other(&e.to_string()))?;
            api.put_piece(&file.id, n as u64, sealed, log.map(LogId::as_str)).await?;
        }
        Ok(())
    }
}

/// A picture the bridge has stored. None when it hasn't, or it isn't there any more.
pub async fn picture(state: &AppState, acct: &str, url: &str) -> Result<Option<Vec<u8>>> {
    let (Some(file), Some(engine)) = (state.chats.bridge_picture(acct, url)?, now()) else { return Ok(None) };
    engine.fetch(&file).await
}

/// An account that this PC was linked to itself may go on through the bridge now.
pub fn refresh() {
    if let Some(engine) = now() {
        engine.read.notify_one();
    }
}

/// Tries again after the service refused the bridge.
pub async fn connect(acct: &str) -> Result<()> {
    wake_if_off();
    carry_out(acct, "connect", json!({})).await.map(drop).map_err(|code| other(&service::words(service::of(acct), &code)))
}

fn wake_if_off() {
    if now().is_none() {
        wake();
    }
}

/// Something for the bridge to do, and the same as it goes out.
fn command(k: &Known, op: Op) -> std::result::Result<(Command, ToBridge), Error> {
    let c = k.line.make(&k.keys, op, clock::now())?;
    k.line.seal(&k.keys, &c).map(|sealed| (c, sealed))
}

/// How the bridge is doing with an account.
fn what<'a>(s: &'a Status, acct: &str) -> Option<&'a str> {
    s.logs.iter().find(|h| h.account == acct)?.now.first()?["type"].as_str()
}

/// An account that this PC is linked to itself goes on through the bridge. False when the bridge
/// doesn't have that phone: nothing has changed then.
///
/// Nothing may get lost on the way. So the bridge has to be getting what comes, in a log that this
/// PC can read, and this PC has to have all that came before (`let_go`).
pub async fn take_over(id: AccountId) -> Result<bool> {
    let _one = SETTLING.lock().await;
    let engine = now().ok_or_else(|| other(AWAY))?;
    let state = engine.state();
    let Some(a) = state.chats.link(service::name(id.provider), id.id)?.filter(|a| a.linked) else { return Err(other("This PC isn't linked to that phone.")) };
    if a.bridge.is_some() {
        return Ok(true);
    }
    let (bridge, status, trouble) = engine.with(|k| (k.id.clone(), k.status.clone(), k.trouble))?;
    let status = status.filter(|_| trouble.is_none()).ok_or_else(|| other(trouble.unwrap_or(AWAY)))?;
    // Before anybody scans a code for it, too.
    service::ready(id)?;
    if !state.chats.durable() {
        return Err(other("PeetMail can't write to its chat database at the moment. Restart PeetMail and try again."));
    }
    match what(&status, &a.acct) {
        Some("connected") => {}
        None | Some("loggedOut" | "oldCopy") => return Ok(false),
        Some(_) => return Err(other(&format!("Your chat bridge isn't getting messages from {} at the moment. Try again once it is.", service::title(id.provider)))),
    }
    engine.read_logs().await?;
    let log = status.logs.iter().find(|h| h.account == a.acct).map(|h| h.log.clone());
    let readable = match &log {
        Some(log) => !engine.inner().stuck.contains(log.as_str()) && state.chats.log_place(log)?.is_some_and(|p| p.acct.as_ref() == Some(&a.acct)),
        None => false,
    };
    if !readable {
        return Err(other("This PC can't read what your chat bridge wrote yet. Try again in a moment."));
    }
    // Nobody would know what came of one that's on its way out.
    let turn = crate::chat::sending(id);
    let Ok(_turn) = turn.try_lock() else { return Err(other("A message is still being sent. Try again in a moment.")) };
    service::let_go(id).await?;
    // It may have been deleted here once, and then linked again.
    let moved = state.chats.ignore_logs(&a.acct, false).and_then(|()| state.chats.link_through(id.id, &bridge));
    if !matches!(moved, Ok(true)) {
        // It was removed meanwhile, or the disk is full. Either way the phone has let go of this PC.
        let why = if moved.is_ok() { REMOVED } else { service::unlinked(id.provider) };
        let _ = state.chats.link_stopped(id.id, false, Some(("unlinked", why)));
        live::set_status(&engine.app, id, live::Phase::Problem, Some(why.into()));
        accounts_changed(&engine.app);
        return Err(moved.err().unwrap_or_else(|| other(why)));
    }
    live::set_status(&engine.app, id, live::Phase::Connecting, None);
    log::info!(target: "bridge", "an account goes on through the chat bridge");
    accounts_changed(&engine.app);
    // There may have been another connection since.
    if let Some(engine) = now() {
        {
            let mut inner = engine.inner();
            (inner.caught_up, inner.counted) = (false, false);
        }
        engine.tell();
        engine.read.notify_one();
    }
    Ok(true)
}

/// Starts linking a phone to the bridge. Returns the number `chat-link` events are about.
pub fn link(app: &AppHandle, which: Provider) -> Result<i64> {
    let engine = now().ok_or_else(|| other(AWAY))?;
    let state = app.state::<AppState>();
    if !state.chats.durable() {
        return Err(other("PeetMail can't write to its chat database at the moment, so it can't keep messages. Restart PeetMail and try again."));
    }
    let id = state.chats.new_link(service::name(which))?;
    let op = Op::Link { service: service::name(which).into(), stop: false };
    let Ok((command, sealed)) = engine.with(|k| self::command(k, op))? else {
        state.chats.link_gone(id)?;
        return Err(other(AWAY));
    };
    let about = command.id.clone();
    if let Some(old) = engine.inner().linking.replace(Linking { service: which, id, about: about.clone(), log: None }) {
        let _ = state.chats.link_gone(old.id);
    }
    let (tell, answer) = oneshot::channel();
    engine.waiting().insert(about.clone(), Waiting { tell, command });
    tauri::async_runtime::spawn(async move {
        let sent = engine.say(&sealed).await.is_ok();
        let got = if sent { tokio::time::timeout(Duration::from_secs(60), answer).await.ok().and_then(std::result::Result::ok).unwrap_or(Err("away".into())) } else { Err("away".into()) };
        engine.waiting().remove(&about);
        if let Err(code) = got {
            engine.not_linked(id, &if which == Provider::WhatsApp { service::unlinkable(which, &code).into() } else { service::words(which, &code) });
        }
    });
    Ok(id)
}

pub async fn cancel_link(id: i64) {
    let Some(engine) = now() else { return };
    let ours = engine.inner().linking.take_if(|l| l.id == id && l.log.is_none());
    if let Some(l) = ours {
        let _ = engine.state().chats.link_gone(id);
        let _ = engine.command(Op::Link { service: service::name(l.service).into(), stop: true }).await;
    }
}

// ---------- Settings ----------

/// Held while a bridge is added, paired again or removed, and while an account goes over to it.
static SETTLING: Turn<()> = Turn::const_new(());

/// For what mustn't happen meanwhile.
pub async fn settling() -> tokio::sync::MutexGuard<'static, ()> {
    SETTLING.lock().await
}

/// `broken_into`: nothing the bridge writes from now on is believed.
pub async fn pair(app: &AppHandle, broken_into: bool) -> Result<String> {
    let _one = SETTLING.lock().await;
    let engine = now().ok_or_else(|| other("PeetMail can't reach your sync server at the moment. Try again in a while."))?;
    let state = app.state::<AppState>();
    let api = engine.joined.client(&state.http);
    let token = if engine.look().await? {
        // Whatever isn't read by now won't be believed later.
        engine.read_logs().await?;
        drop_pairing(&engine).await?;
        if broken_into {
            engine.close_all().await?;
        }
        let id = engine.with(|k| k.id.clone())?;
        match api.add_container(&id).await {
            Err(e) if e.code() == Some("too_many_devices") => {
                engine.sign_out_spares(&id).await?;
                api.add_container(&id).await?
            }
            made => made?,
        }
    } else {
        let made = api.create_bridge().await?;
        engine.look().await?;
        made
    };
    for _ in 0..3 {
        let code = engine.change(|k| k.keys.pair(Token(token.token.clone()), crate::chat::now())).await?;
        // Unless another PC made keys at the same moment.
        if engine.with(|k| k.keys.stands(code.set()))? {
            let text = code.to_string();
            let p = Pairing { code: text.clone(), set: code.set(), device: token.device_id };
            state.chats.save_pairing(&engine.with(|k| k.id.clone())?, Some(&crate::secure::protect(&serde_json::to_vec(&p)?)?))?;
            engine.inner().pairing = Some(p);
            engine.tell();
            return Ok(text);
        }
    }
    api.revoke(token.device_id).await?;
    Err(other("Another PC is changing the keys of your chat bridge at the moment. Try again in a while."))
}

/// New keys, for when somebody else has the ones there are. They're on the server before this
/// returns, and the bridge gets them as soon as it's there.
pub async fn replace() -> Result<()> {
    let _one = SETTLING.lock().await;
    let engine = now().ok_or_else(|| other("PeetMail can't reach your sync server at the moment. Try again in a while."))?;
    if !engine.look().await? || engine.with(|k| k.keys.fingerprint().is_none())? {
        return Err(none());
    }
    drop_pairing(&engine).await?;
    for _ in 0..3 {
        let set = engine.change(|k| k.keys.replace(crate::chat::now())).await?.map_err(|_| none())?;
        // Unless another PC made keys at the same moment.
        if engine.with(|k| k.keys.stands(set))? {
            log::info!(target: "bridge", "new chat keys were made");
            engine.tell();
            engine.hand_over.notify_one();
            return Ok(());
        }
    }
    Err(other("Another PC is changing the keys of your chat bridge at the moment. Try again in a while."))
}

/// A code that's still waiting is worth nothing any more, at the server either.
async fn drop_pairing(engine: &Engine) -> Result<()> {
    let old = engine.inner().pairing.take();
    if let Some(old) = old {
        engine.change(|k| k.keys.cancel_pairing()).await?;
        let state = engine.state();
        match engine.joined.client(&state.http).revoke(old.device).await {
            // Another PC was quicker.
            Err(e) if e.code() == Some("not_found") => {}
            done => done?,
        }
        state.chats.save_pairing(&engine.with(|k| k.id.clone())?, None)?;
    }
    Ok(())
}

impl Engine {
    /// Closes every log where this PC has read it to.
    async fn close_all(&self) -> Result<()> {
        let state = self.state();
        let bridge = self.with(|k| k.id.clone())?;
        for l in self.joined.client(&state.http).logs().await?.into_iter().filter(|l| l.bridge == bridge && l.writer == "bridge") {
            let Ok(log) = serde_json::from_value::<LogId>(l.id.into()) else { continue };
            if let Some(p) = state.chats.log_place(&log)?.filter(|p| p.mark.seq > 0) {
                self.change(|k| k.keys.close(End { log, at: p.mark })).await?;
            }
        }
        Ok(())
    }

    /// Signs out containers that were made for a code nobody used: they never wrote anything.
    async fn sign_out_spares(&self, id: &str) -> Result<()> {
        let state = self.state();
        let api = self.joined.client(&state.http);
        let wrote: Vec<i64> = api.logs().await?.into_iter().map(|l| l.device).collect();
        for d in api.bridges().await?.into_iter().filter(|b| b.id == id).flat_map(|b| b.devices).filter(|d| !d.connected && !wrote.contains(&d.id)) {
            api.revoke(d.id).await?;
        }
        Ok(())
    }
}

pub async fn cancel_pairing(app: &AppHandle) -> Result<()> {
    let _one = SETTLING.lock().await;
    let engine = now().ok_or_else(|| other(AWAY))?;
    drop_pairing(&engine).await?;
    if engine.with(|k| k.keys.fingerprint().is_none())? {
        // There never was one.
        let state = app.state::<AppState>();
        engine.joined.client(&state.http).remove_bridge(&engine.with(|k| k.id.clone())?).await?;
        state.chats.forget_bridge()?;
        engine.inner().known = None;
    }
    engine.tell();
    Ok(())
}

/// Returns what the user still has to do, if anything.
pub async fn remove(state: &AppState) -> Result<Option<String>> {
    let _one = SETTLING.lock().await;
    let engine = now().ok_or_else(|| other("PeetMail can't reach your sync server at the moment. Try again in a while."))?;
    // The phone would keep listing a device that isn't there.
    let mut silent: Vec<&str> = vec![];
    for a in bridged(state).into_iter().filter(|a| a.linked) {
        if !matches!(tokio::time::timeout(Duration::from_secs(20), carry_out(&a.acct, "unlink", json!({}))).await, Ok(Ok(_))) {
            silent.push(service::title(service::of(&a.acct)));
        }
    }
    // What had been written by then, this PC still gets.
    engine.read_logs().await?;
    if let Err(e) = engine.read_older().await {
        log::warn!(target: "bridge", "older messages: {}", crate::scrub::scrub(&e.to_string()));
    }
    engine.joined.client(&state.http).remove_bridge(&engine.with(|k| k.id.clone())?).await?;
    engine.gone()?;
    engine.inner().known = None;
    engine.tell();
    log::info!(target: "bridge", "the chat bridge was removed");
    wake();
    Ok((!silent.is_empty()).then(|| format!("{} didn't confirm that it let go of the bridge. On your phone, look there under Settings → Linked devices, and unlink it if it's still on the list.", silent.join(" and "))))
}

/// The account a session belongs to comes through a bridge: its name in the store.
pub fn of(state: &AppState, id: i64) -> Option<String> {
    bridged(state).into_iter().find(|a| a.id == id).map(|a| a.acct)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noted(seq: u64) -> Noted {
        Noted { seq, about: None, file: None }
    }

    #[test]
    fn a_part_of_the_history_is_put_together_again() {
        let one = |n: u64| json!({ "type": "past", "more": true, "past": { "chat": "c", "messages": [{ "at": n }] } });
        let mut held = vec![(noted(1), one(1))];
        assert_eq!(together(&mut held), None);
        held.push((noted(3), one(3)));
        assert_eq!(together(&mut held), None);
        held.push((noted(4), json!({ "type": "past", "past": { "chat": "c", "messages": [], "last": true, "done": 1 } })));
        let (all, v) = together(&mut held).unwrap();
        assert_eq!(all, [noted(1), noted(3), noted(4)]);
        assert_eq!(v, json!({ "type": "past", "past": { "chat": "c", "messages": [{ "at": 1 }, { "at": 3 }], "last": true, "done": 1 } }));
        assert!(held.is_empty());
        // The server lost the end of one: its messages are still wanted.
        let message = Event::Service(json!({ "type": "message" }));
        held.extend([(noted(1), one(1)), (noted(2), one(2))]);
        assert!(goes_on(&held, &Event::Service(one(3))) && !goes_on(&held, &message) && !goes_on(&held, &Event::Missing { from: 3, to: 4 }));
        assert!(!goes_on(&held, &Event::Service(json!({ "type": "past", "more": true, "past": { "chat": "d", "messages": [] } }))), "another chat's");
        assert_eq!(cut_off(&mut held), Some((vec![noted(1), noted(2)], json!({ "type": "past", "past": { "chat": "c", "messages": [{ "at": 1 }, { "at": 2 }] } }))));
        assert!(held.is_empty() && cut_off(&mut held).is_none());
        held.push((noted(5), json!({ "type": "message" })));
        assert_eq!(together(&mut held), Some((vec![noted(5)], json!({ "type": "message" }))));
    }
}
