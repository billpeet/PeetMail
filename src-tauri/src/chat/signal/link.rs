//! PeetMail as a linked device, next to Signal on the user's phone: running the program that
//! talks to Signal, and what arrives.
//!
//! Signal hands a message over once. The program tells it that one arrived only when PeetMail
//! has said that it's in chat.db, and holds everything up while that can't be written to.
//!
//! It stops for good when the phone lets go of it or Signal refuses it. Only the user starts
//! it again.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, Notify};

use super::db::acct_of;
use super::wire::{Event, Line, PROTOCOL};
use super::{account, SERVICE};
use crate::chat::bridge;
use crate::chat::live::{self, Phase};
use crate::chat::phone::{self, EVENT_LINK};
use crate::error::{AppError, Result};
use crate::state::AppState;

pub const UNLINKED: &str = "This PC isn't linked to your phone any more. Your messages are still here; link it again to send and receive.";
const LINKING: &str = "Your phone is still being linked. Wait a moment, then try again.";
const HALFWAY: &str = "Linking didn't work. If your phone lists PeetMail under Settings → Linked devices, remove it there, and try again.";
const BROKEN: &str = "The part of PeetMail that talks to Signal keeps stopping. Restart PeetMail; if that doesn't help, link your phone again.";
/// How often it's started again before that's said. Counted anew once it ran for a while.
const TRIES: u32 = 5;
const LONG_ENOUGH: Duration = Duration::from_secs(300);

#[cfg(windows)]
const HELPER: &str = "peetmail-signal.exe";
#[cfg(not(windows))]
const HELPER: &str = "peetmail-signal";

#[cfg(all(debug_assertions, windows))]
const BUILT: &str = "peetmail-signal-x86_64-pc-windows-msvc.exe";
#[cfg(all(debug_assertions, not(windows)))]
const BUILT: &str = "peetmail-signal-x86_64-unknown-linux-gnu";

static SESSIONS: LazyLock<Mutex<HashMap<i64, Arc<Session>>>> = LazyLock::new(Mutex::default);

fn sessions() -> std::sync::MutexGuard<'static, HashMap<i64, Arc<Session>>> {
    SESSIONS.lock().unwrap_or_else(|e| e.into_inner())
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
    me: String,
}

pub struct Session {
    pub id: i64,
    pub line: Line,
    app: AppHandle,
    /// Only what arrives from here on is announced.
    began: i64,
    who: OnceLock<Who>,
    /// Settling who it is, and giving that up, happen one at a time.
    settling: Mutex<()>,
    over: AtomicBool,
    /// Wakes whoever runs the program, to stop it.
    ending: Notify,
    /// The program is gone, and its file can go too.
    ended: Notify,
    /// Held while saying how it's going, so nothing is said once it's over.
    saying: Mutex<()>,
    /// How the history is coming, while it is.
    history: Mutex<Option<String>>,
    /// The phone has said yes: from here on it lists this device.
    scanned: AtomicBool,
    /// Connected at the moment.
    up: AtomicBool,
    /// Everything that was waiting for this PC when it connected is here.
    caught_up: AtomicBool,
    /// Nothing is missing of what the phone sends along when it's linked.
    imported: AtomicBool,
    /// This PC is asking Signal to let go of it, and whether it has.
    letting_go: AtomicBool,
    let_go: AtomicBool,
    /// Messages somebody has been told were read, while others in the chat haven't yet.
    receipted: Mutex<HashSet<String>>,
    /// Counts changes to names, so a flood of them reaches the window once.
    renamed: AtomicU64,
}

/// Where the program is that talks to Signal, if this PeetMail has it.
pub fn helper() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if crate::testenv::get("PEETMAIL_SIGNAL_ADDR").is_some() {
        return Some(PathBuf::new());
    }
    let beside = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join(HELPER)));
    // As built by signal-helper/build.sh.
    #[cfg(debug_assertions)]
    let built = Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../signal-helper/out").join(BUILT));
    #[cfg(not(debug_assertions))]
    let built = None;
    [beside, built].into_iter().flatten().find(|p| p.is_file())
}

