//! One linked WhatsApp account: what arrives, and how it's going.
//!
//! The library in PeetMail says what happens (bridge/whatsapp/), or a chat bridge does, in the
//! same words (`say::Event`). Here that's stored. WhatsApp hands a message over once: it's told
//! that one arrived only when it's in chat.db, and none is accepted while that can't be written to.
//!
//! It stops for good at any sign that WhatsApp doesn't want it there: logged out, restricted,
//! or replaced. Only the user starts it again.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use peetmail_whatsapp::device::{Device, Host, PartKey, GROUP_AGAIN};
use peetmail_whatsapp::keys::{Sealed, Vault};
use peetmail_whatsapp::say::{self, why, Event, Group, Incoming};
use peetmail_whatsapp::{built, Fault};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, Notify};
use whatsapp_rust::async_trait;
use whatsapp_rust::store::SqliteStore;
use whatsapp_rust::waproto::whatsapp as wa;

use super::db::{acct_of, muting, Read};
use super::parse::Me;
use super::wire::{self, Wire};
use super::{account, SERVICE};
use crate::chat::bridge;
use crate::chat::kept::Called;
use crate::chat::live::{self, Phase};
use crate::chat::names::{plain, token};
use crate::chat::phone::{self, EVENT_LINK};
use crate::chat::signal::wire::Line;
use crate::error::{AppError, Result};
use crate::state::AppState;

/// Between looking up one group and the next.
const GROUP_PAUSE: Duration = Duration::from_secs(1);
/// How long what changed is gathered before the window hears of it, while there's a lot.
const GATHERED: Duration = Duration::from_millis(300);

pub const UNLINKED: &str = "This PC isn't linked to your phone any more. Your messages are still here; link it again to send and receive.";
const STRANGERS: &str = "WhatsApp has stopped you from writing to people who haven't written to you, for now. Your other chats work.";
const GETTING: &str = "Getting your chats from your phone. Keep WhatsApp open there.";

static SESSIONS: LazyLock<Mutex<HashMap<i64, Arc<Session>>>> = LazyLock::new(Mutex::default);

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn sessions() -> MutexGuard<'static, HashMap<i64, Arc<Session>>> {
    locked(&SESSIONS)
}

pub fn session(id: i64) -> Option<Arc<Session>> {
    sessions().get(&id).cloned()
}

/// The one being linked at the moment.
fn linking() -> Option<Arc<Session>> {
    sessions().values().find(|s| s.who.get().is_none()).cloned()
}

/// The account a session turned out to be for.
struct Who {
    acct: String,
    me: Me,
}

pub struct Session {
    pub id: i64,
    this: Weak<Session>,
    app: AppHandle,
    /// Only what arrives from here on is announced.
    began: i64,
    who: OnceLock<Who>,
    /// Settling who it is happens once, however many ask at the same time.
    settling: Mutex<()>,
    wire: OnceLock<Wire>,
    over: AtomicBool,
    /// Wakes whoever listens to the chat bridge, to stop.
    ending: Notify,
    /// Held while saying how it's going, so nothing is said once it's over.
    saying: Mutex<()>,
    /// Connected at the moment.
    up: AtomicBool,
    /// Everything that was waiting for this PC when it connected is here.
    caught_up: AtomicBool,
    /// How the history is coming, while it is.
    history: Mutex<Option<String>>,
    /// This PC is asking WhatsApp to let go of it.
    letting_go: AtomicBool,
    /// When groups were looked up in this run.
    asked: Mutex<HashMap<String, Instant>>,
    /// Held by whoever is looking one up, and for a while after.
    looking: tokio::sync::Mutex<()>,
    /// Counts changes to names, so a flood of them reaches the window once.
    renamed: AtomicU64,
    /// Chats that the history has changed, and the window doesn't know yet.
    changed: Mutex<Option<Vec<String>>>,
    /// Until when the user mustn't write to people who haven't written to them.
    strangers: AtomicI64,
}

/// Connects every linked account. Called once, at startup.
pub fn start(app: &AppHandle) {
    let state = app.state::<AppState>();
    let accounts = match state.chats.abandoned_links(SERVICE).and_then(|_| state.chats.links(SERVICE)) {
        Ok(accounts) => accounts,
        Err(e) => return log::error!("WhatsApp: {e}"),
    };
    // A session's file holds keys: none stays without a link of this PC's own that's still good.
    if state.chats.durable_if_used() {
        let old = state.chats.dir().map(|d| phone::files(&d, SERVICE)).unwrap_or_default();
        old.into_iter().filter(|id| !accounts.iter().any(|a| a.linked && a.bridge.is_none() && a.id == *id)).for_each(|id| {
            phone::remove_file(app, SERVICE, id);
        });
    }
    for a in accounts {
        // That's for the bridge to say (chat/bridge).
        if a.bridge.is_some() {
            continue;
        }
        match a.stopped {
            // Whatever the reason, only the user starts it again.
            Some((_, detail)) => live::set_status(app, account(a.id), Phase::Problem, Some(detail)),
            None => connect(app, a.id),
        }
    }
}

