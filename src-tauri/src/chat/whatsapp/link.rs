//! PeetMail as a linked device, next to WhatsApp Web and the phone itself: connecting, and
//! what arrives.
//!
//! WhatsApp hands a message over once. It's told that one arrived only when it's in chat.db
//! (`Keeper`), and none is accepted while that can't be written to.
//!
//! It stops for good at any sign that WhatsApp doesn't want it there: logged out, restricted,
//! or replaced. Only the user starts it again.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};
use std::time::Duration;

use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};
use whatsapp_rust::bot::{Bot, BotHandle};
use whatsapp_rust::types::events::{DecryptFailMode, Event, InboundMessage, UnavailableType};
use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction as Change;
use whatsapp_rust::wacore::store::DevicePropsOverride;
use whatsapp_rust::wacore::types::message::{EditAttribute, MessageInfo};
use whatsapp_rust::wacore::types::presence::ReceiptType;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{async_trait, Client, EventDelivery, HistorySyncDurabilityHook, HistorySyncKey, HistorySyncMetadata, InboundDurabilityHook, Jid, PresencePolicy};
use whatsapp_rust::store::SqliteStore;

use super::db::{acct_of, ms, muting, Called, Group, Incoming, PartKey, Read, Span};
use super::keys::{Sealed, Vault};
use super::parse::{self, bare_jid, Me};
use super::wire::{Ack, Wire};
use super::account;
use crate::chat::live::{self, Phase};
use crate::chat::names::{plain, token};
use crate::error::{AppError, Result};
use crate::state::AppState;

/// How linking goes: `{id, state: "code", size, path}`, `{id, state: "done", accountId}` or
/// `{id, state: "failed", error}`.
const EVENT_LINK: &str = "chat-link";
/// How many events may wait their turn; any more are lost. A phone tells of every contact at once.
const EVENTS: usize = 65_536;
/// Between looking up one group and the next.
const GROUP_PAUSE: Duration = Duration::from_secs(1);
/// The most a part of the history may unpack to.
const MAX_HISTORY: u64 = 1 << 30;

pub const UNLINKED: &str = "This PC isn't linked to your phone any more. Your messages are still here; link it again to send and receive.";

type Fault = Box<dyn std::error::Error + Send + Sync>;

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
    me: Me,
}

pub struct Session {
    pub id: i64,
    app: AppHandle,
    /// Only what arrives from here on is announced.
    began: i64,
    who: OnceLock<Who>,
    /// Settling who it is happens once, however many ask at the same time.
    settling: Mutex<()>,
    wire: OnceLock<Wire>,
    bot: Mutex<Option<BotHandle>>,
    over: AtomicBool,
    /// Held while saying how it's going, so nothing is said once it's over.
    saying: Mutex<()>,
    /// Groups looked up in this run.
    asked: Mutex<HashSet<String>>,
    /// Held by whoever is looking one up, and for a while after.
    looking: tokio::sync::Mutex<()>,
    /// Counts changes to names, so a flood of them reaches the window once.
    renamed: AtomicU64,
    /// Counts parts of the history.
    parts: AtomicU64,
    /// Until when the user mustn't write to people who haven't written to them.
    strangers: AtomicI64,
    /// Those from an earlier run that never got in.
    unfinished: Mutex<Vec<(PartKey, Vec<u8>)>>,
}

/// Where a session's own file is.
pub fn file(app: &AppHandle, id: i64) -> Result<PathBuf> {
    let dir = app.state::<AppState>().chats.dir().ok_or_else(|| AppError::Other("there's nowhere to keep WhatsApp's session".into()))?;
    Ok(dir.join(format!("whatsapp-{id}.db")))
}

/// False when some of it is still there: Windows doesn't delete a file that's open.
fn remove_file(app: &AppHandle, id: i64) -> bool {
    let Ok(path) = file(app, id) else { return true };
    ["", "-wal", "-shm"].into_iter().all(|end| {
        let mut name = path.clone().into_os_string();
        name.push(end);
        std::fs::remove_file(&name).err().is_none_or(|e| e.kind() == std::io::ErrorKind::NotFound)
    })
}

