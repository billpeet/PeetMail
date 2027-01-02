//! The bridge at work. One task does everything that changes something, one thing after another;
//! what takes long (a download, what a PC wants done) runs beside it and reports back.
//!
//! **Nothing is confirmed early.** What the helper tells counts as received once the sync server
//! has it (`write`). Until then Signal keeps it. If the bridge is stopped in between, the helper
//! tells it again, and the PCs hear it twice: that's harmless.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use peetmail_bridge_protocol::bridge::{Locked, Running};
use peetmail_bridge_protocol::file::StoredFile;
use peetmail_bridge_protocol::log::{Event, LogId, Picture, Record};
use peetmail_bridge_protocol::say::{Code, Command, FromBridge, Head, Hello, Op, Said as Word, Status, ToBridge};
use peetmail_bridge_protocol::{Error, PROTOCOL, clock};
use ring::digest;
use serde_json::{Value, json};
use tokio::sync::{Semaphore, mpsc};

use crate::account::{Account, Kept, Session, Stopped, stored};
use crate::disk::{self, Disk, Row};
use crate::helper::{self, Helper, Said, Start};
use crate::log;
use crate::server::{Heard, Patience, Server, Trouble};
use crate::service::{self, Job, MAX_PICTURE, Service, Told};

/// The most a file may weigh that a PC wants to open: what Signal's apps stop at, and enough in
/// memory at a time for WhatsApp too.
const MAX_FILE: u64 = 105 * 1024 * 1024;
/// For what's fetched without anybody waiting for it.
const FETCH: Duration = Duration::from_secs(300);
/// signal-helper tries three times to get the phone's history, and then not before it's started again.
fn history_again() -> Duration {
    let test = std::env::var("HISTORY_AGAIN_SECS").ok().filter(|_| cfg!(debug_assertions)).and_then(|s| s.parse().ok());
    Duration::from_secs(test.unwrap_or(3600))
}
/// It only says what people are called when it starts.
const NAMES_AGAIN: Duration = Duration::from_secs(10);
/// For the phone to take the old device off its list.
const LEAVE: Duration = Duration::from_secs(30);
/// How often a record isn't taken before the PCs hear of it.
const STUCK: u32 = 3;
/// Between one picture from the history and the next. On WhatsApp at the pace of somebody looking
/// through them.
const fn pause(service: Service) -> Duration {
    Duration::from_secs(match service {
        Service::Signal => 1,
        Service::WhatsApp => 5,
    })
}

pub struct Config {
    pub server: String,
    pub code: Option<Code>,
    pub dir: std::path::PathBuf,
    /// The helper for each service: where its program is.
    pub signal: String,
    pub whatsapp: String,
}

/// Where the helpers are.
struct Helpers {
    signal: String,
    whatsapp: String,
}

impl Helpers {
    fn of(&self, service: Service) -> &str {
        match service {
            Service::Signal => &self.signal,
            Service::WhatsApp => &self.whatsapp,
        }
    }
}

/// Why it can't go on.
#[derive(Debug)]
pub enum Stop {
    /// A PC signed it out.
    SignedOut,
    /// This didn't work, and the next thing may.
    NotKept(String),
}

impl From<Trouble> for Stop {
    fn from(t: Trouble) -> Self {
        if t == Trouble::SignedOut { Self::SignedOut } else { Self::NotKept(t.to_string()) }
    }
}

type Done = Result<(), Stop>;

fn not_kept(e: impl std::fmt::Display) -> Stop {
    Stop::NotKept(e.to_string())
}

/// What came of something that ran beside the rest.
enum Report {
    /// What a PC wanted. `got`: what the helper said of it.
    Command { from: i64, id: String, account: u64, op: String, what: Value, got: Result<Value, String> },
    /// A picture is here.
    Fetched { n: u64, got: Result<Vec<u8>, String> },
    /// And on the server.
    Stored { n: u64, log: LogId, got: Result<(), Trouble> },
}

/// A phone being linked.
struct Linking {
    service: Service,
    run: u64,
    helper: Helper,
    session: Session,
    /// Who wants it, and the command that said so.
    from: i64,
    about: String,
    scanned: bool,
}

pub struct Bridge {
    disk: Disk,
    server: Arc<Server>,
    helpers: Helpers,
    r: Running,
    hello: Hello,
    accounts: Vec<Account>,
    pictures: BTreeMap<u64, Job>,
    /// Never used twice: something about an earlier one may still be on its way.
    next_picture: u64,
    linking: Option<Linking>,
    /// A number for each run of the helper.
    runs: u64,
    tell: mpsc::UnboundedSender<(u64, Said)>,
    report: mpsc::UnboundedSender<Report>,
    fetching: bool,
    fetch_after: Instant,
    /// Only one file at a time: each is in memory a few times over, here and in the helper.
    files: Arc<Semaphore>,
    heard: mpsc::UnboundedReceiver<Heard>,
    /// When it started, by `clock`.
    began: i64,
    /// The server is there, and doesn't store anything.
    stuck: bool,
    /// The live stream came back while something else was being done.
    reconnected: bool,
}