/// Connects an account that's linked. Does nothing when it already is.
pub fn connect(app: &AppHandle, id: i64) {
    if session(id).is_some() {
        return;
    }
    let state = app.state::<AppState>();
    let who = state.chats.link(SERVICE, id).and_then(|a| {
        let a = a.ok_or_else(|| AppError::Other("that account isn't linked".into()))?;
        Ok((Who { me: state.chats.wa_me(&a.acct)?, acct: a.acct }, a.bridge.is_some()))
    });
    let (who, bridged) = match who {
        Ok(who) => who,
        Err(e) => return log::error!("WhatsApp: {e}"),
    };
    if !bridged {
        let _ = state.chats.link_stopped(id, true, None);
    }
    live::set_status(app, account(id), Phase::Connecting, None);
    run(app, id, Some(who));
}

/// Starts linking a phone, or shows where that's got to. Returns the number `chat-link` events
/// are about.
pub fn link(app: &AppHandle) -> Result<i64> {
    if let Some(s) = linking() {
        s.cancel();
    }
    let state = app.state::<AppState>();
    if !state.chats.durable() {
        return Err(AppError::Other("PeetMail can't write to its chat database at the moment, so it can't keep WhatsApp messages. Restart PeetMail and try again.".into()));
    }
    let id = state.chats.new_link(SERVICE)?;
    run(app, id, None);
    Ok(id)
}

/// PeetMail is closing: lets every connection write down where it was.
pub fn quit() {
    let devices: Vec<Arc<Device>> = sessions().values().filter_map(|s| s.device().cloned()).collect();
    if devices.is_empty() {
        return;
    }
    let all = async {
        let mut closing = tokio::task::JoinSet::new();
        for d in devices {
            closing.spawn(async move { d.close().await });
        }
        closing.join_all().await;
    };
    let _ = tauri::async_runtime::block_on(async { tokio::time::timeout(Duration::from_secs(3), all).await });
}

/// Gives up linking a phone, if it's still that attempt.
pub fn cancel_link(id: i64) {
    if let Some(s) = linking().filter(|s| s.id == id) {
        s.cancel();
    }
}

fn run(app: &AppHandle, id: i64, who: Option<Who>) {
    let s = Arc::new_cyclic(|this| Session {
        id,
        this: this.clone(),
        app: app.clone(),
        // To the second, which is all WhatsApp says of a message.
        began: crate::chat::now() / 1000 * 1000,
        who: who.map_or_else(OnceLock::new, OnceLock::from),
        settling: Mutex::default(),
        wire: OnceLock::new(),
        over: AtomicBool::new(false),
        ending: Notify::new(),
        saying: Mutex::default(),
        up: AtomicBool::new(false),
        caught_up: AtomicBool::new(false),
        history: Mutex::default(),
        letting_go: AtomicBool::new(false),
        asked: Mutex::default(),
        looking: tokio::sync::Mutex::default(),
        renamed: AtomicU64::new(0),
        changed: Mutex::default(),
        strangers: AtomicI64::new(0),
    });
    sessions().insert(id, s.clone());
    if let Some(acct) = bridge::of(&app.state::<AppState>(), id) {
        let line = Arc::new(Line::default());
        let _ = s.wire.set(Wire::Bridge(line.clone()));
        tauri::async_runtime::spawn(s.listen(line, acct));
        return;
    }
    tauri::async_runtime::spawn(async move {
        if let Err(e) = s.clone().open().await {
            log::error!("WhatsApp: starting: {}", crate::crash::without_numbers(&e.to_string()));
            s.stop("failed", "PeetMail couldn't open its WhatsApp session. Restart PeetMail; if that doesn't help, link your phone again.", true);
        }
    });
}

/// Where the session's keys go: chat.db, encrypted like a saved sign-in.
struct InStore(AppHandle, i64);

