//! PeetMail as a linked device, next to WhatsApp Web and the phone itself: connecting, and
//! what arrives.
//!
//! WhatsApp hands a message over once. It's told that one arrived only when whoever this device
//! is for has kept it (`Host`), and none is accepted while that can't be done.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use tokio::sync::Notify;
use whatsapp_rust::bot::{Bot, BotHandle};
use whatsapp_rust::types::events::{DecryptFailMode, Event as Said, GroupUpdate, InboundMessage, UnavailableType};
use whatsapp_rust::wacore::stanza::groups::{GroupNotificationAction, GroupParticipantInfo};
use whatsapp_rust::wacore::store::DevicePropsOverride;
use whatsapp_rust::wacore::store::traits::Backend;
use whatsapp_rust::wacore::types::message::{EditAttribute, MessageInfo};
use whatsapp_rust::wacore::types::presence::ReceiptType;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{Client, EventDelivery, HistorySyncDurabilityHook, HistorySyncKey, HistorySyncMetadata, InboundDurabilityHook, Jid, PresencePolicy, async_trait};

use crate::Fault;
use crate::ids::{bare_jid, is_chat, ms, without_numbers};
use crate::line::{Ack, Line};
use crate::say::{Change, Event, Incoming, Me, Past, Person, Span, person, why};

/// How many events may wait their turn; any more are lost. A phone tells of every contact at once.
const EVENTS: usize = 65_536;
/// The most a part of the history may unpack to.
const MAX_HISTORY: u64 = 1 << 30;
/// A phone can stop short of 100%.
const STOPPED_SHORT: Duration = Duration::from_secs(120);
/// Between tries to get a part of the history that didn't come in.
const PART_AGAIN: Duration = Duration::from_secs(3600);
/// One that was announced this recently is still on its way.
const ON_ITS_WAY: Duration = Duration::from_secs(1800);

/// What tells one part of the history from another: chat, sender and id of its announcement.
pub type PartKey = (String, String, String);

/// Who the device is for.
#[async_trait]
pub trait Host: Send + Sync + 'static {
    /// Something happened. WhatsApp won't say it again, also if it can't be kept. This holds up
    /// whatever happens after it.
    async fn hear(&self, event: Event) -> Result<(), Fault>;

    /// Something that has to be kept: Ok once it is, and WhatsApp hears that it arrived only after
    /// that.
    async fn keep(&self, event: Event) -> Result<(), Fault>;

    /// The same for messages that came together.
    async fn arrived(&self, messages: Vec<Incoming>) -> Result<(), Fault>;

    // The history comes in parts, each announced once. The announcement is kept until its part
    // is in, so one that was cut off can be fetched after a restart.

    /// Ok once it's kept.
    async fn part(&self, key: PartKey, announcement: Vec<u8>) -> Result<(), Fault>;
    async fn part_done(&self, key: PartKey) -> Result<(), Fault>;
    /// Those that were announced and aren't in.
    async fn unfinished(&self) -> Result<Vec<(PartKey, Vec<u8>)>, Fault>;
    /// One is about to be tried again. False when that's been done often enough: it's given up.
    async fn part_tried(&self, key: PartKey) -> Result<bool, Fault>;
}

pub struct Device {
    host: Weak<dyn Host>,
    line: OnceLock<Line>,
    /// Who it is for has heard whose phone this is. Saying so happens once, and before all else.
    known: tokio::sync::Mutex<bool>,
    over: AtomicBool,
    bot: Mutex<Option<Bot>>,
    running: Mutex<Option<BotHandle>>,
    /// Counts parts of the history.
    parts: AtomicU64,
    /// When those were announced, or tried again, that were in this run.
    announced: Mutex<HashMap<PartKey, Instant>>,
    /// Connected again: what's missing can be fetched now.
    fetch: Arc<Notify>,
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The library holds on to this for as long as it has a client, and the device holds the
/// client: so only a weak hold on that.
struct Keeper(Weak<Device>);

impl Keeper {
    fn device(&self) -> Result<Arc<Device>, Fault> {
        self.0.upgrade().filter(|d| !d.over.load(Ordering::SeqCst)).ok_or_else(|| "this session is over".into())
    }
}

#[async_trait]
impl InboundDurabilityHook for Keeper {
    async fn on_messages(&self, client: Arc<Client>, batch: &[InboundMessage]) -> Result<(), Fault> {
        let d = self.device()?;
        d.recognise(&client).await?;
        let messages: Vec<Incoming> = batch.iter().filter_map(incoming).collect();
        if messages.is_empty() { Ok(()) } else { d.host()?.arrived(messages).await }
    }
}

fn part_key(k: &HistorySyncKey) -> PartKey {
    (k.chat.clone(), k.sender.clone(), k.id.clone())
}

#[async_trait]
impl HistorySyncDurabilityHook for Keeper {
    async fn on_notification(&self, key: &HistorySyncKey, _: &HistorySyncMetadata<'_>, notification: &[u8]) -> Result<(), Fault> {
        let d = self.device()?;
        locked(&d.announced).insert(part_key(key), Instant::now());
        d.host()?.part(part_key(key), notification.to_vec()).await
    }