/// Connects every linked account. Called once, at startup.
pub fn start(app: &AppHandle) {
    let state = app.state::<AppState>();
    let accounts = match state.chats.abandoned_links(SERVICE).and_then(|_| state.chats.links(SERVICE)) {
        Ok(accounts) => accounts,
        Err(e) => return log::error!("Signal: {e}"),
    };
    // A session's file holds messages: none stays without a link that's still good.
    if state.chats.durable_if_used() {
        let old = state.chats.dir().map(|d| phone::files(&d, SERVICE)).unwrap_or_default();
        old.into_iter().filter(|id| !accounts.iter().any(|a| a.linked && a.id == *id)).for_each(|id| {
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
        Ok((Who { me: state.chats.sg_me(&a.acct)?, acct: a.acct }, a.bridge.is_some()))
    });
    let (who, bridged) = match who {
        Ok(who) => who,
        Err(e) => return log::error!("Signal: {e}"),
    };
    if !bridged {
        let _ = state.chats.link_stopped(id, true, None);
    }
    live::set_status(app, account(id), Phase::Connecting, None);
    run(app, id, Some(who));
}

/// Starts linking a phone. Returns the number `chat-link` events are about.
pub fn link(app: &AppHandle) -> Result<i64> {
    if let Some(s) = linking() {
        if s.scanned.load(Ordering::SeqCst) {
            return Err(AppError::Other(LINKING.into()));
        }
        s.cancel();
    }
    let state = app.state::<AppState>();
    if helper().is_none() {
        return Err(AppError::Other("This copy of PeetMail came without the part that talks to Signal. Install PeetMail again to get it.".into()));
    }
    if !state.chats.durable() {
        return Err(AppError::Other("PeetMail can't write to its chat database at the moment, so it can't keep Signal messages. Restart PeetMail and try again.".into()));
    }
    let id = state.chats.new_link(SERVICE)?;
    let mut key = [0_u8; 32];
    getrandom::fill(&mut key).map_err(|e| AppError::Other(e.to_string()))?;
    state.chats.save_link_keys(id, &crate::secure::protect(&key)?)?;
    run(app, id, None);
    Ok(id)
}

/// Gives up linking a phone, if it's still that attempt. Once the phone has said yes it's too
/// late: it would keep listing a device that isn't there. The account shows a moment later, to
/// be unlinked like any other.
pub fn cancel_link(id: i64) {
    if let Some(s) = linking().filter(|s| s.id == id && !s.scanned.load(Ordering::SeqCst)) {
        s.cancel();
    }
}

fn run(app: &AppHandle, id: i64, who: Option<Who>) {
    let s = Arc::new(Session {
        id,
        line: Line::default(),
        app: app.clone(),
        began: crate::chat::now(),
        who: who.map_or_else(OnceLock::new, OnceLock::from),
        settling: Mutex::default(),
        over: AtomicBool::new(false),
        ending: Notify::new(),
        ended: Notify::new(),
        saying: Mutex::default(),
        history: Mutex::default(),
        scanned: AtomicBool::new(false),
        up: AtomicBool::new(false),
        caught_up: AtomicBool::new(false),
        imported: AtomicBool::new(false),
        letting_go: AtomicBool::new(false),
        let_go: AtomicBool::new(false),
        receipted: Mutex::default(),
        renamed: AtomicU64::new(0),
    });
    sessions().insert(id, s.clone());
    tauri::async_runtime::spawn(s.keep_running());
}

/// Text from the program for the log here: no numbers, names or ids of people and groups.
fn scrubbed(text: &str) -> String {
    static ID: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"[0-9A-Fa-f]{8}(-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}|[A-Za-z0-9+/_-]{40,}=*").expect("regex"));
    crate::crash::without_numbers(&ID.replace_all(text, "<id>"))
}

type Ends = (Box<dyn AsyncRead + Send + Unpin>, Box<dyn AsyncWrite + Send + Unpin>, Option<tokio::process::Child>);