/// Deletes a session's file, which something may still have open for a moment. What's left
/// even so goes at the next start.
pub async fn delete_file(app: &AppHandle, id: i64) {
    for _ in 0..10 {
        if remove_file(app, id) {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    log::warn!("WhatsApp: an old session's file is still there; it goes at the next start");
}

/// The sessions with a file in this folder.
fn files(dir: &std::path::Path) -> Vec<i64> {
    let id = |f: std::fs::DirEntry| f.file_name().to_str()?.strip_prefix("whatsapp-")?.split_once(".db")?.0.parse().ok();
    std::fs::read_dir(dir).map(|all| all.flatten().filter_map(id).collect()).unwrap_or_default()
}

/// Connects every linked account. Called once, at startup.
pub fn start(app: &AppHandle) {
    let state = app.state::<AppState>();
    let accounts = match state.chats.wa_abandoned().and_then(|_| state.chats.wa_accounts()) {
        Ok(accounts) => accounts,
        Err(e) => return log::error!("WhatsApp: {e}"),
    };
    // A session's file holds keys: none stays without a link that's still good.
    if state.chats.durable_if_used() {
        let old = state.chats.dir().map(|d| files(&d)).unwrap_or_default();
        old.into_iter().filter(|id| !accounts.iter().any(|a| a.linked && a.id == *id)).for_each(|id| {
            remove_file(app, id);
        });
    }
    for a in accounts {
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
    let who = state.chats.wa_account(id).and_then(|a| {
        let acct = a.ok_or_else(|| AppError::Other("that account isn't linked".into()))?.acct;
        Ok(Who { me: state.chats.wa_me(&acct)?, acct })
    });
    let who = match who {
        Ok(who) => who,
        Err(e) => return log::error!("WhatsApp: {e}"),
    };
    let _ = state.chats.wa_stopped(id, true, None);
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
    let id = state.chats.wa_new()?;
    run(app, id, None);
    Ok(id)
}

/// PeetMail is closing: lets every connection write down where it was.
pub fn quit() {
    let bots: Vec<BotHandle> = sessions().values().filter_map(|s| s.bot.lock().unwrap_or_else(|e| e.into_inner()).take()).collect();
    if bots.is_empty() {
        return;
    }
    let all = async {
        let mut closing = tokio::task::JoinSet::new();
        for bot in bots {
            closing.spawn(bot.shutdown());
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
    let s = Arc::new(Session {
        id,
        app: app.clone(),
        // To the second, which is all WhatsApp says of a message.
        began: crate::chat::now() / 1000 * 1000,
        who: who.map_or_else(OnceLock::new, OnceLock::from),
        settling: Mutex::default(),
        wire: OnceLock::new(),
        bot: Mutex::default(),
        over: AtomicBool::new(false),
        saying: Mutex::default(),
        asked: Mutex::default(),
        looking: tokio::sync::Mutex::default(),
        renamed: AtomicU64::new(0),
        parts: AtomicU64::new(0),
        strangers: AtomicI64::new(0),
        unfinished: Mutex::new(app.state::<AppState>().chats.wa_parts(id).unwrap_or_default()),
    });
    sessions().insert(id, s.clone());
    #[cfg(debug_assertions)]
    if let Some(phone) = super::fake::Phone::new(id) {
        let _ = s.wire.set(Wire::Fake(phone.clone()));
        tauri::async_runtime::spawn(phone.run(s));
        return;
    }
    tauri::async_runtime::spawn(async move {
        if let Err(e) = s.clone().open().await {
            log::error!("WhatsApp: starting: {}", crate::crash::without_numbers(&e.to_string()));
            s.stop("failed", "PeetMail couldn't open its WhatsApp session. Restart PeetMail; if that doesn't help, link your phone again.", true);
        }
    });
}

/// Where the session's keys go: chat.db.
struct InStore(AppHandle, i64);

impl Vault for InStore {
    fn load(&self) -> Result<Option<Vec<u8>>> {
        self.0.state::<AppState>().chats.wa_keys(self.1)
    }
    fn save(&self, sealed: &[u8]) -> Result<()> {
        self.0.state::<AppState>().chats.wa_save_keys(self.1, sealed)
    }
}

/// Keeps what arrives before WhatsApp hears that it did. The library holds on to this for as
/// long as it has a client, and the session holds the client: so only a weak hold on that.
struct Keeper(Weak<Session>);

impl Keeper {
    fn session(&self) -> std::result::Result<Arc<Session>, Fault> {
        self.0.upgrade().filter(|s| !s.over.load(Ordering::SeqCst)).ok_or_else(|| "this session is over".into())
    }
}

#[async_trait]
impl InboundDurabilityHook for Keeper {
    async fn on_messages(&self, client: Arc<Client>, batch: &[InboundMessage]) -> std::result::Result<(), Fault> {
        let s = self.session()?;
        s.recognise(&client).await?;
        let messages: Vec<Incoming> = batch.iter().filter_map(incoming).collect();
        s.arrived(messages).await.map_err(Into::into)
    }
}

fn part_key(k: &HistorySyncKey) -> PartKey {
    (k.chat.clone(), k.sender.clone(), k.id.clone())
}

/// The history comes in parts, each announced once. The announcement is kept until its part
/// is in, so one that was cut off can be fetched after a restart.
#[async_trait]
impl HistorySyncDurabilityHook for Keeper {
    async fn on_notification(&self, key: &HistorySyncKey, _: &HistorySyncMetadata<'_>, notification: &[u8]) -> std::result::Result<(), Fault> {
        let (key, data) = (part_key(key), notification.to_vec());
        self.session()?.blocking(move |s| s.state().chats.wa_part(s.id, &key, &data)).await.map_err(Into::into)
    }

    async fn on_compressed_chunk(&self, key: &HistorySyncKey, _: &HistorySyncMetadata<'_>, compressed: &[u8]) -> std::result::Result<(), Fault> {
        let s = self.session()?;
        let Some(Wire::Real(line)) = s.wire() else { return Err("not connected".into()) };
        s.recognise(&line.client).await?;
        let raw = whatsapp_rust::wacore_binary::zlib_pool::decompress_zlib_pooled(compressed, MAX_HISTORY)?;
        let history = whatsapp_rust::waproto::codec::history_sync_decode(&raw[..])?;
        s.history(history).await?;
        let key = part_key(key);
        s.blocking(move |s| s.state().chats.wa_part_done(s.id, &key)).await.map_err(Into::into)
    }
}

/// Through when something done on the phone counts, in milliseconds. It says which messages it
/// was about; what came after that isn't touched. None when it doesn't say.
fn through(range: Option<&wa::sync_action_value::SyncActionMessageRange>, done_at: Option<i64>) -> Option<Span> {
    let second = |t: i64| ms(t) / 1000;
    let last = range.and_then(|r| r.messages.iter().map(|m| m.timestamp).chain([r.last_message_timestamp, r.last_system_message_timestamp]).flatten().map(second).max());
    let last = last.or(done_at.map(second)).filter(|t| *t > 0)?;
    // More can have come within that second: by name, then. Without names, to the end of it.
    let with: Vec<String> = range.map(|r| r.messages.iter().filter(|m| m.timestamp.map(second) == Some(last)).filter_map(|m| m.key.as_option()?.id.clone()).collect()).unwrap_or_default();
    Some(Span { through: last * 1000 + if with.is_empty() { 999 } else { -1 }, with })
}

/// Whichever of two ids is which: (lid, pn).
fn pair(a: &Jid, b: Option<&Jid>) -> Option<(String, String)> {
    let b = b?;
    let (lid, pn) = if a.is_lid() { (a, b) } else { (b, a) };
    (lid.is_lid() && pn.is_pn()).then(|| (lid.to_non_ad_string(), pn.to_non_ad_string()))
}

fn envelope(info: &MessageInfo) -> Option<Incoming> {
    let src = &info.source;
    if info.is_status_stanza || !parse::is_chat(&src.chat) {
        return None;
    }
    let mut aliases: Vec<(String, String)> = pair(&src.sender, src.sender_alt.as_ref()).into_iter().collect();
    if src.is_from_me && !src.is_group {
        aliases.extend(pair(&src.chat, src.recipient_alt.as_ref()));
    }
    Some(Incoming {
        chat: bare_jid(&src.chat)?,
        sender: bare_jid(&src.sender)?,
        from_me: src.is_from_me,
        id: info.id.to_string(),
        at: info.timestamp.as_secs(),
        push_name: (!info.push_name.is_empty()).then(|| info.push_name.to_string()),
        aliases,
        by_admin: info.edit == EditAttribute::AdminRevoke,
        ..Incoming::default()
    })
}

fn incoming(m: &InboundMessage) -> Option<Incoming> {
    Some(Incoming { message: (*m.message).clone(), vanish: m.ephemeral_expiration, ..envelope(&m.info)? })
}

impl Session {
    fn state(&self) -> tauri::State<'_, AppState> {
        self.app.state()
    }

    #[cfg(debug_assertions)]
    pub fn is_over(&self) -> bool {
        self.over.load(Ordering::SeqCst)
    }

    pub fn wire(&self) -> Option<&Wire> {
        self.wire.get()
    }

    async fn open(self: Arc<Self>) -> std::result::Result<(), Fault> {
        let path = file(&self.app, self.id)?;
        let store = SqliteStore::open(&path.to_string_lossy()).await?;
        let events = Arc::downgrade(&self);
        let keeper = Arc::new(Keeper(Arc::downgrade(&self)));
        let bot = Bot::builder()
            .with_backend(Sealed::new(store, Arc::new(InStore(self.app.clone(), self.id))))
            // Never online, so the phone keeps notifying, and nobody sees PeetMail running.
            .with_presence_policy(PresencePolicy::Manual)
            .with_device_props(DevicePropsOverride::new().with_os("PeetMail"))
            .with_event_delivery(EventDelivery::Ordered { capacity: EVENTS })
            .with_inbound_durability_hook_arc(keeper.clone())
            .with_history_sync_durability_hook_arc(keeper)
            .on_event(move |event, client| {
                let s = events.upgrade();
                async move {
                    if let Some(s) = s {
                        s.on_event(&event, &client).await;
                    }
                }
            })
            .build()
            .await?;
        let _ = self.wire.set(Wire::real(bot.client()));
        // Ended while it was starting.
        if !self.over.load(Ordering::SeqCst) {
            *self.bot.lock().unwrap_or_else(|e| e.into_inner()) = Some(bot.spawn());
        }
        if self.over.load(Ordering::SeqCst) {
            self.retire(false, self.who.get().is_none());
        }
        Ok(())
    }

    /// Whose account it is, from the client: messages can come in before word that linking worked.
    async fn recognise(self: &Arc<Self>, client: &Client) -> Result<()> {
        if self.who.get().is_some() {
            return Ok(());
        }
        let pn = client.pn().and_then(|j| bare_jid(&j)).ok_or_else(|| AppError::Other("not linked yet".into()))?;
        self.settle(Me { pn, lid: client.lid().and_then(|j| bare_jid(&j)) }).await
    }

    /// Work on chat.db, off the async threads.
    async fn blocking<T: Send + 'static>(self: &Arc<Self>, f: impl FnOnce(&Self) -> Result<T> + Send + 'static) -> Result<T> {
        let s = self.clone();
        let work = move || if s.over.load(Ordering::SeqCst) { Err(AppError::Other("this session is over".into())) } else { f(&s) };
        tokio::task::spawn_blocking(work).await.map_err(|e| AppError::Other(e.to_string()))?
    }

    /// The phone has said yes.
    pub async fn settle(self: &Arc<Self>, me: Me) -> Result<()> {
        let new = self
            .blocking(move |s| {
                let _one = s.settling.lock().unwrap_or_else(|e| e.into_inner());
                if s.who.get().is_some() {
                    return Ok(None);
                }
                if s.over.load(Ordering::SeqCst) {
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
                    tauri::async_runtime::spawn(async move { delete_file(&app, old).await });
                }
            }
            live::set_status(&self.app, account(old), Phase::Off, None);
        }
        self.say(Phase::Connecting, Some("Getting your chats from your phone. Keep WhatsApp open there.".into()));
        let _ = self.app.emit(EVENT_LINK, json!({ "id": self.id, "state": "done", "accountId": account(self.id) }));
        Ok(())
    }

    pub fn code(&self, code: &str) {
        if self.who.get().is_some() {
            // It was linked, and now it's being asked to link: the phone has let it go.
            return self.stop("unlinked", UNLINKED, false);
        }
        match square(code) {
            Some((size, path)) => drop(self.app.emit(EVENT_LINK, json!({ "id": self.id, "state": "code", "size": size, "path": path }))),
            None => self.stop("failed", "PeetMail couldn't draw the code to scan.", false),
        }
    }

    /// How it's going, unless it's over: then what was said last stands.
    fn say(&self, phase: Phase, detail: Option<String>) {
        let _turn = self.saying.lock().unwrap_or_else(|e| e.into_inner());
        if self.who.get().is_some() && !self.over.load(Ordering::SeqCst) {
            live::set_status(&self.app, account(self.id), phase, detail);
        }
    }

    pub fn connected(self: &Arc<Self>) {
        self.say(Phase::Live, None);
        let Some(Wire::Real(line)) = self.wire().cloned() else { return };
        let unfinished = std::mem::take(&mut *self.unfinished.lock().unwrap_or_else(|e| e.into_inner()));
        let s = self.clone();
        tauri::async_runtime::spawn(async move {
            line.anew().await;
            for (key, data) in unfinished {
                let k = key.clone();
                match s.blocking(move |s| s.state().chats.wa_part_tried(s.id, &k)).await {
                    Ok(true) => {}
                    Ok(false) => {
                        log::error!("WhatsApp: a part of the history couldn't be fetched, and is given up");
                        continue;
                    }
                    Err(e) => log::warn!("WhatsApp: {e}"),
                }
                let (chat, sender, id) = key.clone();
                if let Err(e) = line.client.replay_history_sync_notification(&HistorySyncKey::new(chat, sender, id), &data).await {
                    log::warn!("WhatsApp: a part of the history that was cut off: {}", crate::crash::without_numbers(&e.to_string()));
                    // For the next time it connects.
                    s.unfinished.lock().unwrap_or_else(|e| e.into_inner()).push((key, data));
                }
            }
        });
    }

    pub fn disconnected(&self) {
        self.say(Phase::Connecting, None);
    }

    /// From here on nothing more is stored or said. False when that was so already.
    fn finish(&self) -> bool {
        let _turn = self.saying.lock().unwrap_or_else(|e| e.into_inner());
        !self.over.swap(true, Ordering::SeqCst)
    }

    /// Closes the connection; first takes this device off the phone's list, with `leave`, and
    /// after it deletes the session's file, with `delete`.
    fn retire(&self, leave: bool, delete: bool) {
        let bot = self.bot.lock().unwrap_or_else(|e| e.into_inner()).take();
        let (wire, app, id) = (self.wire().cloned(), self.app.clone(), self.id);
        // Not from inside its own event handler, which it waits for.
        tauri::async_runtime::spawn(async move {
            if let Some(wire) = wire.as_ref().filter(|_| leave) {
                wire.unlink().await;
            }
            let released = wire.as_ref().and_then(Wire::released);
            drop(wire);
            if let Some(bot) = bot {
                let _ = tokio::time::timeout(Duration::from_secs(10), bot.shutdown()).await;
            }
            if delete {
                if let Some(released) = released {
                    let _ = tokio::time::timeout(Duration::from_secs(10), released.wait()).await;
                }
                delete_file(&app, id).await;
            }
        });
    }

    /// Linking was given up. Too late once the phone's account is known: then it's linked.
    fn cancel(&self) {
        {
            let _one = self.settling.lock().unwrap_or_else(|e| e.into_inner());
            if self.who.get().is_some() {
                return;
            }
            self.finish();
            let _ = self.state().chats.wa_gone(self.id);
        }
        sessions().remove(&self.id);
        // The phone may have said yes a moment ago: off its list again.
        self.retire(self.wire().is_some_and(Wire::paired), true);
    }

    /// Ends it without a word: the account is going.
    pub fn end(&self) {
        self.finish();
        sessions().remove(&self.id);
        self.retire(false, true);
    }

    /// Ends it, and it stays that way until the user does something about it. `linked` says
    /// whether the phone still has this device on its list.
    pub fn stop(&self, code: &str, words: &str, linked: bool) {
        if !self.finish() {
            return;
        }
        log::warn!("WhatsApp stopped: {code}");
        // If it's being settled whose it is, that comes first.
        drop(self.settling.lock().unwrap_or_else(|e| e.into_inner()));
        if self.who.get().is_none() {
            let _ = self.app.emit(EVENT_LINK, json!({ "id": self.id, "state": "failed", "error": words }));
            return self.cancel();
        }
        if let Err(e) = self.state().chats.wa_stopped(self.id, linked, Some((code, words))) {
            log::error!("WhatsApp: {e}");
        }
        sessions().remove(&self.id);
        self.retire(false, !linked);
        live::set_status(&self.app, account(self.id), Phase::Problem, Some(words.into()));
    }

    fn who(&self) -> Result<&Who> {
        self.who.get().ok_or_else(|| AppError::Other("not linked yet".into()))
    }

    /// Stores messages, and only then says so, to the window and the user.
    pub async fn arrived(self: &Arc<Self>, messages: Vec<Incoming>) -> Result<()> {
        if messages.is_empty() {
            return Ok(());
        }
        self.blocking(move |s| {
            let who = s.who()?;
            let state = s.state();
            if !state.chats.durable() {
                return Err(AppError::Other("chat.db can't be written to".into()));
            }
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

    pub async fn history(self: &Arc<Self>, h: wa::HistorySync) -> Result<()> {
        let part = self.parts.fetch_add(1, Ordering::SeqCst) + 1;
        let progress = h.progress;
        self.blocking(move |s| {
            let who = s.who()?;
            let state = s.state();
            if !state.chats.durable() {
                return Err(AppError::Other("chat.db can't be written to".into()));
            }
            let changed = state.chats.wa_history(&who.acct, &who.me, &h)?;
            s.tell(&changed);
            Ok(())
        })
        .await
        .inspect_err(|e| log::error!("WhatsApp: a part of the history wasn't stored: {e}"))?;
        let done = progress.is_none_or(|p| p >= 100);
        let words = (!done).then(|| format!("Getting your messages from your phone: {}%", progress.unwrap_or(0)));
        self.say(Phase::Live, words);
        if !done {
            // A phone can stop short of 100%.
            let s = self.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_secs(120)).await;
                if s.parts.load(Ordering::SeqCst) == part {
                    s.say(Phase::Live, None);
                }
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
    async fn change(self: &Arc<Self>, f: impl FnOnce(&Who, &AppState) -> Result<Vec<String>> + Send + 'static) {
        let done = self
            .blocking(move |s| {
                let changed = f(s.who()?, &s.state())?;
                if !changed.is_empty() {
                    s.tell(&changed);
                }
                Ok(())
            })
            .await;
        if let Err(e) = done {
            log::error!("WhatsApp: {e}");
        }
    }

    pub async fn called(self: &Arc<Self>, people: Vec<Called>, aliases: Vec<(String, String)>) {
        let done = self.blocking(move |s| s.state().chats.wa_call(&s.who()?.acct, &people, &aliases)).await;
        if let Err(e) = done {
            return log::error!("WhatsApp: {e}");
        }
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
    }

    pub async fn read_elsewhere(self: &Arc<Self>, chat: String, read: Read) {
        self.change(move |who, state| Ok(state.chats.wa_read(&who.acct, &chat, &read)?.into_iter().collect())).await;
    }

    /// Emptied on the phone, or with `whole` deleted there.
    pub async fn cleared(self: &Arc<Self>, chat: String, span: Span, whole: bool) {
        self.change(move |who, state| Ok(vec![state.chats.wa_clear(&who.acct, &chat, &span, whole)?])).await;
    }

    pub fn limited(&self) {
        self.stop("limited", "WhatsApp says PeetMail is asking too much of it. Wait a few hours, and check that WhatsApp works on your phone, before you connect again.", true);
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
        let asked = || self.asked.lock().unwrap_or_else(|e| e.into_inner());
        if asked().contains(id) {
            return;
        }
        // One after another, whoever wants to know, never a volley.
        let _turn = self.looking.lock().await;
        if self.over.load(Ordering::SeqCst) || !asked().insert(id.into()) {
            return;
        }
        match wire.group(id).await {
            Ok(group) => {
                self.change(move |who, state| {
                    state.chats.wa_group(&who.acct, &who.me, &group)?;
                    Ok(vec![group.id])
                })
                .await;
            }
            Err(_) => log::warn!("WhatsApp: a group's name isn't known"),
        }
        tokio::time::sleep(GROUP_PAUSE).await;
    }

    async fn group_changed(self: &Arc<Self>, g: &whatsapp_rust::types::events::GroupUpdate) {
        let Some(id) = bare_jid(&g.group_jid) else { return };
        let person = |j: &Jid, pn: &Option<Jid>| bare_jid(pn.as_ref().unwrap_or(j)).map(|p| token(&p)).unwrap_or_default();
        let by = g.participant.as_ref().and_then(|p| bare_jid(g.participant_pn.as_ref().unwrap_or(p)));
        let who = by.as_deref().map_or_else(|| "Someone".into(), token);
        let names = |p: &[whatsapp_rust::wacore::stanza::groups::GroupParticipantInfo]| p.iter().map(|p| person(&p.jid, &p.phone_number)).collect::<Vec<_>>().join(", ");
        let mut group = Group { id: id.clone(), ..Group::default() };
        let ids = |p: &[whatsapp_rust::wacore::stanza::groups::GroupParticipantInfo]| p.iter().filter_map(|p| bare_jid(p.phone_number.as_ref().unwrap_or(&p.jid))).collect::<Vec<_>>();
        let (mut came, mut left) = (vec![], vec![]);
        let text = match &*g.action {
            Change::Subject { subject, .. } => {
                group.subject = Some(subject.clone());
                format!("{who} renamed the group to {}", plain(subject))
            }
            Change::Add { participants, .. } => {
                came = ids(participants);
                format!("{who} added {}", names(participants))
            }
            Change::Remove { participants, .. } => {
                left = ids(participants);
                let left = participants.len() == 1 && by == bare_jid(participants[0].phone_number.as_ref().unwrap_or(&participants[0].jid));
                if left { format!("{who} left") } else { format!("{who} removed {}", names(participants)) }
            }
            Change::Ephemeral { expiration, .. } => {
                group.vanish = Some(*expiration);
                String::new()
            }
            _ => return,
        };
        let event = format!("event:{}:{}", g.notification_id.as_deref().unwrap_or_default(), g.action_index);
        let at = g.timestamp.as_secs();
        let chat = id.clone();
        self.change(move |who, state| {
            state.chats.wa_group(&who.acct, &who.me, &group)?;
            if !(came.is_empty() && left.is_empty()) {
                state.chats.wa_members(&who.acct, &who.me, &chat, &came, &left)?;
            }
            if !text.is_empty() {
                state.chats.wa_event(&who.acct, &chat, &event, at, by.as_deref().unwrap_or(&chat), text)?;
            }
            Ok(vec![chat])
        })
        .await;
    }

    async fn on_event(self: Arc<Self>, event: &Event, client: &Client) {
        if self.over.load(Ordering::SeqCst) {
            return;
        }
        match event {
            Event::PairingQrCode(qr) => self.code(&qr.code),
            Event::PairSuccess(_) => {
                if let Err(e) = self.recognise(client).await {
                    log::warn!("WhatsApp: linked, but {e}");
                }
            }
            Event::PairError(_) => self.stop("failed", "Linking didn't work. Try again.", false),
            Event::PairingQrCodesExhausted(_) => self.stop("failed", "Nobody scanned the code. Try again when you have your phone at hand.", false),
            Event::Connected(_) => {
                if let Err(e) = self.recognise(client).await {
                    log::warn!("WhatsApp: connected, but {e}");
                }
                self.connected();
            }
            Event::Disconnected(_) => self.disconnected(),

            // Nearly all came through `Keeper` first. These didn't: the phone sent them again.
            Event::Messages(batch) => {
                let late: Vec<Incoming> = batch.iter().filter(|m| m.info.unavailable_request_id.is_some()).filter_map(incoming).collect();
                // These aren't offered again if they can't be stored.
                for _ in 0..3 {
                    if self.arrived(late.clone()).await.is_ok() || self.over.load(Ordering::SeqCst) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
            Event::ServerAck(a) if a.class.as_deref().is_none_or(|c| c == "message") => {
                if let Some(Wire::Real(line)) = self.wire() {
                    line.acks.heard(&a.id, Ack { at: a.timestamp.map(|t| t.as_secs()), error: a.error.clone() });
                }
                // Too much: what else is waiting to go mustn't follow.
                if a.error.as_deref() == Some("429") {
                    self.limited();
                }
            }
            Event::UndecryptableMessage(u) => {
                // Reactions, edits and the like: nobody would miss those.
                if u.decrypt_fail_mode == DecryptFailMode::Hide {
                    return;
                }
                let Some(m) = envelope(&u.info) else { return };
                let once = u.unavailable_type == UnavailableType::ViewOnce;
                self.change(move |who, state| Ok(state.chats.wa_unreadable(&who.acct, &who.me, &m, once)?.into_iter().collect())).await;
            }
            Event::Receipt(r) if r.r#type == ReceiptType::ReadSelf || (r.r#type == ReceiptType::Read && r.source.is_from_me) => {
                let Some(chat) = bare_jid(&r.source.chat) else { return };
                self.read_elsewhere(chat, Read::These(r.message_ids.iter().map(ToString::to_string).collect())).await;
            }

            Event::ContactUpdate(c) => {
                let saved = c.action.full_name.clone().or(c.action.first_name.clone());
                let ids = [bare_jid(&c.jid), c.action.pn_jid.as_deref().and_then(parse::bare), c.action.lid_jid.as_deref().and_then(parse::bare)];
                let find = |end: &str| ids.iter().flatten().find(|i| i.ends_with(end)).cloned();
                let (lid, pn) = (find("@lid"), find("@s.whatsapp.net"));
                let Some(id) = pn.clone().or(lid.clone()) else { return };
                self.called(vec![Called { id, saved, push: None }], lid.zip(pn).into_iter().collect()).await;
            }
            Event::GroupUpdate(g) => self.group_changed(g).await,
            Event::MuteUpdate(m) => {
                let Some(chat) = bare_jid(&m.jid) else { return };
                let muting = muting(m.action.muted == Some(true), m.action.mute_end_timestamp);
                self.change(move |who, state| Ok(vec![state.chats.wa_muted(&who.acct, &chat, muting)?])).await;
            }
            // What the phone lists when it catches up was in the history too.
            Event::ArchiveUpdate(a) if !a.from_full_sync => {
                let until = through(a.action.message_range.as_option(), a.action_timestamp.map(|t| t.as_secs()));
                let (Some(chat), done) = (bare_jid(&a.jid), a.action.archived == Some(true)) else { return };
                self.change(move |who, state| {
                    if done {
                        return until.map(|t| state.chats.wa_archived(&who.acct, &chat, &t)).transpose().map(|c| c.into_iter().collect());
                    }
                    let chat = state.chats.wa_chat_id(&who.acct, &chat)?;
                    state.chats.set_done(&who.acct, &chat, false)?;
                    Ok(vec![chat])
                })
                .await;
            }
            Event::MarkChatAsReadUpdate(m) if !m.from_full_sync => {
                let Some(chat) = bare_jid(&m.jid) else { return };
                if m.action.read == Some(true) {
                    let Some(until) = through(m.action.message_range.as_option(), m.action_timestamp.map(|t| t.as_secs())) else { return };
                    return self.read_elsewhere(chat, Read::Until(until)).await;
                }
                self.change(move |who, state| {
                    let chat = state.chats.wa_chat_id(&who.acct, &chat)?;
                    state.chats.set_unread(&who.acct, &chat, true)?;
                    Ok(vec![chat])
                })
                .await;
            }
            Event::DeleteChatUpdate(d) if !d.from_full_sync => {
                let until = through(d.action.message_range.as_option(), d.action_timestamp.map(|t| t.as_secs()));
                let (Some(chat), Some(until)) = (bare_jid(&d.jid), until) else { return };
                self.cleared(chat, until, true).await;
            }
            Event::ClearChatUpdate(d) if !d.from_full_sync => {
                let until = through(d.action.message_range.as_option(), d.action_timestamp.map(|t| t.as_secs()));
                let (Some(chat), Some(until)) = (bare_jid(&d.jid), until) else { return };
                self.cleared(chat, until, false).await;
            }
            Event::DeleteMessageForMeUpdate(d) if !d.from_full_sync => {
                let (Some(chat), id) = (bare_jid(&d.chat_jid), d.message_id.clone()) else { return };
                self.change(move |who, state| Ok(vec![state.chats.wa_delete(&who.acct, &chat, &id)?])).await;
            }

            Event::LoggedOut(_) => self.stop("unlinked", UNLINKED, false),
            Event::TemporaryBan(b) => self.banned(b.expire),
            Event::ReachoutTimelockUpdate(r) => {
                let ends = r.state.time_enforcement_ends.as_deref().and_then(|t| t.parse().ok()).map(ms);
                self.restricted(r.state.is_active == Some(true), ends);
            }
            // It would connect again by itself, a little later.
            Event::StreamError(e) if e.code == "429" => self.limited(),
            Event::StreamReplaced(_) => self.stop("replaced", "Another copy of PeetMail is using this WhatsApp link. Close it, then connect again.", true),
            Event::ClientOutdated(_) => self.stop("outdated", "WhatsApp doesn't accept this version of PeetMail any more. Update PeetMail to connect again.", true),
            Event::ConnectFailure(f) if !f.reason.should_reconnect() => {
                self.stop("refused", "WhatsApp refused the connection. Check that WhatsApp works on your phone before you connect again.", true);
            }
            _ => {}
        }
    }

    /// WhatsApp doesn't let the user write to people who haven't written to them, for a while.
    pub fn restricted(&self, on: bool, until: Option<i64>) {
        let until = until.filter(|_| on).or_else(|| on.then_some(i64::MAX)).unwrap_or(0);
        self.strangers.store(until, Ordering::SeqCst);
        self.say(Phase::Live, on.then(|| "WhatsApp has stopped you from writing to people who haven't written to you, for now. Your other chats work.".into()));
    }

    /// Whether that's so now.
    pub fn no_strangers(&self) -> bool {
        self.strangers.load(Ordering::SeqCst) > crate::chat::now()
    }

    pub fn banned(&self, left: Duration) {
        let until = chrono::Local::now() + chrono::Duration::from_std(left).unwrap_or_default();
        let words = format!("WhatsApp has restricted your number until {}. PeetMail won't connect until you tell it to. Look in WhatsApp on your phone for the reason.", until.format("%-d %B, %H:%M"));
        self.stop("banned", &words, true);
    }
}

/// A QR code as one SVG path of `size` by `size`, with the quiet edge phones need around it.
fn square(code: &str) -> Option<(usize, String)> {
    const EDGE: usize = 4;
    let qr = qrcode::QrCode::with_error_correction_level(code, qrcode::EcLevel::L).ok()?;
    let width = qr.width();
    let mut path = String::new();
    for (i, colour) in qr.to_colors().into_iter().enumerate() {
        if colour == qrcode::Color::Dark {
            path.push_str(&format!("M{} {}h1v1h-1z", i % width + EDGE, i / width + EDGE));
        }
    }
    Some((width + 2 * EDGE, path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::protobuf::MessageField;

    #[test]
    fn what_was_done_on_the_phone_counts_up_to_the_message_it_was_about() {
        let range = |last: Option<i64>, messages: &[(i64, &str)]| {
            let key = |id: &str| if id.is_empty() { MessageField::none() } else { MessageField::some(built!(wa::MessageKey { id: Some(id.into()) })) };
            let messages = messages.iter().map(|(t, id)| built!(wa::sync_action_value::SyncActionMessage { key: key(id), timestamp: Some(*t) })).collect();
            built!(wa::sync_action_value::SyncActionMessageRange { last_message_timestamp: last, messages: messages })
        };
        let all_of = |t: i64| Some(Span { through: t * 1000 + 999, with: vec![] });
        const T: i64 = 1_800_000_000;
        assert_eq!(through(Some(&range(Some(T), &[])), Some(1_900_000_000)), all_of(T), "not when it was done");
        assert_eq!(through(Some(&range(Some(T * 1000 + 123), &[])), None), all_of(T), "in milliseconds");
        assert_eq!(through(Some(&range(None, &[(5, "a"), (T, "")])), None), all_of(T));
        assert_eq!(through(Some(&range(None, &[])), Some(T)), all_of(T));
        assert_eq!(through(Some(&range(Some(T), &[(T - 9, "a"), (T, "b")])), None), Some(Span { through: T * 1000 - 1, with: vec!["b".into()] }), "of the last second only what's named");
        assert_eq!(through(Some(&range(Some(T + 5), &[(T, "b")])), None), all_of(T + 5), "names of earlier ones don't end it");
        assert_eq!((through(None, None), through(None, Some(0))), (None, None), "nothing goes on a guess");
    }

    #[test]
    fn session_files_are_found_by_their_number() {
        let dir = std::env::temp_dir().join(format!("peetmail-wa-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["whatsapp-3.db", "whatsapp-3.db-wal", "whatsapp-12.db-shm", "chat.db", "whatsapp-x.db", "whatsapp-4.txt"] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        let mut found = files(&dir);
        found.sort_unstable();
        assert_eq!(found, [3, 3, 12]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_code_is_drawn_with_an_edge_around_it() {
        let (size, path) = square("2@abc,def,ghi").unwrap();
        assert!(size > 21 + 8 - 1);
        // The top left corner of the finder pattern.
        assert!(path.starts_with("M4 4h1v1h-1z"), "{path}");
    }
}