    async fn on_compressed_chunk(&self, key: &HistorySyncKey, _: &HistorySyncMetadata<'_>, compressed: &[u8]) -> Result<(), Fault> {
        let d = self.device()?;
        let Some(Line::Real(line)) = d.line.get() else { return Err("not connected".into()) };
        d.recognise(&line.client).await?;
        let raw = whatsapp_rust::wacore_binary::zlib_pool::decompress_zlib_pooled(compressed, MAX_HISTORY)?;
        let history = whatsapp_rust::waproto::codec::history_sync_decode(&raw[..])?;
        drop(raw);
        let kept = d.history(history).await;
        locked(&d.announced).remove(&part_key(key));
        kept?;
        d.host()?.part_done(part_key(key)).await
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
    if info.is_status_stanza || !is_chat(&src.chat) {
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

/// What happened in a group, if it's anything the chat shows.
fn change(g: &GroupUpdate) -> Option<Change> {
    use GroupNotificationAction as A;
    let ids = |p: &[GroupParticipantInfo]| p.iter().filter_map(|p| bare_jid(p.phone_number.as_ref().unwrap_or(&p.jid))).collect::<Vec<_>>();
    let mut c = Change {
        chat: bare_jid(&g.group_jid)?,
        id: format!("event:{}:{}", g.notification_id.as_deref().unwrap_or_default(), g.action_index),
        at: g.timestamp.as_secs(),
        by: g.participant.as_ref().and_then(|p| bare_jid(g.participant_pn.as_ref().unwrap_or(p))),
        ..Change::default()
    };
    match &*g.action {
        A::Subject { subject, .. } => c.subject = Some(subject.clone()),
        A::Add { participants, .. } => c.came = ids(participants),
        A::Remove { participants, .. } => c.left = ids(participants),
        A::Ephemeral { expiration, .. } => c.vanish = Some(*expiration),
        _ => return None,
    }
    Some(c)
}

/// What a part of the history says, in the order it has to be heard: who's who comes first.
fn told(mut h: wa::HistorySync) -> Vec<Event> {
    let mut people: Vec<Person> = std::mem::take(&mut h.phone_number_to_lid_mappings).into_iter().filter_map(|m| person(m.lid_jid, m.pn_jid)).filter(|p| p.lid.is_some()).collect();
    // "-" is WhatsApp's for "no name".
    people.extend(std::mem::take(&mut h.pushnames).into_iter().filter_map(|p| Some(Person { id: p.id?, push: Some(p.pushname.filter(|n| n != "-")?), ..Person::default() })));
    let mut chats = vec![];
    for c in std::mem::take(&mut h.conversations) {
        if !c.id.parse().is_ok_and(|j| is_chat(&j)) {
            continue;
        }
        let set = c.mute_end_time.is_some_and(|t| t > 0) || c.ephemeral_expiration.is_some_and(|v| v > 0);
        if !c.messages.is_empty() || set {
            chats.push(Event::Past { past: Box::new(Past::of(c)), more: false });
            continue;
        }
        // Most of what a phone lists has nothing in it. Then only who it is matters.
        let name = c.name.or(c.display_name);
        // It can come with both, and one of them is the id itself.
        let other = if c.id.ends_with("@lid") { c.pn_jid } else { c.lid_jid };
        let who = person(Some(c.id.clone()), other).unwrap_or(Person { id: c.id, ..Person::default() });
        if name.is_some() || who.lid.is_some() {
            people.push(Person { saved: name, ..who });
        }
    }
    let people = (!people.is_empty()).then_some(Event::People { people });
    people.into_iter().chain(chats).collect()
}

impl Device {
    fn new(host: Weak<dyn Host>, known: bool) -> Arc<Self> {
        Arc::new(Self {
            host,
            line: OnceLock::new(),
            known: tokio::sync::Mutex::new(known),
            over: AtomicBool::new(false),
            bot: Mutex::default(),
            running: Mutex::default(),
            parts: AtomicU64::new(0),
            announced: Mutex::default(),
            fetch: Arc::default(),
        })
    }

    /// Opens a session, without connecting yet (`start`). `known`: a phone is linked to it
    /// already.
    pub async fn open(store: impl Backend + 'static, name: &str, known: bool, host: Weak<dyn Host>) -> Result<Arc<Self>, Fault> {
        let device = Self::new(host, known);
        let events = Arc::downgrade(&device);
        let keeper = Arc::new(Keeper(Arc::downgrade(&device)));
        let bot = Bot::builder()
            .with_backend(store)
            // Never online, so the phone keeps notifying, and nobody sees PeetMail running.
            .with_presence_policy(PresencePolicy::Manual)
            .with_device_props(DevicePropsOverride::new().with_os(name))
            .with_event_delivery(EventDelivery::Ordered { capacity: EVENTS })
            .with_inbound_durability_hook_arc(keeper.clone())
            .with_history_sync_durability_hook_arc(keeper)
            .on_event(move |event, client| {
                let d = events.upgrade();
                async move {
                    if let Some(d) = d.filter(|d| !d.over.load(Ordering::SeqCst)) {
                        d.on_event(&event, &client).await;
                    }
                }
            })
            .build()
            .await?;
        let _ = device.line.set(Line::real(bot.client()));
        *locked(&device.bot) = Some(bot);
        Ok(device)
    }

    /// One that's linked to the tests' stand-in.
    #[cfg(debug_assertions)]
    pub fn fake(phone: crate::fake::Phone, known: bool, host: Weak<dyn Host>) -> Arc<Self> {
        let device = Self::new(host, known);
        let _ = device.line.set(Line::Fake(phone));
        device
    }

    /// Connects, and shows codes to scan if no phone is linked yet.
    pub fn start(self: &Arc<Self>) {
        if self.over.load(Ordering::SeqCst) {
            return;
        }
        #[cfg(debug_assertions)]
        if let Some(Line::Fake(p)) = self.line.get() {
            tokio::spawn(p.clone().run(self.clone()));
            return;
        }
        if let Some(bot) = locked(&self.bot).take() {
            *locked(&self.running) = Some(bot.spawn());
            tokio::spawn(fetch_parts(Arc::downgrade(self), self.fetch.clone()));
        }
    }

    pub fn line(&self) -> Option<&Line> {
        self.line.get()
    }

    pub fn is_over(&self) -> bool {
        self.over.load(Ordering::SeqCst)
    }

    /// Nothing more is heard from it.
    pub fn end(&self) {
        self.over.store(true, Ordering::SeqCst);
        self.fetch.notify_one();
    }

    /// Closes the connection, writing down where it was. Not from inside what it's telling,
    /// which it waits for.
    pub async fn close(&self) {
        drop(locked(&self.bot).take());
        let running = locked(&self.running).take();
        if let Some(running) = running {
            let _ = running.shutdown().await;
        }
    }

    pub(crate) fn host(&self) -> Result<Arc<dyn Host>, Fault> {
        self.host.upgrade().filter(|_| !self.is_over()).ok_or_else(|| "this session is over".into())
    }

    /// Says what happened. What can't be kept is lost, unless it's told again.
    pub(crate) async fn tell(&self, event: Event) -> Result<(), Fault> {
        self.host()?.hear(event).await
    }

    async fn mention(&self, event: Event) {
        if let Err(e) = self.tell(event).await
            && !self.is_over()
        {
            log::error!("WhatsApp: {}", without_numbers(&e.to_string()));
        }
    }

    /// Whose account it is, from the client: messages can come in before word that linking worked.
    async fn recognise(&self, client: &Client) -> Result<(), Fault> {
        if *self.known.lock().await {
            return Ok(());
        }
        let pn = client.pn().and_then(|j| bare_jid(&j)).ok_or("not linked yet")?;
        self.settle(Me { pn, lid: client.lid().and_then(|j| bare_jid(&j)) }).await
    }

    /// The phone has said yes.
    pub(crate) async fn settle(&self, me: Me) -> Result<(), Fault> {
        let mut known = self.known.lock().await;
        if !*known {
            self.host()?.keep(Event::Linked { me }).await?;
            *known = true;
        }
        Ok(())
    }

    pub(crate) async fn code(&self, code: &str) {
        // It was linked, and now it's being asked to link: the phone has let it go.
        let known = *self.known.lock().await;
        self.mention(if known { Event::LoggedOut } else { Event::Code { code: code.into() } }).await;
    }

    pub(crate) async fn refuse(&self, why: &str, until: Option<i64>) {
        self.mention(Event::Refused { why: why.into(), until }).await;
    }

    pub(crate) async fn connected(self: &Arc<Self>) {
        self.mention(Event::Connected).await;
        if let Some(Line::Real(line)) = self.line.get() {
            line.anew().await;
        }
        self.fetch.notify_one();
    }

    /// Fetches the parts of the history that were announced and never came in.
    async fn fetch_missing(&self) -> Result<(), Fault> {
        let Some(Line::Real(line)) = self.line.get() else { return Ok(()) };
        if !line.client.is_logged_in() {
            return Ok(());
        }
        let (host, now) = (self.host()?, Instant::now());
        for (key, data) in host.unfinished().await? {
            let coming = locked(&self.announced).get(&key).is_some_and(|at| now.duration_since(*at) < ON_ITS_WAY);
            if coming {
                continue;
            }
            if !host.part_tried(key.clone()).await? {
                log::error!("WhatsApp: a part of the history couldn't be fetched, and is given up");
                continue;
            }
            locked(&self.announced).insert(key.clone(), Instant::now());
            let (chat, sender, id) = key.clone();
            if let Err(e) = line.client.replay_history_sync_notification(&HistorySyncKey::new(chat, sender, id), &data).await {
                log::warn!("WhatsApp: a part of the history that was cut off: {}", without_numbers(&e.to_string()));
                // For the next time it connects, or in an hour.
                locked(&self.announced).remove(&key);
            }
        }
        Ok(())
    }

    /// What a phone sends along when it's linked, a part at a time.
    pub(crate) async fn history(self: &Arc<Self>, h: wa::HistorySync) -> Result<(), Fault> {
        let part = self.parts.fetch_add(1, Ordering::SeqCst) + 1;
        let progress = h.progress;
        let mut kept = Ok(());
        for event in told(h) {
            kept = self.host()?.keep(event).await;
            if kept.is_err() {
                log::error!("WhatsApp: a part of the history wasn't stored");
                break;
            }
        }
        let over = progress.is_none_or(|p| p >= 100);
        if kept.is_ok() && over {
            self.history_over().await;
            return Ok(());
        }
        self.mention(Event::History { state: "fetching".into(), progress: progress.filter(|_| !over) }).await;
        let d = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(STOPPED_SHORT).await;
            if d.parts.load(Ordering::SeqCst) == part {
                d.history_over().await;
            }
        });
        kept
    }

    /// No more of it is coming for now. Whether all of it came.
    async fn history_over(&self) {
        let missing = match self.host() {
            // The one that's just in is still on that list.
            Ok(host) => host.unfinished().await.is_ok_and(|all| all.iter().any(|(k, _)| !locked(&self.announced).contains_key(k))),
            Err(_) => return,
        };
        self.mention(Event::History { state: if missing { "failed" } else { "done" }.into(), progress: None }).await;
    }

    async fn on_event(self: Arc<Self>, event: &Said, client: &Client) {
        let read = |chat: String, messages: Vec<String>, until: Option<Span>| Event::Read { chat, messages, until };
        match event {
            Said::PairingQrCode(qr) => self.code(&qr.code).await,
            Said::PairSuccess(_) => {
                if let Err(e) = self.recognise(client).await {
                    log::warn!("WhatsApp: linked, but {e}");
                }
            }
            Said::PairError(_) => self.mention(Event::Failed { why: "other".into() }).await,
            Said::PairingQrCodesExhausted(_) => self.mention(Event::Failed { why: "unscanned".into() }).await,
            Said::Connected(_) => {
                if let Err(e) = self.recognise(client).await {
                    log::warn!("WhatsApp: connected, but {e}");
                }
                self.connected().await;
            }
            Said::Disconnected(_) => self.mention(Event::Disconnected).await,
            Said::OfflineSyncCompleted(_) => self.mention(Event::CaughtUp).await,

            // Nearly all came through `Keeper` first. These didn't: the phone sent them again.
            Said::Messages(batch) => {
                let late: Vec<Incoming> = batch.iter().filter(|m| m.info.unavailable_request_id.is_some()).filter_map(incoming).collect();
                // These aren't offered again if they can't be stored.
                for m in late {
                    for _ in 0..3 {
                        if self.is_over() || self.tell(Event::message(m.clone())).await.is_ok() {
                            break;
                        }
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                }
            }
            Said::ServerAck(a) if a.class.as_deref().is_none_or(|c| c == "message") => {
                if let Some(Line::Real(line)) = self.line.get() {
                    line.acks.heard(&a.id, Ack { at: a.timestamp.map(|t| t.as_secs()), error: a.error.clone() });
                }
                // Too much: what else is waiting to go mustn't follow.
                if a.error.as_deref() == Some("429") {
                    self.refuse(why::LIMITED, None).await;
                }
            }
            Said::UndecryptableMessage(u) => {
                // Reactions, edits and the like: nobody would miss those.
                if u.decrypt_fail_mode == DecryptFailMode::Hide {
                    return;
                }
                let Some(m) = envelope(&u.info) else { return };
                self.mention(Event::Unreadable { message: Box::new(m), once: u.unavailable_type == UnavailableType::ViewOnce }).await;
            }
            Said::Receipt(r) if r.r#type == ReceiptType::ReadSelf || (r.r#type == ReceiptType::Read && r.source.is_from_me) => {
                let Some(chat) = bare_jid(&r.source.chat) else { return };
                self.mention(read(chat, r.message_ids.iter().map(ToString::to_string).collect(), None)).await;
            }

            Said::ContactUpdate(c) => {
                let saved = c.action.full_name.clone().or(c.action.first_name.clone());
                // Any of the three can be either.
                let (pn, lid) = (c.action.pn_jid.clone(), c.action.lid_jid.clone());
                let who = person(pn.clone().or(Some(c.jid.to_string())), lid.or(Some(c.jid.to_string()))).or_else(|| person(Some(c.jid.to_string()), pn));
                let Some(who) = who else { return };
                self.mention(Event::People { people: vec![Person { saved, ..who }] }).await;
            }
            Said::GroupUpdate(g) => {
                if let Some(change) = change(g) {
                    self.mention(Event::Changed { change }).await;
                }
            }
            Said::MuteUpdate(m) => {
                let Some(chat) = bare_jid(&m.jid) else { return };
                self.mention(Event::Muted { chat, muted: m.action.muted == Some(true), until: m.action.mute_end_timestamp }).await;
            }
            // What the phone lists when it catches up was in the history too.
            Said::ArchiveUpdate(a) if !a.from_full_sync => {
                let Some(chat) = bare_jid(&a.jid) else { return };
                if a.action.archived != Some(true) {
                    return self.mention(Event::Archived { chat, until: None }).await;
                }
                let Some(until) = through(a.action.message_range.as_option(), a.action_timestamp.map(|t| t.as_secs())) else { return };
                self.mention(Event::Archived { chat, until: Some(until) }).await;
            }
            Said::MarkChatAsReadUpdate(m) if !m.from_full_sync => {
                let Some(chat) = bare_jid(&m.jid) else { return };
                if m.action.read != Some(true) {
                    return self.mention(Event::Unread { chat }).await;
                }
                let Some(until) = through(m.action.message_range.as_option(), m.action_timestamp.map(|t| t.as_secs())) else { return };
                self.mention(read(chat, vec![], Some(until))).await;
            }
            Said::DeleteChatUpdate(d) if !d.from_full_sync => {
                let until = through(d.action.message_range.as_option(), d.action_timestamp.map(|t| t.as_secs()));
                let (Some(chat), Some(until)) = (bare_jid(&d.jid), until) else { return };
                self.mention(Event::Cleared { chat, until, whole: true }).await;
            }
            Said::ClearChatUpdate(d) if !d.from_full_sync => {
                let until = through(d.action.message_range.as_option(), d.action_timestamp.map(|t| t.as_secs()));
                let (Some(chat), Some(until)) = (bare_jid(&d.jid), until) else { return };
                self.mention(Event::Cleared { chat, until, whole: false }).await;
            }
            Said::DeleteMessageForMeUpdate(d) if !d.from_full_sync => {
                let Some(chat) = bare_jid(&d.chat_jid) else { return };
                self.mention(Event::Removed { chat, message: d.message_id.clone() }).await;
            }

            Said::LoggedOut(_) => self.mention(Event::LoggedOut).await,
            Said::TemporaryBan(b) => self.refuse(why::BANNED, Some(crate::ids::now() + i64::try_from(b.expire.as_millis()).unwrap_or(0))).await,
            Said::ReachoutTimelockUpdate(r) => {
                let ends = r.state.time_enforcement_ends.as_deref().and_then(|t| t.parse().ok()).map(ms);
                let until = (r.state.is_active == Some(true)).then(|| ends.unwrap_or(i64::MAX));
                self.mention(Event::Restricted { until }).await;
            }
            // It would connect again by itself, a little later.
            Said::StreamError(e) if e.code == "429" => self.refuse(why::LIMITED, None).await,
            Said::StreamReplaced(_) => self.refuse(why::REPLACED, None).await,
            Said::ClientOutdated(_) => self.refuse(why::OUTDATED, None).await,
            Said::ConnectFailure(f) if !f.reason.should_reconnect() => self.refuse(why::REFUSED, None).await,
            _ => {}
        }
    }
}

/// Gets what's missing of the history whenever it connects, and every hour after that.
async fn fetch_parts(device: Weak<Device>, now: Arc<Notify>) {
    loop {
        // No hold on the device meanwhile: it has to be able to go.
        let _ = tokio::time::timeout(PART_AGAIN, now.notified()).await;
        let Some(d) = device.upgrade().filter(|d| !d.is_over()) else { return };
        if let Err(e) = d.fetch_missing().await
            && !d.is_over()
        {
            log::warn!("WhatsApp: {}", without_numbers(&e.to_string()));
        }
    }
}

/// What's known of groups in this run. Each is looked up once: one after another, whoever wants to
/// know, never a volley. One that couldn't be is left alone for a while.
#[derive(Default)]
pub struct Groups(tokio::sync::Mutex<HashMap<String, Result<crate::say::Group, Instant>>>);

/// Between looking up one group and the next.
const GROUP_PAUSE: Duration = Duration::from_secs(1);
pub const GROUP_AGAIN: Duration = Duration::from_secs(600);

impl Groups {
    pub async fn get(&self, line: &Line, id: &str) -> crate::line::Result<crate::say::Group> {
        let mut all = self.0.lock().await;
        match all.get(id) {
            Some(Ok(group)) => return Ok(group.clone()),
            Some(Err(at)) if at.elapsed() < GROUP_AGAIN => return Err(crate::line::code::FAILED.into()),
            _ => {}
        }
        let got = line.group(id).await;
        all.insert(id.into(), got.clone().map_err(|_| Instant::now()));
        tokio::time::sleep(GROUP_PAUSE).await;
        got
    }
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
    fn a_part_of_the_history_says_who_is_who_first() {
        let m = built!(wa::HistorySyncMsg { message: MessageField::some(built!(wa::WebMessageInfo { key: MessageField::some(built!(wa::MessageKey { id: Some("A".into()) })) })) });
        let h = built!(wa::HistorySync {
            conversations: vec![
                built!(wa::Conversation { id: "1@g.us".into(), messages: vec![m] }),
                built!(wa::Conversation { id: "2@s.whatsapp.net".into(), name: Some("Sam".into()), pn_jid: Some("2@s.whatsapp.net".into()), lid_jid: Some("8@lid".into()) }),
                built!(wa::Conversation { id: "3@s.whatsapp.net".into() }),
                built!(wa::Conversation { id: "4@s.whatsapp.net".into(), mute_end_time: Some(9) }),
                built!(wa::Conversation { id: "status@broadcast".into() }),
            ],
            pushnames: vec![built!(wa::Pushname { id: Some("5@s.whatsapp.net".into()), pushname: Some("Kim".into()) }), built!(wa::Pushname { id: Some("6@s.whatsapp.net".into()), pushname: Some("-".into()) })],
            phone_number_to_lid_mappings: vec![built!(wa::PhoneNumberToLIDMapping { lid_jid: Some("9@lid".into()), pn_jid: Some("7@s.whatsapp.net".into()) })],
        });
        let all = told(h);
        let Event::People { people } = &all[0] else { panic!("{all:?}") };
        let who: Vec<_> = people.iter().map(|p| (p.id.split('@').next().unwrap(), p.saved.as_deref().or(p.push.as_deref()), p.lid.as_deref())).collect();
        assert_eq!(who, [("7", None, Some("9@lid")), ("5", Some("Kim"), None), ("2", Some("Sam"), Some("8@lid"))]);
        let chats: Vec<_> = all[1..].iter().map(|e| if let Event::Past { past, .. } = e { past.chat.as_str() } else { "?" }).collect();
        assert_eq!(chats, ["1@g.us", "4@s.whatsapp.net"]);
    }
}