impl Session {
    fn state(&self) -> tauri::State<'_, AppState> {
        self.app.state()
    }

    fn is_over(&self) -> bool {
        self.over.load(Ordering::SeqCst)
    }

    /// Runs the program for as long as the session lasts.
    async fn keep_running(self: Arc<Self>) {
        let mut tries = 0;
        while !self.is_over() {
            let began = Instant::now();
            if let Err(e) = self.clone().once().await {
                log::warn!(target: "signal", "the program: {}", scrubbed(&e.to_string()));
            }
            self.line.attach(None);
            self.up.store(false, Ordering::SeqCst);
            self.caught_up.store(false, Ordering::SeqCst);
            self.imported.store(false, Ordering::SeqCst);
            if self.is_over() {
                break;
            }
            if began.elapsed() > LONG_ENOUGH {
                tries = 0;
            }
            tries += 1;
            if self.who.get().is_none() {
                self.stop("failed", if self.scanned.load(Ordering::SeqCst) { HALFWAY } else { "Linking didn't work. Try again." }, false);
            } else if tries > TRIES {
                self.stop("failed", BROKEN, true);
            } else {
                self.say(Phase::Connecting, None);
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(1 << tries)) => {}
                    () = self.ending.notified() => {}
                }
            }
        }
        self.ended.notify_one();
    }

    async fn ends(&self) -> Result<Ends> {
        if let Some(acct) = bridge::of(&self.state(), self.id) {
            let (r, w) = tokio::io::split(bridge::end(self.id, acct));
            return Ok((Box::new(r), Box::new(w), None));
        }
        #[cfg(debug_assertions)]
        if let Some(addr) = crate::testenv::get("PEETMAIL_SIGNAL_ADDR") {
            let (r, w) = tokio::net::TcpStream::connect(addr).await?.into_split();
            return Ok((Box::new(r), Box::new(w), None));
        }
        let path = helper().ok_or_else(|| AppError::Other("it isn't there".into()))?;
        let mut c = tokio::process::Command::new(path);
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        #[cfg(windows)]
        c.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        let mut child = c.spawn()?;
        let missing = || AppError::Other("no line to it".into());
        let (r, w, log) = (child.stdout.take().ok_or_else(missing)?, child.stdin.take().ok_or_else(missing)?, child.stderr.take().ok_or_else(missing)?);
        tauri::async_runtime::spawn(async move {
            let mut lines = BufReader::new(log).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                log::warn!(target: "signal", "{}", scrubbed(&line));
            }
        });
        Ok((Box::new(r), Box::new(w), Some(child)))
    }

    /// One run of the program, from its start to its end.
    async fn once(self: Arc<Self>) -> Result<()> {
        let (r, mut w, mut child) = self.ends().await?;
        let (out, mut lines) = mpsc::unbounded_channel::<String>();
        self.line.attach(Some(out));
        // Closing this end is what stops the program: it goes when the line to it does.
        let writer = tauri::async_runtime::spawn(async move {
            while let Some(line) = lines.recv().await {
                if w.write_all(line.as_bytes()).await.is_err() || w.flush().await.is_err() {
                    break;
                }
            }
            let _ = w.shutdown().await;
        });
        let mut said = BufReader::new(r).lines();
        let done = loop {
            let line = tokio::select! {
                line = said.next_line() => line,
                () = self.ending.notified() => break Ok(()),
            };
            match line {
                Ok(Some(line)) => self.hear(&line).await?,
                Ok(None) => break Err(AppError::Other("it stopped".into())),
                Err(e) => break Err(e.into()),
            }
            if self.is_over() {
                break Ok(());
            }
        };
        self.line.attach(None);
        let _ = writer.await;
        if let Some(child) = &mut child && tokio::time::timeout(Duration::from_secs(5), child.wait()).await.is_err() {
            let _ = child.kill().await;
        }
        done
    }

    async fn hear(self: &Arc<Self>, line: &str) -> Result<()> {
        let Ok(mut v) = serde_json::from_str::<Value>(line) else {
            return Err(AppError::Other("it said something odd".into()));
        };
        if v.get("re").is_some() {
            self.line.answered(&mut v);
            return Ok(());
        }
        let tell = v["tell"].as_u64();
        let event = match serde_json::from_value::<Event>(v) {
            Ok(event) => event,
            Err(e) => {
                // It would be told again for ever.
                log::error!("Signal: something wasn't understood: {}", scrubbed(&e.to_string()));
                tell.iter().for_each(|n| self.line.settle(*n, true));
                return Ok(());
            }
        };
        let done = self.on_event(event).await;
        if let Err(e) = &done {
            log::error!("Signal: something wasn't stored: {}", scrubbed(&e.to_string()));
        }
        if let Some(n) = tell {
            // Nobody hears a word of it when that comes after the end.
            self.line.settle(n, done.is_ok() && !self.is_over());
        }
        Ok(())
    }

    /// Work on chat.db, off the async threads.
    async fn blocking<T: Send + 'static>(self: &Arc<Self>, f: impl FnOnce(&Self) -> Result<T> + Send + 'static) -> Result<T> {
        let s = self.clone();
        let work = move || if s.is_over() { Err(AppError::Other("this session is over".into())) } else { f(&s) };
        tokio::task::spawn_blocking(work).await.map_err(|e| AppError::Other(e.to_string()))?
    }

    /// Does something to chat.db that changes how these chats look.
    async fn change(self: &Arc<Self>, f: impl FnOnce(&Who, &AppState) -> Result<Vec<String>> + Send + 'static) -> Result<()> {
        self.blocking(move |s| {
            let state = s.state();
            if !state.chats.durable() {
                return Err(AppError::Other("chat.db can't be written to".into()));
            }
            let changed = f(s.who()?, &state)?;
            if !changed.is_empty() {
                s.tell(&changed);
            }
            Ok(())
        })
        .await
    }

    fn who(&self) -> Result<&Who> {
        self.who.get().ok_or_else(|| AppError::Other("not linked yet".into()))
    }

    async fn on_event(self: &Arc<Self>, event: Event) -> Result<()> {
        match event {
            Event::Hello { protocol } if protocol != PROTOCOL => {
                self.stop("outdated", "PeetMail and the part of it that talks to Signal don't match. Install PeetMail again.", true);
            }
            Event::Hello { .. } => {
                // It answers only while this keeps listening.
                let s = self.clone();
                tauri::async_runtime::spawn(async move { s.open().await });
            }
            Event::Code { code } => match phone::square(&code) {
                Some((size, path)) if self.who.get().is_none() => drop(self.app.emit(EVENT_LINK, json!({ "id": self.id, "state": "code", "size": size, "path": path }))),
                _ => self.stop("failed", "PeetMail couldn't draw the code to scan.", false),
            },
            Event::Scanned => self.scanned.store(true, Ordering::SeqCst),
            Event::CaughtUp => self.caught_up.store(true, Ordering::SeqCst),
            Event::Failed { why } => self.stop("failed", if why == "other" && self.scanned.load(Ordering::SeqCst) { HALFWAY } else { unlinkable(&why) }, false),
            Event::Linked { aci, pni, number } => self.settle(aci, pni, number).await?,
            Event::Connected => self.connected(true),
            Event::Disconnected => self.connected(false),
            Event::Bridge { words } => {
                self.up.store(false, Ordering::SeqCst);
                self.say(if words.is_some() { Phase::Problem } else { Phase::Connecting }, words);
            }
            // That can come before the answer.
            Event::LoggedOut if self.letting_go.load(Ordering::SeqCst) => self.let_go.store(true, Ordering::SeqCst),
            Event::LoggedOut => self.stop("unlinked", UNLINKED, false),
            Event::Refused => self.stop("refused", "Signal refused the connection. It may need a newer PeetMail: update it, then connect again.", true),
            Event::History { state } => self.imported(&state).progress(match state.as_str() {
                "waiting" => Some("Waiting for your phone to send your messages. Keep Signal open there.".into()),
                "fetching" => Some("Getting your messages from your phone…".into()),
                "failed" => {
                    log::warn!(target: "signal", "the history didn't come");
                    let again = if bridge::of(&self.state(), self.id).is_some() { "Your chat bridge tries again within the hour." } else { "PeetMail tries again the next time it starts." };
                    Some(format!("Some of your older messages didn't arrive from your phone. {again}"))
                }
                "unanswered" => Some("Your phone didn't send your older messages. To get them, unlink PeetMail and link it again.".into()),
                _ => None,
            }),
            Event::Past { past } => {
                let words = format!("Getting your messages from your phone: chat {} of {}", past.done, past.total);
                self.change(move |who, state| Ok(state.chats.sg_past(&who.acct, &who.me, &past)?.into_iter().collect())).await?;
                self.progress(Some(words));
            }
            Event::Message { message } => {
                self.blocking(move |s| {
                    let (who, state) = (s.who()?, s.state());
                    if !state.chats.durable() {
                        return Err(AppError::Other("chat.db can't be written to".into()));
                    }
                    if let Some(chat) = state.chats.sg_receive(&who.acct, &who.me, &message)? {
                        s.tell(&[chat]);
                        live::announce(&s.app, account(s.id), &who.acct, s.began);
                    }
                    Ok(())
                })
                .await?;
            }
            Event::Unreadable { target } => self.change(move |who, state| Ok(state.chats.sg_unreadable(&who.acct, &who.me, &target)?.into_iter().collect())).await?,
            Event::Read { messages, at } => self.change(move |who, state| state.chats.sg_read(&who.acct, &messages, at)).await?,
            Event::Removed { chat, messages } => self.change(move |who, state| Ok(vec![state.chats.sg_removed(&who.acct, &chat, &messages)?])).await?,
            Event::Cleared { chat, messages, whole } => self.change(move |who, state| Ok(vec![state.chats.sg_cleared(&who.acct, &chat, &messages, whole)?])).await?,
            Event::People { people } => {
                self.change(move |who, state| state.chats.sg_call(&who.acct, &people).map(|()| vec![])).await?;
                self.names_changed();
            }
            Event::Group { group } => {
                self.change(move |who, state| {
                    state.chats.sg_group(&who.acct, &who.me, &group)?;
                    Ok(vec![group.id])
                })
                .await?;
            }
            Event::Same { pni, aci } => self.change(move |who, state| state.chats.sg_same(&who.acct, &pni, &aci).map(|()| vec![aci])).await?,
            Event::NewKeys { who: whose, at } => self.change(move |who, state| Ok(state.chats.sg_new_keys(&who.acct, &whose, at)?.into_iter().collect())).await?,
        }
        Ok(())
    }

    /// The program has started: gives it its file and the key to that, and sets it to work.
    async fn open(self: Arc<Self>) {
        let start = async {
            let path = phone::file(&self.app, SERVICE, self.id)?;
            let key = self
                .blocking(|s| {
                    let sealed = s.state().chats.link_keys(s.id)?.ok_or_else(|| AppError::Other("the key is missing".into()))?;
                    let key = crate::secure::unprotect(&sealed)?;
                    Ok(key.iter().map(|b| format!("{b:02x}")).collect::<String>())
                })
                .await?;
            let most = Duration::from_secs(60);
            let got = self.line.ask("open", json!({ "path": path, "key": key, "name": "PeetMail" }), most).await?;
            match (got["linked"] == true, self.who.get().is_some()) {
                (_, false) => self.line.ask("link", json!({}), most).await.map(|_| true),
                (true, true) => self.line.ask("connect", json!({}), most).await.map(|_| true),
                (false, true) => Ok(false),
            }
        };
        match start.await {
            Ok(true) => {}
            // Its file is empty: there's nothing to connect as.
            Ok(false) => self.stop("unlinked", UNLINKED, false),
            Err(_) if self.is_over() => {}
            // Offline at the start, most likely. The next try comes by itself.
            Err(_) => self.line.attach(None),
        }
    }

    /// The phone has said yes.
    async fn settle(self: &Arc<Self>, aci: String, pni: Option<String>, number: String) -> Result<()> {
        let old = self
            .blocking(move |s| {
                let _one = s.settling.lock().unwrap_or_else(|e| e.into_inner());
                if s.who.get().is_some() {
                    return Ok(None);
                }
                if s.is_over() {
                    return Err(AppError::Other("linking was cancelled".into()));
                }
                let old = s.state().chats.sg_linked(s.id, &aci, pni.as_deref(), &number)?;
                let _ = s.who.set(Who { acct: acct_of(&aci), me: aci });
                Ok(old)
            })
            .await?;
        if let Some(old) = old {
            // The same phone, linked again: what it had carries on here.
            match session(old) {
                Some(before) => {
                    before.finish();
                    sessions().remove(&old);
                    before.retire(true, true);
                }
                None => {
                    let app = self.app.clone();
                    tauri::async_runtime::spawn(async move { phone::delete_file(&app, SERVICE, old).await });
                }
            }
            live::set_status(&self.app, account(old), Phase::Off, None);
        }
        self.say(Phase::Connecting, None);
        let _ = self.app.emit(EVENT_LINK, json!({ "id": self.id, "state": "done", "accountId": account(self.id) }));
        Ok(())
    }

    /// How it's going, unless it's over: then what was said last stands.
    fn say(&self, phase: Phase, detail: Option<String>) {
        let _turn = self.saying.lock().unwrap_or_else(|e| e.into_inner());
        if self.who.get().is_some() && !self.is_over() {
            let detail = detail.or_else(|| self.history.lock().unwrap_or_else(|e| e.into_inner()).clone().filter(|_| phase == Phase::Live));
            live::set_status(&self.app, account(self.id), phase, detail);
        }
    }

    fn progress(&self, words: Option<String>) {
        *self.history.lock().unwrap_or_else(|e| e.into_inner()) = words;
        self.say(if self.up.load(Ordering::SeqCst) { Phase::Live } else { Phase::Connecting }, None);
    }

    fn imported(&self, history: &str) -> &Self {
        self.imported.store(matches!(history, "done" | "none" | "unanswered"), Ordering::SeqCst);
        self
    }

    fn connected(&self, up: bool) {
        self.up.store(up, Ordering::SeqCst);
        if !up {
            self.caught_up.store(false, Ordering::SeqCst);
        }
        self.say(if up { Phase::Live } else { Phase::Connecting }, None);
    }

    pub fn receipted(&self, message: &str) -> bool {
        self.receipted.lock().unwrap_or_else(|e| e.into_inner()).contains(message)
    }

    pub fn set_receipted(&self, messages: Vec<String>) {
        self.receipted.lock().unwrap_or_else(|e| e.into_inner()).extend(messages);
    }

    /// Shows the window the chats as they are now.
    pub fn tell(&self, changed: &[String]) {
        let Ok(who) = self.who() else { return };
        match self.state().chats.chats(&who.acct) {
            Ok(chats) => live::tell_window(&self.app, account(self.id), chats, changed),
            Err(e) => log::error!("Signal: {e}"),
        }
    }

    /// Right after linking there are as many of these as there are contacts.
    fn names_changed(self: &Arc<Self>) {
        let turn = self.renamed.fetch_add(1, Ordering::SeqCst) + 1;
        let s = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(700)).await;
            if s.renamed.load(Ordering::SeqCst) == turn {
                let _ = s.blocking(|s| {
                    s.tell(&[]);
                    Ok(())
                })
                .await;
            }
        });
    }

    /// From here on nothing more is stored or said. False when that was so already.
    fn finish(&self) -> bool {
        let _turn = self.saying.lock().unwrap_or_else(|e| e.into_inner());
        !self.over.swap(true, Ordering::SeqCst)
    }

    /// Stops the program; first takes this device off the phone's list, with `leave`, and
    /// after it deletes the session's file, with `delete`.
    fn retire(self: &Arc<Self>, leave: bool, delete: bool) {
        let s = self.clone();
        tauri::async_runtime::spawn(async move {
            if leave {
                let _ = s.line.ask("unlink", json!({}), Duration::from_secs(10)).await;
            }
            s.ending.notify_one();
            let _ = tokio::time::timeout(Duration::from_secs(15), s.ended.notified()).await;
            if delete {
                phone::delete_file(&s.app, SERVICE, s.id).await;
            }
        });
    }

    /// Linking was given up. Too late once the phone's account is known: then it's linked.
    fn cancel(self: &Arc<Self>) {
        {
            let _one = self.settling.lock().unwrap_or_else(|e| e.into_inner());
            if self.who.get().is_some() {
                return;
            }
            self.finish();
            let _ = self.state().chats.link_gone(self.id);
        }
        sessions().remove(&self.id);
        self.retire(false, true);
    }

    /// Ends it without a word, and leaves all as it is: the chat bridge it came through is gone.
    pub fn leave(self: &Arc<Self>) {
        self.finish();
        sessions().remove(&self.id);
        self.retire(false, false);
    }

    /// Ends it without a word: the account is going.
    pub fn end(self: &Arc<Self>) {
        self.finish();
        sessions().remove(&self.id);
        self.retire(false, true);
    }

    /// Takes this PC off the phone's list and ends it, because the chat bridge has that phone
    /// too. Only once nothing is waiting for this PC any more: what came before the bridge was
    /// linked, nobody else gets. An error leaves all as it was.
    pub async fn let_go(self: &Arc<Self>) -> Result<()> {
        self.ready()?;
        if !self.unlink().await {
            return Err(AppError::Other("Signal didn't confirm it, so this PC is still linked itself. Try again in a while.".into()));
        }
        self.end();
        Ok(())
    }

    /// Whether everything that's only for this PC is here.
    pub fn ready(&self) -> Result<()> {
        let no = |words: &str| Err(AppError::Other(words.into()));
        if !self.up.load(Ordering::SeqCst) {
            return no("PeetMail isn't connected to Signal at the moment, so messages may be waiting for this PC. Try again once it is.");
        }
        if !self.caught_up.load(Ordering::SeqCst) {
            return no("This PC is still getting new messages. Try again in a moment.");
        }
        if !self.imported.load(Ordering::SeqCst) {
            return no("This PC doesn't have all your older messages from your phone yet. Try again when they're here. To do without them, unlink this PC with the button beside your number.");
        }
        Ok(())
    }

    /// Asks Signal to take this PC off the phone's list. Whether it has.
    pub async fn unlink(&self) -> bool {
        self.letting_go.store(true, Ordering::SeqCst);
        // The program gives up first. If Signal did it all the same, it says so later, and then
        // that's how it is (`stop`).
        let asked = self.line.ask("unlink", json!({ "within": 13_000 }), Duration::from_secs(15)).await.is_ok();
        self.letting_go.store(false, Ordering::SeqCst);
        asked || self.let_go.load(Ordering::SeqCst)
    }

    /// Ends it, and it stays that way until the user does something about it. `linked` says
    /// whether the phone still has this device on its list.
    fn stop(self: &Arc<Self>, code: &str, words: &str, linked: bool) {
        if !self.finish() {
            return;
        }
        log::warn!(target: "signal", "stopped: {code}");
        // If it's being settled whose it is, that comes first.
        drop(self.settling.lock().unwrap_or_else(|e| e.into_inner()));
        if self.who.get().is_none() {
            let _ = self.app.emit(EVENT_LINK, json!({ "id": self.id, "state": "failed", "error": words }));
            return self.cancel();
        }
        if let Err(e) = self.state().chats.link_stopped(self.id, linked, Some((code, words))) {
            log::error!("Signal: {e}");
        }
        sessions().remove(&self.id);
        self.retire(false, !linked);
        live::set_status(&self.app, account(self.id), Phase::Problem, Some(words.into()));
        if !linked {
            // If the chat bridge has that phone too, it goes on from there.
            bridge::refresh();
        }
    }
}

/// Why linking didn't work.
pub fn unlinkable(why: &str) -> &'static str {
    match why {
        "unscanned" => "Nobody scanned the code. Try again when you have your phone at hand.",
        "elsewhere" => "This code isn't good any more, because another PC has begun to link a phone to your chat bridge.",
        "full" => "Your phone has as many linked devices as Signal allows. Remove one there, under Settings → Linked devices, and try again.",
        "outdated" => "Signal doesn't accept this version of PeetMail any more. Update PeetMail to link your phone.",
        _ => "Linking didn't work. Check your connection and try again.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_program_logs_names_nobody() {
        assert_eq!(scrubbed("sending to f81d4fae-7dec-11d0-a765-00a0c91e6bf6: +61400000001"), "sending to <id>: +<id>");
        assert_eq!(scrubbed("group q6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6s= failed, try 2"), "group <id> failed, try 2");
    }
}