impl Vault for InStore {
    fn load(&self) -> std::result::Result<Option<Vec<u8>>, Fault> {
        let sealed = self.0.state::<AppState>().chats.link_keys(self.1)?;
        Ok(sealed.map(|s| crate::secure::unprotect(&s)).transpose()?)
    }
    fn save(&self, keys: &[u8]) -> std::result::Result<(), Fault> {
        Ok(self.0.state::<AppState>().chats.save_link_keys(self.1, &crate::secure::protect(keys)?)?)
    }
}

/// What the library in this PeetMail has to say.
#[async_trait]
impl Host for Session {
    async fn hear(&self, event: Event) -> std::result::Result<(), Fault> {
        self.me()?.on_event(event).await.map_err(Into::into)
    }
    async fn keep(&self, event: Event) -> std::result::Result<(), Fault> {
        self.hear(event).await
    }
    async fn arrived(&self, messages: Vec<Incoming>) -> std::result::Result<(), Fault> {
        self.me()?.store(messages).await.map_err(Into::into)
    }
    async fn part(&self, key: PartKey, data: Vec<u8>) -> std::result::Result<(), Fault> {
        self.me()?.blocking(move |s| s.state().chats.wa_part(s.id, &key, &data)).await.map_err(Into::into)
    }
    async fn part_done(&self, key: PartKey) -> std::result::Result<(), Fault> {
        self.me()?.blocking(move |s| s.state().chats.wa_part_done(s.id, &key)).await.map_err(Into::into)
    }
    async fn unfinished(&self) -> std::result::Result<Vec<(PartKey, Vec<u8>)>, Fault> {
        self.me()?.blocking(|s| s.state().chats.wa_parts(s.id)).await.map_err(Into::into)
    }
    async fn part_tried(&self, key: PartKey) -> std::result::Result<bool, Fault> {
        self.me()?.blocking(move |s| s.state().chats.wa_part_tried(s.id, &key)).await.map_err(Into::into)
    }
}