/// Milliseconds since 1970.
fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn hash(code: &Code) -> String {
    digest::digest(&digest::SHA256, code.to_string().as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Runs until it's signed out, or something is wrong that starting again won't solve by itself.
pub async fn run(config: Config) -> String {
    match Box::pin(start(config)).await {
        Ok(never) => never,
        Err(why) => why,
    }
}

async fn start(config: Config) -> Result<String, String> {
    let began = clock::now();
    let mut disk = Disk::open(&config.dir).map_err(|e| format!("The bridge's folder can't be used: {e}"))?;
    let saved = disk.load().map_err(|e| format!("bridge.json can't be read: {e}"))?;
    let (mut kept, mut locked, new) = match (saved, &config.code) {
        // The code may stay in the container's settings. Only another one means anything.
        (Some((kept, locked)), code) if code.as_ref().is_none_or(|c| hash(c) == kept.code) => (kept, locked, false),
        (_, Some(code)) => (disk::Kept::new(hash(code)), Locked::pair(code), true),
        (_, None) => return Err("This bridge isn't paired. In PeetMail, go to Settings → Chat bridge and choose Add a bridge, and start this with the code it shows as PAIRING_CODE.".into()),
    };
    let token = locked.token().cloned().ok_or("PAIRING_CODE has no token in it. Get a new one in PeetMail.")?;
    let server = Arc::new(Server::new(&config.server, token));
    let (tell, mut heard) = mpsc::unbounded_channel();
    let listening = server.clone();
    tokio::spawn(async move { listening.listen(tell).await });

    log::say(if new { "waiting for a PC, to be paired" } else { "waiting for a PC, to be unlocked" });
    let mut r = loop {
        let to = match heard.recv().await {
            Some(Heard::Ready) => None,
            Some(Heard::Word { from, word: ToBridge::Ask(_) }) => Some(from),
            Some(Heard::Word { word: ToBridge::Unlock(key), .. }) => match locked.open(&key) {
                Ok(r) => break r,
                Err(e) => {
                    log::say(format!("a PC tried to unlock it: {e}"));
                    continue;
                }
            },
            Some(Heard::Word { .. }) => continue,
            Some(Heard::SignedOut) | None => return Err(signed_out()),
        };
        for word in locked.words() {
            if let Err(e) = server.say(to, &word).await {
                log::say(e.to_string());
            }
        }
    };
    if new {
        // For keys that nobody will send again.
        disk.clear()?;
    }
    disk.save(&mut kept, &r)?;
    if kept.first_token {
        // The user has seen the one it came with, and it's in the container's settings.
        let mut patience = Patience::new();
        let token = loop {
            match server.renew_token().await {
                Ok(token) => break token,
                Err(Trouble::SignedOut) => return Err(signed_out()),
                Err(e) => log::say(format!("getting a token: {e}")),
            }
            patience.wait().await;
        };
        r.set_token(token.clone());
        kept.first_token = false;
        disk.save(&mut kept, &r)?;
        server.use_token(token);
    }
    log::say("unlocked");

    let (tell, mut said) = mpsc::unbounded_channel();
    let (report, mut reports) = mpsc::unbounded_channel();
    disk.clear_tmp()?;
    let mut b = Bridge::new(disk, server, Helpers { signal: config.signal, whatsapp: config.whatsapp }, r, tell, report, heard, began)?;
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ready = true;
    loop {
        let done = if std::mem::take(&mut ready) || std::mem::take(&mut b.reconnected) {
            b.connected(clock::now() - began).await
        } else {
            tokio::select! {
                w = b.heard.recv() => match w {
                    Some(Heard::Ready) => b.connected(clock::now() - began).await,
                    Some(Heard::Word { from, word }) => b.word(&mut kept, from, word, clock::now() - began).await,
                    Some(Heard::SignedOut) | None => Err(Stop::SignedOut),
                },
                Some((run, s)) = said.recv() => b.helper_said(run, s, clock::now() - began).await,
                Some(res) = reports.recv() => b.finished(res, clock::now() - began).await,
                _ = tick.tick() => { b.tick(); Ok(()) }
            }
        };
        match done {
            Ok(()) => {}
            Err(Stop::SignedOut) => return Err(signed_out()),
            Err(Stop::NotKept(why)) => log::say(why),
        }
    }
}

fn signed_out() -> String {
    "The sync server doesn't let this bridge in any more: it was signed out, or another was paired. To use it again, get a new code in PeetMail (Settings → Chat bridge).".into()
}

impl Bridge {
    #[allow(clippy::too_many_arguments)]
    fn new(disk: Disk, server: Arc<Server>, helpers: Helpers, r: Running, tell: mpsc::UnboundedSender<(u64, Said)>, report: mpsc::UnboundedSender<Report>, heard: mpsc::UnboundedReceiver<Heard>, began: i64) -> Result<Self, String> {
        let FromBridge::Hello(hello) = r.hello() else { unreachable!("that's what it is") };
        let mut accounts = vec![];
        for (row, kept) in disk.all::<Kept>(&r, "account:")? {
            let n = row["account:".len()..].parse().map_err(|_| format!("{row}?"))?;
            let told = disk.read::<Told>(&r, &format!("told:{n}"))?.unwrap_or_default();
            accounts.push(Account::new(n, kept, told));
        }
        let pictures: BTreeMap<u64, Job> = disk.all::<Job>(&r, "picture:")?.into_iter().filter_map(|(row, j)| Some((row["picture:".len()..].parse().ok()?, j))).collect();
        let next_picture = pictures.last_key_value().map_or(1, |(k, _)| k + 1);
        disk.tidy(&accounts.iter().filter_map(|a| a.kept.session.as_ref().map(|s| s.n)).collect::<Vec<_>>())?;
        Ok(Self { disk, server, helpers, r, hello, accounts, pictures, next_picture, linking: None, runs: 0, tell, report, fetching: false, fetch_after: Instant::now(), files: Arc::new(Semaphore::new(1)), heard, began, stuck: false, reconnected: false })
    }

    fn find(&self, n: u64) -> Option<usize> {
        self.accounts.iter().position(|a| a.n == n)
    }

    // ---------- the log ----------

    fn begin(k: &Kept) -> Vec<Event> {
        vec![Event::Begin { service: k.service.name().into(), account: k.account.clone(), after: k.after.clone() }, Event::Service(k.linked.clone())]
    }

    /// Adds events to an account's log, and returns once the server has them. `rows` are saved in
    /// the same go. `NotKept`: then it's as if nothing had happened.
    async fn write(&mut self, i: usize, events: Vec<Event>, rows: Vec<Row>) -> Done {
        self.catch_up(i).await?;
        let before = self.accounts[i].kept.clone();
        let done = match self.put(i, &events).await {
            Ok(()) => self.save(i, rows),
            e => e,
        };
        if done.is_err() {
            self.accounts[i].kept = before;
            return done;
        }
        self.send(i).await
    }

    /// Sends what's waiting, and returns once the server has it.
    async fn send(&mut self, i: usize) -> Done {
        let mut gap = false;
        loop {
            if let Some(head) = self.push(i, gap).await? {
                self.mend(i, head).await?;
                gap = true;
                continue;
            }
            if self.accounts[i].kept.again.is_empty() {
                return Ok(());
            }
            // What was waiting when the server turned out to have lost something: now it has what
            // goes before, and for one that's too big the log that its file belongs to.
            let before = self.accounts[i].kept.clone();
            let events = std::mem::take(&mut self.accounts[i].kept.again);
            let done = match self.put(i, &events).await {
                Ok(()) => self.save(i, vec![]),
                e => e,
            };
            if done.is_err() {
                self.accounts[i].kept = before;
                return done;
            }
            gap = false;
        }
    }

    fn save(&mut self, i: usize, mut rows: Vec<Row>) -> Done {
        let a = &self.accounts[i];
        rows.push(Row::put(&self.r, &a.row(), &a.kept));
        self.disk.write(rows).map_err(|e| Stop::NotKept(format!("the bridge can't save anything: {e}")))
    }

    /// Encrypts events into the log's tail. A log's first is always where it goes on from.
    async fn put(&mut self, i: usize, events: &[Event]) -> Done {
        let begin = if self.accounts[i].kept.tail.seq() == 0 { Self::begin(&self.accounts[i].kept) } else { vec![] };
        for event in begin.iter().chain(events) {
            let record = Record { at: now(), event: event.clone() };
            self.accounts[i].kept.waiting.push(event.clone());
            match self.r.write(&mut self.accounts[i].kept.tail, &record) {
                Ok(()) => {}
                Err(Error::TooBig) => {
                    let text = serde_json::to_vec(event).expect("our own types are JSON");
                    let file = StoredFile::new(text.len() as u64);
                    let log = self.accounts[i].kept.tail.log.clone();
                    self.server.put_file(&file, &text, Some(log.as_str())).await?;
                    self.r.write(&mut self.accounts[i].kept.tail, &Record { at: record.at, event: Event::Big(file) }).map_err(not_kept)?;
                }
                Err(e) => return Err(not_kept(e)),
            }
        }
        Ok(())
    }

    /// Sends what's waiting in the log's tail, however long that takes. Returns how far the server
    /// has the log when it's missing something from before that.
    async fn push(&mut self, i: usize, gap: bool) -> Result<Option<u64>, Stop> {
        let mut patience = Patience::new();
        let mut tries = 0;
        while !self.accounts[i].kept.tail.waiting().is_empty() {
            let t = &self.accounts[i].kept.tail;
            match self.server.append(t.log.as_str(), t.waiting(), &self.hello, gap).await {
                Ok(n) => {
                    let t = &mut self.accounts[i].kept.tail;
                    let last = t.waiting()[n - 1].seq;
                    t.stored(last);
                }
                Err(Trouble::Behind(head)) => return Ok(Some(head)),
                Err(Trouble::SignedOut) => return Err(Stop::SignedOut),
                Err(Trouble::Passing(why)) => {
                    log::say(format!("a record couldn't be stored: {why}"));
                    tries += 1;
                    self.meanwhile(&mut patience, tries).await?;
                }
                // It has other records under these numbers.
                Err(Trouble::Refused(why)) => {
                    log::say(format!("the server won't take a record: {why}. Was the bridge's volume put back from a backup?"));
                    self.accounts[i].stop(Stopped::OldCopy);
                    self.save(i, vec![])?;
                    self.status(None, None, self.now()).await?;
                    return Err(Stop::NotKept("the account was stopped".into()));
                }
            }
        }
        self.accounts[i].kept.waiting.clear();
        if std::mem::take(&mut self.stuck) {
            self.status(None, None, self.now()).await?;
        }
        // Not worth a write of its own: if this is lost, the server just gets them once more.
        Ok(None)
    }

    fn now(&self) -> i64 {
        clock::now() - self.began
    }

    /// Waits before trying again to store something. PCs that ask how it is still hear that, and
    /// that nothing can be done for them.
    async fn meanwhile(&mut self, patience: &mut Patience, tries: u32) -> Done {
        if tries == STUCK {
            self.stuck = true;
            self.status(None, None, self.now()).await?;
        }
        let wait = patience.wait();
        tokio::pin!(wait);
        loop {
            let word = tokio::select! {
                () = &mut wait => return Ok(()),
                word = self.heard.recv() => word,
            };
            let now = self.now();
            match word {
                Some(Heard::Ready) => self.reconnected = true,
                Some(Heard::Word { from, word: ToBridge::Ask(asked) }) => self.status(Some(from), Some(&asked), now).await?,
                Some(Heard::Word { from, word }) => {
                    if let Ok(c) = self.r.take(&word, now) {
                        self.answer(from, c.id, Err("server".into()), now).await?;
                    }
                }
                Some(Heard::SignedOut) | None => return Err(Stop::SignedOut),
            }
        }
    }

    /// The server was put back to an older copy, and has the log only up to `head`: says so in
    /// the log. What was waiting is written again after that (`send`): a PC that has read no further than
    /// the server can't read it where it was.
    async fn mend(&mut self, i: usize, head: u64) -> Done {
        let before = self.accounts[i].kept.clone();
        let k = &mut self.accounts[i].kept;
        let last = k.tail.seq();
        log::say(format!("the server has lost {} records", stored(&k.tail).saturating_sub(head)));
        k.tail.stored(last);
        let waiting = std::mem::take(&mut k.waiting);
        // The first two are how a PC knows whose log it is, and where the one before ended.
        let again = |e: &Event| !matches!(e, Event::Begin { .. } | Event::Missing { .. });
        let begin = if head < 2 { Self::begin(k) } else { vec![] };
        k.again.extend(waiting.into_iter().filter(again));
        let events = [Event::Missing { from: head + 1, to: last }].into_iter().chain(begin).collect::<Vec<_>>();
        // What people are called may be among it. signal-helper says that again when it starts.
        let rows = match self.accounts[i].kept.service {
            Service::Signal => {
                self.accounts[i].told = Told::default();
                self.accounts[i].over = Some(Instant::now() + NAMES_AGAIN);
                vec![Row::gone(&self.accounts[i].told_row())]
            }
            Service::WhatsApp => {
                let names = self.accounts[i].told.again().into_iter().map(Event::Service);
                self.accounts[i].kept.again.splice(0..0, names);
                vec![]
            }
        };
        let done = match self.put(i, &events).await {
            Ok(()) => self.save(i, rows),
            e => e,
        };
        if done.is_err() {
            self.accounts[i].kept = before;
        }
        done
    }

    /// Gets a log in order before something is added: what's left from before goes first, and
    /// with new keys it goes on in another.
    async fn catch_up(&mut self, i: usize) -> Done {
        for t in 0..self.accounts[i].kept.ended.len() {
            let mut patience = Patience::new();
            let mut tries = 0;
            while !self.accounts[i].kept.ended[t].waiting().is_empty() {
                let tail = &self.accounts[i].kept.ended[t];
                match self.server.append(tail.log.as_str(), tail.waiting(), &self.hello, false).await {
                    Ok(n) => {
                        let last = tail.waiting()[n - 1].seq;
                        self.accounts[i].kept.ended[t].stored(last);
                    }
                    Err(Trouble::SignedOut) => return Err(Stop::SignedOut),
                    Err(Trouble::Passing(_)) => {
                        tries += 1;
                        self.meanwhile(&mut patience, tries).await?;
                    }
                    // Nothing can be added to this one to explain it.
                    Err(e) => {
                        log::say(format!("the end of an old log is lost: {e}"));
                        self.accounts[i].kept.ended[t].stored(u64::MAX);
                    }
                }
            }
        }
        if self.r.goes_on(&self.accounts[i].kept.tail) {
            self.send(i).await?;
        }
        if !self.r.goes_on(&self.accounts[i].kept.tail) {
            let k = &mut self.accounts[i].kept;
            let old = std::mem::replace(&mut k.tail, self.r.log());
            (k.after, k.ended) = (Some(old.end()), [std::mem::take(&mut k.ended), vec![old]].concat());
            k.waiting.clear();
            self.put(i, &[]).await?;
            self.save(i, vec![])?;
            // The end of the one before first.
            Box::pin(self.catch_up(i)).await?;
        }
        Ok(())
    }

    // ---------- the server ----------

    /// The live stream is there (again). Whoever asked meanwhile wasn't heard.
    async fn connected(&mut self, now: i64) -> Done {
        let heads = match self.server.heads().await {
            Ok(heads) => heads,
            Err(Trouble::SignedOut) => return Err(Stop::SignedOut),
            // It comes again with the next connection.
            Err(e) => return Err(e.into()),
        };
        for i in 0..self.accounts.len() {
            if self.accounts[i].kept.stopped == Some(Stopped::OldCopy) {
                continue;
            }
            let t = &self.accounts[i].kept.tail;
            let head = heads.get(t.log.as_str()).copied().unwrap_or(0);
            if head > t.seq() {
                log::say("the server has more of a log than the bridge wrote. Was the bridge's volume put back from a backup?");
                self.accounts[i].stop(Stopped::OldCopy);
                self.save(i, vec![])?;
                continue;
            }
            if head < stored(t) && self.r.goes_on(t) {
                self.mend(i, head).await?;
                self.push(i, true).await?;
            }
            self.catch_up(i).await?;
        }
        self.status(None, None, now).await
    }

    /// Tells one PC, or all, how everything is.
    async fn status(&mut self, to: Option<i64>, asked: Option<&str>, now: i64) -> Done {
        let head = |a: &Account| Head { log: a.kept.tail.log.clone(), service: a.kept.service.name().into(), account: a.kept.account.clone(), seq: stored(&a.kept.tail), now: if self.stuck { vec![json!({ "type": "notStored" })] } else { a.now() } };
        let status = Status { protocol: PROTOCOL, version: env!("CARGO_PKG_VERSION").into(), unlocked_by: Some(self.r.unlocked_by().into()), logs: self.accounts.iter().map(head).collect() };
        // A PC that has never heard of this bridge learns its keys by it.
        let hello = self.r.hello();
        self.say(to, &hello).await?;
        let word = self.r.say(Word::Status(status), asked, now).map_err(not_kept)?;
        self.say(to, &word).await
    }

    /// Whoever doesn't hear it asks again. So this is only tried once.
    async fn say(&self, to: Option<i64>, word: &FromBridge) -> Done {
        match self.server.say(to, word).await {
            Err(Trouble::SignedOut) => Err(Stop::SignedOut),
            Err(e) => {
                log::say(e.to_string());
                Ok(())
            }
            Ok(()) => Ok(()),
        }
    }

    async fn answer(&mut self, to: i64, id: String, result: Result<Value, String>, now: i64) -> Done {
        let word = self.r.say(Word::Answer { to: id, result }, None, now).map_err(not_kept)?;
        self.say(Some(to), &word).await
    }

    async fn live(&mut self, event: Value, now: i64) -> Done {
        let Some(l) = &self.linking else { return Ok(()) };
        let (from, about) = (l.from, l.about.clone());
        let word = self.r.say(Word::Live { about, event }, None, now).map_err(not_kept)?;
        self.say(Some(from), &word).await
    }

    // ---------- what PCs want ----------

    async fn word(&mut self, kept: &mut disk::Kept, from: i64, word: ToBridge, now: i64) -> Done {
        match &word {
            ToBridge::Ask(asked) => self.status(Some(from), Some(asked), now).await,
            // Another PC was quicker.
            ToBridge::Unlock(_) => Ok(()),
            ToBridge::Command(_) => match self.r.take(&word, now) {
                Ok(c) => self.command(kept, from, c, now).await,
                Err(e) => {
                    log::say(format!("something a PC wanted wasn't done: {e}"));
                    Ok(())
                }
            },
        }
    }

    async fn command(&mut self, kept: &mut disk::Kept, from: i64, c: Command, now: i64) -> Done {
        match c.op.clone() {
            Op::Link { stop: true, .. } => {
                // The phone would keep listing a device that isn't there.
                if self.linking.as_ref().is_some_and(|l| !l.scanned) {
                    self.give_up();
                }
                self.answer(from, c.id, Ok(Value::Null), now).await
            }
            Op::Link { service, .. } => match Service::named(&service) {
                Some(service) => self.link(service, from, c.id, now).await,
                None => self.answer(from, c.id, Err("unknown".into()), now).await,
            },
            Op::Replace(new) => {
                let before = self.r.clone();
                self.r.renew(&new).map_err(not_kept)?;
                if let Err(e) = self.disk.save(kept, &self.r) {
                    self.r = before;
                    return Err(Stop::NotKept(e));
                }
                let FromBridge::Hello(hello) = self.r.hello() else { unreachable!("that's what it is") };
                self.hello = hello;
                self.status(None, None, now).await?;
                for i in 0..self.accounts.len() {
                    self.catch_up(i).await?;
                }
                self.disk.lock_again(&self.r).map_err(Stop::NotKept)?;
                self.r.forget_old_files();
                self.disk.save(kept, &self.r).map_err(Stop::NotKept)?;
                self.answer(from, c.id, Ok(Value::Null), now).await?;
                self.status(None, None, now).await
            }
            Op::Service { log, op, what } => self.service(from, &c, &log, op, what, now).await,
        }
    }

    async fn service(&mut self, from: i64, c: &Command, log: &LogId, op: String, what: Value, now: i64) -> Done {
        let Some(a) = self.accounts.iter_mut().find(|a| a.has(log)) else { return self.answer(from, c.id.clone(), Err("unlinked".into()), now).await };
        if op == "connect" {
            if a.kept.stopped == Some(Stopped::Refused) {
                a.resume();
                a.again = true;
                let i = self.accounts.iter().position(|a| a.has(log)).expect("it was there");
                self.save(i, vec![])?;
            }
            self.answer(from, c.id.clone(), Ok(Value::Null), now).await?;
            return self.status(None, None, now).await;
        }
        let Some(h) = a.helper.clone().filter(|_| a.up || op == "unlink") else {
            if op == "unlink" {
                let i = self.accounts.iter().position(|a| a.has(log)).expect("it was there");
                self.logged_out(i)?;
                self.answer(from, c.id.clone(), Err("offline".into()), now).await?;
                return self.status(None, None, now).await;
            }
            return self.answer(from, c.id.clone(), Err("offline".into()), now).await;
        };
        let (server, report, c, account, began, files) = (self.server.clone(), self.report.clone(), c.clone(), a.n, Instant::now(), self.files.clone());
        tokio::spawn(async move {
            let _turn = if op == "download" { files.acquire().await.ok() } else { None };
            let (got, what) = carry_out(&server, &h, &c, &op, what, now, began).await;
            let _ = report.send(Report::Command { from, id: c.id, account, op, what, got });
        });
        Ok(())
    }

    // ---------- linking ----------

    async fn link(&mut self, service: Service, from: i64, about: String, now: i64) -> Done {
        if self.linking.as_ref().is_some_and(|l| l.scanned) {
            return self.answer(from, about, Err("linking".into()), now).await;
        }
        // Another PC was at it: its code is of no use any more.
        self.live(json!({ "type": "failed", "why": "elsewhere" }), now).await?;
        self.give_up();
        let n = self.accounts.iter().filter_map(|a| Some(a.kept.session.as_ref()?.n)).max().unwrap_or(0).max(self.runs) + 1;
        let mut key = [0_u8; 32];
        getrandom::fill(&mut key).expect("the system has random numbers");
        let session = Session { n, key: key.iter().map(|b| format!("{b:02x}")).collect() };
        // One from an earlier try may still be closing.
        let keep: Vec<u64> = self.accounts.iter().filter_map(|a| Some(a.kept.session.as_ref()?.n)).collect();
        let _ = self.disk.tidy(&keep);
        let (run, helper) = self.start_helper(service, &session, Start::Link);
        self.linking = Some(Linking { service, run, helper, session, from, about: about.clone(), scanned: false });
        self.answer(from, about, Ok(Value::Null), now).await
    }

    fn start_helper(&mut self, service: Service, s: &Session, start: Start) -> (u64, Helper) {
        self.runs += 1;
        let session = helper::Session { service, path: self.disk.session(service, s.n).to_string_lossy().into_owned(), key: s.key.clone(), tmp: self.disk.tmp(self.runs) };
        (self.runs, helper::run(self.helpers.of(service), self.runs, session, start, self.tell.clone()))
    }

    fn give_up(&mut self) {
        self.linking = None;
    }

    /// The phone has said yes, and this is whose it is.
    async fn linked(&mut self, v: &Value, now: i64) -> Done {
        let Some(l) = self.linking.as_ref() else { return Ok(()) };
        let service = l.service;
        let Some((me, name)) = service.account(v) else { return Ok(()) };
        let mut linked = v.clone();
        if let Some(o) = linked.as_object_mut() {
            o.remove("tell");
        }
        let (run, h, session) = (l.run, l.helper.clone(), l.session.clone());
        let many = self.accounts.len();
        let i = match self.accounts.iter().position(|a| a.kept.account == name) {
            Some(i) => i,
            None => {
                let n = self.accounts.iter().map(|a| a.n).max().unwrap_or(0) + 1;
                let kept = Kept { service, account: name, me: me.clone(), linked: linked.clone(), tail: self.r.log(), waiting: vec![], again: vec![], after: None, ended: vec![], session: None, stopped: None, why: None };
                self.accounts.push(Account::new(n, kept, Told::default()));
                self.accounts.len() - 1
            }
        };
        let a = &mut self.accounts[i];
        let before = (a.kept.clone(), a.run, a.up, a.due);
        if a.kept.stopped == Some(Stopped::OldCopy) {
            // That log is spoilt. What's in it stays there to be read.
            (a.kept.tail, a.kept.after, a.kept.ended) = (self.r.log(), None, vec![]);
        }
        let old = a.helper.take();
        a.resume();
        (a.due, a.helper, a.run, a.up, a.began) = (None, Some(h), run, false, Instant::now());
        (a.kept.linked, a.kept.session, a.kept.me) = (linked.clone(), Some(session), me);
        // With a new log it's in there already.
        let events = if a.kept.tail.seq() == 0 { vec![] } else { vec![Event::Service(linked)] };
        if let Err(e) = self.write(i, events, vec![]).await {
            // It's told again. If nothing of it was written down, all is as it was until then. What was
            // has a number, and that's never used twice.
            if self.accounts[i].kept.tail.seq() == before.0.tail.seq() && self.accounts[i].kept.tail.log == before.0.tail.log {
                if self.accounts.len() > many {
                    self.accounts.pop();
                } else {
                    let a = &mut self.accounts[i];
                    ((a.kept, a.run, a.up, a.due), a.helper) = (before, old);
                }
            }
            return Err(e);
        }
        if let Some(old) = old {
            // The phone would go on listing both.
            tokio::spawn(async move { old.ask("unlink", json!({}), LEAVE).await });
        }
        let log = self.accounts[i].kept.tail.log.clone();
        self.live(json!({ "type": "linked", "log": log }), now).await?;
        self.linking = None;
        self.status(None, None, now).await
    }

    /// The phone let go of it: its file is of no use any more.
    fn logged_out(&mut self, i: usize) -> Done {
        let a = &mut self.accounts[i];
        a.stop(Stopped::LoggedOut);
        a.kept.session = None;
        let n = a.n;
        let gone: Vec<u64> = self.pictures.iter().filter(|(_, j)| j.account == n).map(|(k, _)| *k).collect();
        gone.iter().for_each(|k| drop(self.pictures.remove(k)));
        self.save(i, gone.iter().map(|k| Row::gone(&format!("picture:{k}"))).collect())
        // The file goes at the next start, or when a phone is linked: the program has it open.
    }

    // ---------- what the helper says ----------

    async fn helper_said(&mut self, run: u64, said: Said, now: i64) -> Done {
        if self.linking.as_ref().is_some_and(|l| l.run == run) {
            return self.linking_said(said, now).await;
        }
        let Some(i) = self.accounts.iter().position(|a| a.run == run && a.helper.is_some()) else { return Ok(()) };
        match said {
            Said::Gone => {
                self.accounts[i].gone();
                self.status(None, None, now).await
            }
            Said::Empty => {
                self.logged_out(i)?;
                self.status(None, None, now).await
            }
            Said::Event(v) => {
                if let Some(tell) = v["tell"].as_u64() {
                    let done = self.keep(i, v).await;
                    if let Some(h) = &self.accounts[i].helper {
                        h.settle(tell, done.is_ok());
                    }
                    return done;
                }
                self.changed(i, v, now).await
            }
        }
    }

    /// Something that isn't told again: how it's going, mostly.
    async fn changed(&mut self, i: usize, v: Value, now: i64) -> Done {
        let a = &mut self.accounts[i];
        match v["type"].as_str() {
            Some("connected") => (a.up, a.began) = (true, Instant::now()),
            Some("disconnected") => a.up = false,
            Some("loggedOut") => self.logged_out(i)?,
            Some("refused") => {
                a.stop(Stopped::Refused);
                a.kept.why = Some(v);
                self.save(i, vec![])?;
            }
            Some("history") => {
                let over = matches!(v["state"].as_str(), Some("done" | "none"));
                // The one for WhatsApp tries again by itself.
                a.over = (v["state"] == "failed" && a.kept.service == Service::Signal).then(|| Instant::now() + history_again());
                a.history = (!over).then_some(v);
            }
            Some("restricted") => a.besides = (!v["until"].is_null()).then_some(v),
            Some("newKeys") => return self.write(i, vec![Event::Service(v)], vec![]).await,
            _ => return Ok(()),
        }
        self.status(None, None, now).await
    }

    async fn linking_said(&mut self, said: Said, now: i64) -> Done {
        match said {
            Said::Event(v) => match v["type"].as_str() {
                Some("linked") => {
                    let h = self.linking.as_ref().map(|l| l.helper.clone());
                    let done = self.linked(&v, now).await;
                    if let (Some(h), Some(tell)) = (h, v["tell"].as_u64()) {
                        h.settle(tell, done.is_ok());
                    }
                    done
                }
                Some("code" | "scanned") => {
                    if let Some(l) = &mut self.linking {
                        l.scanned |= v["type"] == "scanned";
                    }
                    self.live(v, now).await
                }
                Some("failed") => {
                    self.live(v, now).await?;
                    self.give_up();
                    Ok(())
                }
                // It doesn't stop by itself after that.
                Some("refused" | "loggedOut") => {
                    self.live(json!({ "type": "failed", "why": v["why"].as_str().unwrap_or("other") }), now).await?;
                    self.give_up();
                    Ok(())
                }
                // Not before it's known whose it is: it's told again.
                _ => {
                    if let (Some(l), Some(tell)) = (&self.linking, v["tell"].as_u64()) {
                        l.helper.settle(tell, false);
                    }
                    Ok(())
                }
            },
            Said::Gone | Said::Empty => {
                self.live(json!({ "type": "failed", "why": "other" }), now).await?;
                self.give_up();
                Ok(())
            }
        }
    }

    /// Writes down what has to be kept.
    async fn keep(&mut self, i: usize, v: Value) -> Done {
        let about_people = matches!(v["type"].as_str(), Some("people" | "group" | "changed"));
        let a = &mut self.accounts[i];
        let (n, service) = (a.n, a.kept.service);
        let records = service::records(v, &mut a.told);
        if records.is_empty() {
            return Ok(());
        }
        let jobs: Vec<Job> = records.iter().flat_map(|r| service::pictures(service, n, r)).collect();
        let mut rows = vec![];
        if about_people {
            rows.push(Row::put(&self.r, &self.accounts[i].told_row(), &self.accounts[i].told));
        }
        let first = self.next_picture;
        self.next_picture += jobs.len() as u64;
        // In the order they came, also by name.
        let jobs: Vec<(u64, Job)> = (first..).zip(jobs).collect();
        rows.extend(jobs.iter().map(|(k, j)| Row::put(&self.r, &format!("picture:{k}"), j)));
        let events = records.into_iter().map(Event::Service).collect();
        let done = self.write(i, events, rows).await;
        if done.is_ok() {
            self.pictures.extend(jobs);
        } else if about_people {
            // It'll be told again.
            let row = self.accounts[i].told_row();
            self.accounts[i].told = self.disk.read(&self.r, &row).ok().flatten().unwrap_or_default();
        }
        done
    }

    // ---------- beside the rest ----------

    fn tick(&mut self) {
        for i in 0..self.accounts.len() {
            if self.accounts[i].over.is_some_and(|d| d <= Instant::now()) {
                // It ends when nobody has a line to it any more, and then it isn't this one's.
                let a = &mut self.accounts[i];
                (a.helper, a.up, a.over, a.history, a.due) = (None, false, None, None, Some(Instant::now() + Duration::from_secs(2)));
            }
            if self.accounts[i].due.is_some_and(|d| d <= Instant::now()) && let Some(s) = self.accounts[i].kept.session.clone() {
                let start = if std::mem::take(&mut self.accounts[i].again) { Start::Again } else { Start::Connect };
                let (run, h) = self.start_helper(self.accounts[i].kept.service, &s, start);
                let a = &mut self.accounts[i];
                (a.run, a.helper, a.due, a.began) = (run, Some(h), None, Instant::now());
            }
        }
        self.fetch();
    }

    /// Gets the next picture, if it's time: what's new first, and of the history the newest.
    fn fetch(&mut self) {
        if self.fetching || self.fetch_after > Instant::now() {
            return;
        }
        let now = now();
        let helper = |j: &Job| self.accounts.iter().find(|a| a.n == j.account && a.up).and_then(|a| a.helper.clone());
        let next = self.pictures.iter().filter(|(_, j)| j.due <= now).filter_map(|(k, j)| Some((j.past, *k, j, helper(j)?))).min_by_key(|(past, k, ..)| (*past, *k));
        let Some((_, n, job, h)) = next else { return };
        let (file, report, files) = (job.file.clone(), self.report.clone(), self.files.clone());
        self.fetching = true;
        tokio::spawn(async move {
            let _turn = files.acquire().await.ok();
            let got = h.ask("download", json!({ "file": file }), FETCH).await.and_then(|got| STANDARD.decode(got["data"].as_str().unwrap_or_default()).map_err(|_| "other".into()));
            let _ = report.send(Report::Fetched { n, got });
        });
    }

    async fn finished(&mut self, res: Report, now: i64) -> Done {
        match res {
            Report::Command { from, id, account, op, what, mut got } => {
                let Some(i) = self.find(account) else { return Ok(()) };
                if op == "unlink" {
                    self.logged_out(i)?;
                    self.answer(from, id, got, now).await?;
                    return self.status(None, None, now).await;
                }
                // A chat is read, also when whoever wrote there can't be told.
                let k = &self.accounts[i].kept;
                let record = match (&mut got, op.as_str()) {
                    (Ok(v), _) => service::done(k.service, &op, &k.me, &what, v, self::now()),
                    (Err(_), "read") => service::done(k.service, &op, &k.me, &what, &mut Value::Null, self::now()),
                    _ => None,
                };
                if let Some(v) = record && let Err(e) = self.keep(i, v).await {
                    // It was done. Trying again does it under the same name, and then it's here too.
                    return if let Stop::NotKept(_) = e { self.answer(from, id, Err("unkept".into()), now).await.and(Err(e)) } else { Err(e) };
                }
                self.answer(from, id, got, now).await
            }
            Report::Fetched { n, got } => self.fetched(n, got),
            Report::Stored { n, log, got } => {
                self.fetching = false;
                let Some(job) = self.pictures.get(&n).cloned() else { return Ok(()) };
                let (Some(i), Some(file)) = (self.find(job.account), job.stored.clone()) else { return Ok(()) };
                // The keys were replaced meanwhile. A file goes with the log it's in, or it couldn't be
                // removed with its message.
                let moved = self.accounts[i].kept.tail.log != log;
                if (moved || matches!(got, Err(Trouble::Refused(_)))) && let Some(job) = self.pictures.get_mut(&n) {
                    job.stored = None;
                }
                if moved {
                    return Ok(());
                }
                match got {
                    Ok(()) => {
                        let kind = job.file["type"].as_str().unwrap_or_default().to_string();
                        let picture = Event::Picture(Picture { chat: job.chat, message: job.message, n: job.n, kind, file });
                        self.write(i, vec![picture], vec![Row::gone(&format!("picture:{n}"))]).await?;
                        self.pictures.remove(&n);
                        Ok(())
                    }
                    Err(Trouble::SignedOut) => Err(Stop::SignedOut),
                    Err(e) => {
                        log::say(format!("a picture couldn't be stored: {e}"));
                        self.later(n)
                    }
                }
            }
        }
    }

    /// A picture is here: where it goes is saved before it's sent, so it only ever goes there.
    fn fetched(&mut self, n: u64, got: Result<Vec<u8>, String>) -> Done {
        self.fetching = false;
        let Some(job) = self.pictures.get_mut(&n) else { return Ok(()) };
        if job.past && let Some(a) = self.accounts.iter().find(|a| a.n == job.account) {
            self.fetch_after = Instant::now() + pause(a.kept.service);
        }
        let data = match got {
            Ok(data) if !data.is_empty() && data.len() as u64 <= MAX_PICTURE => data,
            // Nobody has it any more, or it isn't what it said.
            Ok(_) => return self.drop_picture(n),
            Err(code) if code == "gone" => return self.drop_picture(n),
            // That's no fault of the picture's.
            Err(code) if code == "offline" => return Ok(()),
            Err(_) => return self.later(n),
        };
        let file = job.stored.clone().filter(|f| f.size == data.len() as u64).unwrap_or_else(|| StoredFile::new(data.len() as u64));
        job.stored = Some(file.clone());
        let row = Row::put(&self.r, &format!("picture:{n}"), job);
        let account = job.account;
        self.disk.write(vec![row]).map_err(Stop::NotKept)?;
        let Some(i) = self.find(account) else { return Ok(()) };
        let (server, report, log) = (self.server.clone(), self.report.clone(), self.accounts[i].kept.tail.log.clone());
        self.fetching = true;
        tokio::spawn(async move {
            let got = server.put_file(&file, &data, Some(log.as_str())).await;
            let _ = report.send(Report::Stored { n, log, got });
        });
        Ok(())
    }

    fn later(&mut self, n: u64) -> Done {
        let Some(job) = self.pictures.get_mut(&n) else { return Ok(()) };
        if !job.again(now()) {
            return self.drop_picture(n);
        }
        let row = Row::put(&self.r, &format!("picture:{n}"), job);
        self.disk.write(vec![row]).map_err(Stop::NotKept)
    }

    fn drop_picture(&mut self, n: u64) -> Done {
        self.pictures.remove(&n);
        self.disk.write(vec![Row::gone(&format!("picture:{n}"))]).map_err(Stop::NotKept)
    }
}

/// Does what a PC wants, and returns what came of it. `began` was when it was `now` by the
/// bridge's clock.
async fn carry_out(server: &Server, h: &Helper, c: &Command, op: &str, mut what: Value, now: i64, began: Instant) -> (Result<Value, String>, Value) {
    let failed = |e: Trouble| {
        log::say(format!("{op}: {e}"));
        "files".to_string()
    };
    // Pictures come by way of the server: they don't fit in a command.
    let mut whole = what.clone();
    if let Some(images) = whole["images"].as_array_mut() {
        for image in images {
            let Ok(file) = serde_json::from_value::<StoredFile>(image["file"].take()) else { return (Err("other".into()), what) };
            match server.take_file(&file, MAX_PICTURE).await {
                Ok(data) => image["data"] = STANDARD.encode(data).into(),
                Err(e) => return (Err(failed(e)), what),
            }
        }
    }
    // They can have taken a while.
    let then = now + i64::try_from(began.elapsed().as_millis()).unwrap_or(i64::MAX);
    let Some(left) = c.left(then) else { return (Err("slow".into()), what) };
    let got = h.ask(op, whole, left).await;
    if let Some(o) = what.as_object_mut() {
        o.remove("images");
    }
    match (op, got) {
        ("download", Ok(mut got)) => {
            let Value::String(data) = got["data"].take() else { return (Err("other".into()), what) };
            let Ok(data) = STANDARD.decode(data) else { return (Err("other".into()), what) };
            if data.len() as u64 > MAX_FILE {
                return (Err("other".into()), what);
            }
            let file = StoredFile::new(data.len() as u64);
            match server.put_file(&file, &data, None).await {
                Ok(()) => (Ok(json!({ "file": file })), what),
                Err(e) => (Err(failed(e)), what),
            }
        }
        (_, got) => (got, what),
    }
}