impl Session {
    fn state(&self) -> tauri::State<'_, AppState> {
        self.app.state()
    }

    fn me(&self) -> Result<Arc<Self>> {
        self.this.upgrade().filter(|s| !s.is_over()).ok_or_else(|| AppError::Other("this session is over".into()))
    }

    fn is_over(&self) -> bool {
        self.over.load(Ordering::SeqCst)
    }

    pub fn wire(&self) -> Option<&Wire> {
        self.wire.get()
    }

    fn device(&self) -> Option<&Arc<Device>> {
        match self.wire.get() {
            Some(Wire::Phone(d)) => Some(d),
            _ => None,
        }
    }

    /// Connects to WhatsApp from here.
    async fn open(self: Arc<Self>) -> std::result::Result<(), Fault> {
        let (me, known): (Arc<dyn Host>, bool) = (self.clone(), self.who.get().is_some());
        let host = Arc::downgrade(&me);
        #[cfg(debug_assertions)]
        let stand_in = crate::testenv::get("PEETMAIL_WHATSAPP_URL").map(|url| Device::fake(peetmail_whatsapp::fake::Phone::new(url, self.id), known, host.clone()));
        #[cfg(not(debug_assertions))]
        let stand_in: Option<Arc<Device>> = None;
        let device = match stand_in {
            Some(d) => d,
            None => {
                let path = phone::file(&self.app, SERVICE, self.id)?;
                let store = SqliteStore::open(&path.to_string_lossy()).await?;
                Device::open(Sealed::new(store, Arc::new(InStore(self.app.clone(), self.id))), "PeetMail", known, host).await?
            }
        };
        let _ = self.wire.set(Wire::Phone(device.clone()));
        // Ended while it was starting.
        if !self.is_over() {
            device.start();
        }
        if self.is_over() {
            self.retire(false, !known);
        }
        Ok(())
    }

    /// Hears from the chat bridge, for as long as the session lasts.
    async fn listen(self: Arc<Self>, line: Arc<Line>, acct: String) {
        while !self.is_over() {
            let (r, mut w) = tokio::io::split(bridge::end(self.id, acct.clone()));
            let (out, mut lines) = mpsc::unbounded_channel::<String>();
            line.attach(Some(out));
            let writer = tauri::async_runtime::spawn(async move {
                while let Some(line) = lines.recv().await {
                    if w.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                }
                let _ = w.shutdown().await;
            });
            let mut said = BufReader::new(r).lines();
            loop {
                let got = tokio::select! {
                    got = said.next_line() => got,
                    () = self.ending.notified() => break,
                };
                let Ok(Some(text)) = got else { break };
                self.heard(&line, &text).await;
                if self.is_over() {
                    break;
                }
            }
            line.attach(None);
            let _ = writer.await;
            self.up.store(false, Ordering::SeqCst);
        }
    }

    async fn heard(self: &Arc<Self>, line: &Line, text: &str) {
        let Ok(mut v) = serde_json::from_str::<Value>(text) else { return };
        if v.get("re").is_some() {
            return line.answered(&mut v);
        }
        if v["type"] == "bridge" {
            // It isn't connected to WhatsApp. Why, if it isn't just a moment.
            self.up.store(false, Ordering::SeqCst);
            let words = v["words"].as_str().map(String::from);
            return self.say(if words.is_some() { Phase::Problem } else { Phase::Connecting }, words);
        }
        // It says that once this PC has read all there is.
        if v["type"] == "history" && !self.caught_up.swap(true, Ordering::SeqCst) {
            self.name_groups();
        }
        let tell = v["tell"].as_u64();
        let done = match serde_json::from_value::<Event>(v) {
            Ok(event) => self.on_event(event).await.inspect_err(|e| log::error!("WhatsApp: something wasn't stored: {}", crate::crash::without_numbers(&e.to_string()))).is_ok(),
            Err(e) => {
                // From a newer one. It would be told again for ever.
                log::error!("WhatsApp: something wasn't understood: {}", crate::crash::without_numbers(&e.to_string()));
                true
            }
        };
        if let Some(n) = tell {
            // Nobody hears a word of it when that comes after the end.
            line.settle(n, done && !self.is_over());
        }
    }

    /// Work on chat.db, off the async threads.
    async fn blocking<T: Send + 'static>(self: &Arc<Self>, f: impl FnOnce(&Self) -> Result<T> + Send + 'static) -> Result<T> {
        let s = self.clone();
        let work = move || if s.is_over() { Err(AppError::Other("this session is over".into())) } else { f(&s) };
        tokio::task::spawn_blocking(work).await.map_err(|e| AppError::Other(e.to_string()))?
    }

    /// The phone has said yes.
    async fn settle(self: &Arc<Self>, me: Me) -> Result<()> {
        let new = self
            .blocking(move |s| {
                let _one = locked(&s.settling);
                if s.who.get().is_some() {
                    return Ok(None);
                }
                if s.is_over() {
                    return Err(AppError::Other("linking was cancelled".into()));
                }
                let old = s.state().chats.wa_linked(s.id, &me)?;
                let _ = s.who.set(Who { acct: acct_of(&me.pn), me });
                Ok(Some(old))
            })
            .await?;
        let Some(old) = new else { return Ok(()) };
        if let Some(old) = old {
            // The same phone, linked again: what it had carries on here.
            let before = sessions().remove(&old);
            match before {
                Some(before) => {
                    before.finish();
                    before.retire(true, true);
                }
                None => {
                    let app = self.app.clone();
                    tauri::async_runtime::spawn(async move { phone::delete_file(&app, SERVICE, old).await });
                }
            }
            live::set_status(&self.app, account(old), Phase::Off, None);
        }
        *locked(&self.history) = Some(GETTING.into());
        self.say(Phase::Connecting, None);
        let _ = self.app.emit(EVENT_LINK, json!({ "id": self.id, "state": "done", "accountId": account(self.id) }));
        Ok(())
    }

    /// How it's going, unless it's over: then what was said last stands.
    fn say(&self, phase: Phase, detail: Option<String>) {
        let _turn = locked(&self.saying);
        if self.who.get().is_some() && !self.is_over() {
            let besides = || locked(&self.history).clone().or_else(|| self.no_strangers().then(|| STRANGERS.into()));
            let detail = detail.or_else(|| besides().filter(|d| phase == Phase::Live || d == GETTING));
            live::set_status(&self.app, account(self.id), phase, detail);
        }
    }

    fn say_again(&self) {
        self.say(if self.up.load(Ordering::SeqCst) { Phase::Live } else { Phase::Connecting }, None);
    }

    fn connected(&self, up: bool) {
        self.up.store(up, Ordering::SeqCst);
        if !up {
            self.caught_up.store(false, Ordering::SeqCst);
        }
        let mut history = locked(&self.history);
        if up && history.as_deref() == Some(GETTING) {
            *history = None;
        }
        drop(history);
        self.say_again();
    }

    /// From here on nothing more is stored or said. False when that was so already.
    fn finish(&self) -> bool {
        let _turn = locked(&self.saying);
        if let Some(d) = self.device() {
            d.end();
        }
        !self.over.swap(true, Ordering::SeqCst)
    }

    /// Closes the connection; first takes this device off the phone's list, with `leave`, and
    /// after it deletes the session's file, with `delete`.
    fn retire(&self, leave: bool, delete: bool) {
        let (wire, app, id) = (self.wire().cloned(), self.app.clone(), self.id);
        self.ending.notify_one();
        // Not from inside what the device is telling, which it waits for.
        tauri::async_runtime::spawn(async move {
            if let Some(Wire::Phone(device)) = wire {
                let line = device.line().cloned();
                if let Some(line) = line.as_ref().filter(|_| leave) {
                    line.unlink().await;
                }
                let released = line.as_ref().and_then(|l| l.released());
                drop(line);
                let _ = tokio::time::timeout(Duration::from_secs(10), device.close()).await;
                drop(device);
                if let Some(released) = released.filter(|_| delete) {
                    let _ = tokio::time::timeout(Duration::from_secs(10), released.wait()).await;
                }
            }
            if delete {
                phone::delete_file(&app, SERVICE, id).await;
            }
        });
    }

    /// Linking was given up. Too late once the phone's account is known: then it's linked.
    fn cancel(&self) {
        {
            let _one = locked(&self.settling);
            if self.who.get().is_some() {
                return;
            }
            self.finish();
            let _ = self.state().chats.link_gone(self.id);
        }
        sessions().remove(&self.id);
        // The phone may have said yes a moment ago: off its list again.
        self.retire(self.device().and_then(|d| d.line()).is_some_and(|l| l.paired()), true);
    }

    /// Ends it without a word: the account is going, or what it came through is.
    pub fn end(&self) {
        self.finish();
        sessions().remove(&self.id);
        self.retire(false, true);
    }

    /// Whether everything that's only for this PC is here.
    pub fn ready(&self) -> Result<()> {
        let no = |words: &str| Err(AppError::Other(words.into()));
        if !self.up.load(Ordering::SeqCst) {
            return no("PeetMail isn't connected to WhatsApp at the moment, so messages may be waiting for this PC. Try again once it is.");
        }
        if !self.caught_up.load(Ordering::SeqCst) {
            return no("This PC is still getting new messages. Try again in a moment.");
        }
        if locked(&self.history).is_some() || !self.state().chats.wa_parts(self.id)?.is_empty() {
            return no("This PC doesn't have all your older messages from your phone yet. Try again when they're here. To do without them, unlink this PC with the button beside your number.");
        }
        Ok(())
    }

    /// Takes this PC off the phone's list and ends it, because the chat bridge has that phone
    /// too. Only once nothing is waiting for this PC any more: what came before the bridge was
    /// linked, nobody else gets. An error leaves all as it was.
    pub async fn let_go(&self) -> Result<()> {
        self.ready()?;
        if !self.unlink().await {
            // The library is done after that, whatever WhatsApp did. A new connection goes on with the
            // same session, and if it has been unlinked after all, that's when it hears so.
            self.finish();
            sessions().remove(&self.id);
            if let Some(d) = self.device().cloned() {
                let released = d.line().and_then(|l| l.released());
                let _ = tokio::time::timeout(Duration::from_secs(10), d.close()).await;
                drop(d);
                if let Some(released) = released {
                    let _ = tokio::time::timeout(Duration::from_secs(10), released.wait()).await;
                }
            }
            connect(&self.app, self.id);
            return Err(AppError::Other("WhatsApp didn't confirm it, so this PC is still linked itself. Try again in a while.".into()));
        }
        self.end();
        Ok(())
    }

    /// Asks WhatsApp to take this device off the phone's list. Whether it has.
    pub async fn unlink(&self) -> bool {
        let Some(wire) = self.wire() else { return false };
        self.letting_go.store(true, Ordering::SeqCst);
        let confirmed = wire.unlink().await;
        self.letting_go.store(false, Ordering::SeqCst);
        confirmed
    }

    /// Ends it, and it stays that way until the user does something about it. `linked` says
    /// whether the phone still has this device on its list.
    fn stop(&self, code: &str, words: &str, linked: bool) {
        if !self.finish() {
            return;
        }
        log::warn!("WhatsApp stopped: {code}");
        // If it's being settled whose it is, that comes first.
        drop(locked(&self.settling));
        if self.who.get().is_none() {
            let _ = self.app.emit(EVENT_LINK, json!({ "id": self.id, "state": "failed", "error": words }));
            return self.cancel();
        }
        if let Err(e) = self.state().chats.link_stopped(self.id, linked, Some((code, words))) {
            log::error!("WhatsApp: {e}");
        }
        sessions().remove(&self.id);
        self.retire(false, !linked);
        live::set_status(&self.app, account(self.id), Phase::Problem, Some(words.into()));
        if !linked {
            // If the chat bridge has that phone too, it goes on from there.
            bridge::refresh();
        }
    }

    fn who(&self) -> Result<&Who> {
        self.who.get().ok_or_else(|| AppError::Other("not linked yet".into()))
    }

    /// Stores messages, and only then says so, to the window and the user.
    async fn store(self: &Arc<Self>, messages: Vec<Incoming>) -> Result<()> {
        if messages.is_empty() {
            return Ok(());
        }
        self.blocking(move |s| {
            let (who, state) = (s.who()?, s.writable()?);
            let changed = state.chats.wa_receive(&who.acct, &who.me, &messages)?;
            if !changed.is_empty() {
                s.tell(&changed);
                live::announce(&s.app, account(s.id), &who.acct, s.began);
            }
            Ok(())
        })
        .await
        .inspect_err(|e| log::error!("WhatsApp: a message wasn't stored: {e}"))?;
        self.name_groups();
        Ok(())
    }

    fn writable(&self) -> Result<tauri::State<'_, AppState>> {
        let state = self.state();
        if state.chats.durable() { Ok(state) } else { Err(AppError::Other("chat.db can't be written to".into())) }
    }

    /// A chat out of the phone's history.
    async fn past(self: &Arc<Self>, past: say::Past) -> Result<()> {
        let changed = self
            .blocking(move |s| {
                let (who, state) = (s.who()?, s.writable()?);
                let h = built!(wa::HistorySync { conversations: vec![past.into_conversation()] });
                state.chats.wa_history(&who.acct, &who.me, &h)
            })
            .await?;
        if changed.is_empty() {
            return Ok(());
        }
        // There are as many of these as there are chats.
        let first = {
            let mut all = locked(&self.changed);
            let first = all.is_none();
            all.get_or_insert_default().extend(changed);
            first
        };
        if first {
            let s = self.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(GATHERED).await;
                let all = locked(&s.changed).take().unwrap_or_default();
                let _ = s.blocking(move |s| {
                    s.tell(&all);
                    Ok(())
                })
                .await;
                s.name_groups();
            });
        }
        Ok(())
    }

    /// Shows the window the chats as they are now.
    pub fn tell(&self, changed: &[String]) {
        let Ok(who) = self.who() else { return };
        match self.state().chats.chats(&who.acct) {
            Ok(chats) => live::tell_window(&self.app, account(self.id), chats, changed),
            Err(e) => log::error!("WhatsApp: {e}"),
        }
    }

    /// Does something to chat.db that changes how these chats look.
    async fn change(self: &Arc<Self>, f: impl FnOnce(&Who, &AppState) -> Result<Vec<String>> + Send + 'static) -> Result<()> {
        self.blocking(move |s| {
            let changed = f(s.who()?, &*s.writable()?)?;
            if !changed.is_empty() {
                s.tell(&changed);
            }
            Ok(())
        })
        .await
    }

    async fn called(self: &Arc<Self>, people: Vec<say::Person>) -> Result<()> {
        let aliases: Vec<(String, String)> = people.iter().filter_map(|p| Some((p.lid.clone()?, p.id.clone()))).collect();
        let people: Vec<Called> = people.into_iter().map(|p| Called { id: p.id, saved: p.saved, push: p.push, number: None }).collect();
        self.blocking(move |s| s.writable()?.chats.wa_call(&s.who()?.acct, &people, &aliases)).await?;
        // Right after linking there are as many of these as there are contacts.
        let turn = self.renamed.fetch_add(1, Ordering::SeqCst) + 1;
        let s = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(700)).await;
            if s.renamed.load(Ordering::SeqCst) == turn {
                let _ = s.blocking(|s| {
                    s.tell(&[]);
                    Ok(())
                })
                .await
                .inspect_err(|e| log::error!("WhatsApp: {e}"));
            }
        });
        Ok(())
    }

    /// Asks what a group is called, once, for groups that have come up without a name.
    fn name_groups(self: &Arc<Self>) {
        let s = self.clone();
        tauri::async_runtime::spawn(async move {
            let Ok(who) = s.who() else { return };
            for id in s.state().chats.wa_nameless(&who.acct).unwrap_or_default() {
                s.look_at_group(&id).await;
            }
        });
    }

    pub async fn look_at_group(self: &Arc<Self>, id: &str) {
        let Some(wire) = self.wire() else { return };
        let asked = || locked(&self.asked);
        // In what a PC still has to read from the chat bridge, the name may be next.
        let reading = matches!(wire, Wire::Bridge(_)) && !self.caught_up.load(Ordering::SeqCst);
        let lately = |id: &str| asked().get(id).is_some_and(|at| at.elapsed() < GROUP_AGAIN);
        if lately(id) || reading || !self.up.load(Ordering::SeqCst) {
            return;
        }
        // One after another, whoever wants to know, never a volley.
        let _turn = self.looking.lock().await;
        if self.is_over() || lately(id) {
            return;
        }
        asked().insert(id.into(), Instant::now());
        match wire.group(id).await {
            Ok(group) => {
                let done = self.change(move |who, state| {
                    state.chats.wa_group(&who.acct, &who.me, &group)?;
                    Ok(vec![group.id])
                });
                if let Err(e) = done.await {
                    log::error!("WhatsApp: {e}");
                }
            }
            Err(_) => log::warn!("WhatsApp: a group's name isn't known"),
        }
        tokio::time::sleep(GROUP_PAUSE).await;
    }

    async fn group_changed(self: &Arc<Self>, c: say::Change) -> Result<()> {
        let names = |p: &[String]| p.iter().map(|p| token(p)).collect::<Vec<_>>().join(", ");
        let who = c.by.as_deref().map_or_else(|| "Someone".into(), token);
        let text = if let Some(subject) = &c.subject {
            format!("{who} renamed the group to {}", plain(subject))
        } else if !c.came.is_empty() {
            format!("{who} added {}", names(&c.came))
        } else if !c.left.is_empty() {
            if c.by.as_ref().is_some_and(|by| c.left == [by.clone()]) { format!("{who} left") } else { format!("{who} removed {}", names(&c.left)) }
        } else {
            String::new()
        };
        let group = Group { id: c.chat.clone(), subject: c.subject, people: None, vanish: c.vanish };
        self.change(move |who, state| {
            state.chats.wa_group(&who.acct, &who.me, &group)?;
            if !(c.came.is_empty() && c.left.is_empty()) {
                state.chats.wa_members(&who.acct, &who.me, &c.chat, &c.came, &c.left)?;
            }
            if !text.is_empty() {
                state.chats.wa_event(&who.acct, &c.chat, &c.id, c.at, c.by.as_deref().unwrap_or(&c.chat), text)?;
            }
            Ok(vec![c.chat])
        })
        .await
    }

    async fn on_event(self: &Arc<Self>, event: Event) -> Result<()> {
        match event {
            Event::Code { code } => match phone::square(&code) {
                Some((size, path)) => drop(self.app.emit(EVENT_LINK, json!({ "id": self.id, "state": "code", "size": size, "path": path }))),
                None => self.stop("failed", "PeetMail couldn't draw the code to scan.", false),
            },
            Event::Failed { why } => self.stop("failed", unlinkable(&why), false),
            Event::Linked { me } => self.settle(me).await?,
            Event::Connected => {
                self.connected(true);
                // Messages can come in before that.
                self.name_groups();
            }
            Event::Disconnected => self.connected(false),
            Event::CaughtUp => self.caught_up.store(true, Ordering::SeqCst),
            // The library says so whatever WhatsApp answered (`unlink`).
            Event::LoggedOut if self.letting_go.load(Ordering::SeqCst) => {}
            Event::LoggedOut => self.stop("unlinked", UNLINKED, false),
            Event::Refused { why, until } => self.stop(&why, &refused(&why, until, false), true),
            Event::History { state, progress } => {
                *locked(&self.history) = match (state.as_str(), progress) {
                    ("fetching", Some(p)) => Some(format!("Getting your messages from your phone: {p}%")),
                    ("fetching", None) => Some("Getting your messages from your phone…".into()),
                    ("failed", _) => Some("Some of your older messages didn't arrive from your phone. That's tried again within the hour.".into()),
                    _ => None,
                };
                self.say_again();
            }
            Event::Restricted { until } => {
                self.strangers.store(until.unwrap_or(0), Ordering::SeqCst);
                self.say_again();
            }

            Event::Message { message } => self.store(vec![*message]).await?,
            Event::Past { past, .. } => self.past(*past).await?,
            Event::Unreadable { message, once } => self.change(move |who, state| Ok(state.chats.wa_unreadable(&who.acct, &who.me, &message, once)?.into_iter().collect())).await?,
            Event::Read { chat, messages, until } => {
                let read = until.map_or(Read::These(messages), Read::Until);
                self.change(move |who, state| Ok(state.chats.wa_read(&who.acct, &chat, &read)?.into_iter().collect())).await?;
            }
            Event::Unread { chat } => {
                self.change(move |who, state| {
                    let chat = state.chats.chat_id_now(&who.acct, &chat)?;
                    state.chats.set_unread(&who.acct, &chat, true)?;
                    Ok(vec![chat])
                })
                .await?;
            }
            Event::People { people } => self.called(people).await?,
            Event::Group { group } => {
                self.change(move |who, state| {
                    state.chats.wa_group(&who.acct, &who.me, &group)?;
                    Ok(vec![group.id])
                })
                .await?;
            }
            Event::Changed { change } => self.group_changed(change).await?,
            Event::Muted { chat, muted, until } => self.change(move |who, state| Ok(vec![state.chats.mute_until(&who.acct, &chat, muting(muted, until))?])).await?,
            Event::Archived { chat, until: Some(until) } => self.change(move |who, state| Ok(vec![state.chats.wa_archived(&who.acct, &chat, &until)?])).await?,
            Event::Archived { chat, until: None } => {
                self.change(move |who, state| {
                    let chat = state.chats.chat_id_now(&who.acct, &chat)?;
                    state.chats.set_done(&who.acct, &chat, false)?;
                    Ok(vec![chat])
                })
                .await?;
            }
            Event::Cleared { chat, until, whole } => self.change(move |who, state| Ok(vec![state.chats.wa_clear(&who.acct, &chat, &until, whole)?])).await?,
            Event::Removed { chat, message } => self.change(move |who, state| Ok(vec![state.chats.remove_message(&who.acct, &chat, &message)?])).await?,
        }
        Ok(())
    }

    /// Whether WhatsApp keeps the user from writing to people who haven't written to them.
    pub fn no_strangers(&self) -> bool {
        self.strangers.load(Ordering::SeqCst) > crate::chat::now()
    }
}

/// Why linking didn't work.
pub fn unlinkable(why: &str) -> &'static str {
    match why {
        "unscanned" => "Nobody scanned the code. Try again when you have your phone at hand.",
        "elsewhere" => "This code isn't good any more, because another PC has begun to link a phone to your chat bridge.",
        why::OUTDATED => "WhatsApp doesn't accept this version any more. Update PeetMail, or your chat bridge if you have one, to link your phone.",
        why::REFUSED | why::LIMITED | why::BANNED => "WhatsApp refused it. Check that WhatsApp works on your phone, and wait a few hours before you try again.",
        "linking" => "Your phone is still being linked. Wait a moment, then try again.",
        "unknown" => "Your chat bridge is too old for WhatsApp. Update it, then try again.",
        "away" => "Your chat bridge isn't connected at the moment.",
        _ => "Linking didn't work. Try again.",
    }
}

/// Why it stopped, for this PC's own link or, with `bridged`, for the chat bridge.
pub fn refused(why: &str, until: Option<i64>, bridged: bool) -> String {
    let who = if bridged { "your chat bridge" } else { "PeetMail" };
    match why {
        why::LIMITED => format!("WhatsApp says {who} is asking too much of it. Wait a few hours, and check that WhatsApp works on your phone, before you connect again."),
        why::BANNED => {
            let until = until.and_then(chrono::DateTime::from_timestamp_millis).map(|t| format!(" until {}", t.with_timezone(&chrono::Local).format("%-d %B, %H:%M"))).unwrap_or_default();
            format!("WhatsApp has restricted your number{until}. PeetMail won't connect until you tell it to. Look in WhatsApp on your phone for the reason.")
        }
        why::REPLACED if bridged => "Another copy of your chat bridge is using this WhatsApp link. Stop that one, then connect again.".into(),
        why::REPLACED => "Another copy of PeetMail is using this WhatsApp link. Close it, then connect again.".into(),
        why::OUTDATED if bridged => "WhatsApp doesn't accept this version of your chat bridge any more. Update it, then connect again.".into(),
        why::OUTDATED => "WhatsApp doesn't accept this version of PeetMail any more. Update PeetMail to connect again.".into(),
        _ => format!("WhatsApp refused {who}. Check that WhatsApp works on your phone before you connect again."),
    }
}

/// What the chat bridge couldn't do, for what isn't about a message.
pub fn words(code: &str) -> String {
    wire::words(code, "doing that")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restriction_says_when_it_ends_if_thats_known() {
        let words = refused(why::BANNED, Some(1_800_000_000_000), true);
        assert!(words.contains("restricted your number until 1"), "{words}");
        assert!(refused(why::BANNED, None, false).contains("restricted your number."));
        assert!(refused(why::OUTDATED, None, true).contains("chat bridge") && !refused(why::OUTDATED, None, false).contains("bridge"));
    }
}
