//! WhatsApp for the chat bridge (docs/CHAT-BRIDGE.md), in a program of its own: whatever goes
//! wrong with the library doesn't take the bridge down.
//!
//! It's spoken to like signal-helper, in a JSON object per line over stdin and stdout, and ends
//! when that does. `{"tell": n, …}` is something that has to be kept: WhatsApp only hears that it
//! arrived after `{"ack": n}`. What's said is in say.rs.
//!
//! All it keeps is in one file, encrypted as a whole (SQLCipher) with a key the bridge gives it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use peetmail_whatsapp::device::{Device, Groups, Host, PartKey};
use peetmail_whatsapp::ids::{now, without_numbers};
use peetmail_whatsapp::line::{Line, code};
use peetmail_whatsapp::say::{Event, Got, Incoming, Op, Span, changed, reacted, sent};
use peetmail_whatsapp::whatsapp_rust::async_trait;
use peetmail_whatsapp::Fault;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use rusqlite::OptionalExtension;
use tokio::sync::{Notify, mpsc, oneshot};

const PROTOCOL: u32 = 1;
/// Bigger files don't go through the chat bridge.
const MAX_FILE: u64 = 105 * 1024 * 1024;
/// Between telling the bridge something and telling it again, if it couldn't keep it.
const AGAIN: Duration = Duration::from_secs(3);
/// A phone names every contact by itself. They go on together.
const TOGETHER: Duration = Duration::from_millis(300);
const PEOPLE: usize = 200;
/// For saying goodbye to WhatsApp.
const GOODBYE: Duration = Duration::from_secs(4);

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// To stderr, which goes into the bridge's log: nobody's number, and nothing of the library's
/// that isn't an error.
struct Log;

impl log::Log for Log {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= if m.target().starts_with("peetmail_whatsapp") { log::Level::Warn } else { log::Level::Error }
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            eprintln!("{}", without_numbers(&r.args().to_string().replace('\n', " ")));
        }
    }
    fn flush(&self) {}
}

/// What came before this is asked for with every request.
#[derive(Deserialize)]
struct Asked {
    id: u64,
    op: String,
    /// How long there is, in milliseconds.
    within: Option<u64>,
}

#[derive(Deserialize)]
struct Open {
    path: PathBuf,
    key: String,
    name: String,
}

struct Program {
    out: mpsc::UnboundedSender<String>,
    waiting: Mutex<HashMap<u64, oneshot::Sender<bool>>>,
    last: AtomicU64,
    opened: OnceLock<Opened>,
    device: OnceLock<Arc<Device>>,
    groups: Groups,
    /// There's something for the bridge that WhatsApp doesn't wait for (`pass_on`).
    later: Notify,
    /// The bridge has whose phone it is.
    known: AtomicBool,
    /// WhatsApp is being asked to let go of this device.
    leaving: AtomicBool,
}

/// The program's file.
struct Opened {
    with: Open,
    linked: bool,
    /// Tables of ours beside the library's: parts of the history that were announced, what the bridge
    /// hasn't heard yet, and why this has to stay away.
    db: Mutex<rusqlite::Connection>,
}

const TABLES: &str = "
    CREATE TABLE IF NOT EXISTS peetmail_parts (
      chat TEXT NOT NULL, sender TEXT NOT NULL, id TEXT NOT NULL, data BLOB NOT NULL,
      tries INTEGER NOT NULL DEFAULT 0, UNIQUE (chat, sender, id));
    CREATE TABLE IF NOT EXISTS peetmail_later (n INTEGER PRIMARY KEY AUTOINCREMENT, event TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS peetmail_refused (event TEXT NOT NULL);";

async fn kept(answer: oneshot::Receiver<bool>) -> Result<(), Fault> {
    if answer.await.unwrap_or(false) { Ok(()) } else { Err("it couldn't be kept".into()) }
}

fn fault(e: impl std::fmt::Display) -> Fault {
    e.to_string().into()
}

impl Program {
    fn say(&self, v: &Value) {
        let _ = self.out.send(format!("{v}\n"));
    }

    /// Says something that has to be kept. The answer comes when it is, or couldn't be.
    fn telling(&self, event: &Event) -> Result<oneshot::Receiver<bool>, Fault> {
        let n = self.last.fetch_add(1, Ordering::Relaxed) + 1;
        let (kept, answer) = oneshot::channel();
        locked(&self.waiting).insert(n, kept);
        let mut v = serde_json::to_value(event)?;
        v["tell"] = n.into();
        self.say(&v);
        Ok(answer)
    }

    async fn tell(&self, event: &Event) -> Result<(), Fault> {
        kept(self.telling(event)?).await
    }

    /// Tells the bridge what was done on the phone, one thing after another, until it has each. It
    /// may not be able to store anything for hours, and what WhatsApp says meanwhile of how it's
    /// going mustn't wait for that. WhatsApp won't say any of it again, so until then it's kept here.
    async fn pass_on(&self) {
        loop {
            let waiting = self.waiting_for_bridge().unwrap_or_else(|e| {
                log::error!("what's waiting for the bridge can't be read: {e}");
                None
            });
            let Some((last, event)) = waiting else {
                // Whatever comes right after it goes along.
                self.later.notified().await;
                tokio::time::sleep(TOGETHER).await;
                continue;
            };
            if self.tell(&event).await.is_err() {
                tokio::time::sleep(AGAIN).await;
                continue;
            }
            if let Err(e) = self.db().and_then(|c| Ok(c.execute("DELETE FROM peetmail_later WHERE n <= ?1", [last])?)) {
                log::error!("what the bridge has heard can't be let go of: {e}");
                tokio::time::sleep(AGAIN).await;
            }
        }
    }

    /// The next thing the bridge hasn't heard, and how far that goes: names are put together.
    fn waiting_for_bridge(&self) -> Result<Option<(i64, Event)>, Fault> {
        let c = self.db()?;
        let mut q = c.prepare_cached("SELECT n, event FROM peetmail_later ORDER BY n LIMIT ?1")?;
        let rows = q.query_map([PEOPLE as i64], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        let mut all = None;
        for row in rows {
            let (n, text) = row?;
            let event: Event = serde_json::from_str(&text)?;
            all = match (all, event) {
                (None, event) => Some((n, event)),
                (Some((_, Event::People { people: mut so_far })), Event::People { people }) => {
                    so_far.extend(people);
                    Some((n, Event::People { people: so_far }))
                }
                (so_far, _) => return Ok(so_far),
            };
        }
        Ok(all)
    }

    fn db(&self) -> Result<MutexGuard<'_, rusqlite::Connection>, Fault> {
        Ok(locked(&self.opened.get().ok_or("nothing is open")?.db))
    }

    fn line(&self) -> Result<&Line, String> {
        self.device.get().and_then(|d| d.line()).ok_or_else(|| code::OFFLINE.into())
    }

    // ---------- what the bridge wants ----------

    async fn answer(self: &Arc<Self>, text: &str) -> Result<(), Fault> {
        let v: Value = serde_json::from_str(text)?;
        if let Some(n) = v["ack"].as_u64().or(v["nack"].as_u64()) {
            if let Some(who) = locked(&self.waiting).remove(&n) {
                let _ = who.send(v["ack"].is_u64());
            }
            return Ok(());
        }
        let Asked { id, op, within } = serde_json::from_value(v.clone())?;
        let p = self.clone();
        tokio::spawn(async move {
            let most = Duration::from_millis(within.unwrap_or(120_000));
            // Given up in time: nothing may go out that somebody was told has failed.
            let got = tokio::time::timeout(most, p.clone().carry_out(&op, v)).await.unwrap_or_else(|_| Err("slow".into()));
            p.say(&match got {
                Ok(ok) => json!({ "re": id, "ok": ok }),
                Err(code) => json!({ "re": id, "error": code }),
            });
        });
        Ok(())
    }

    async fn carry_out(self: Arc<Self>, op: &str, v: Value) -> Result<Value, String> {
        let other = |what: &str, e: Fault| {
            log::error!("{what}: {e}");
            "other".to_string()
        };
        match op {
            "open" => {
                let linked = self.open(v).await.map_err(|e| other("opening the session", e))?;
                return Ok(json!({ "linked": linked }));
            }
            "link" | "connect" => {
                self.start(op == "connect", v["again"] == true).await.map_err(|e| other("starting", e))?;
                return Ok(Value::Null);
            }
            _ => {}
        }
        let what: Op = serde_json::from_value(v).map_err(|e| other("something wasn't understood", fault(e)))?;
        let line = self.line()?;
        if let Op::Download { file } = &what {
            let data = line.download(&file.message().ok_or("other")?, &file.id, MAX_FILE).await?.ok_or(code::GONE)?;
            return Ok(json!({ "data": STANDARD.encode(data) }));
        }
        let got = self.did(line, what).await?;
        serde_json::to_value(got).map_err(|e| other("an answer", fault(e)))
    }

    /// Does what the user did somewhere, and says how their other devices would have heard of it.
    async fn did(&self, line: &Line, what: Op) -> Result<Got, String> {
        let me = || line.me().ok_or_else(|| code::OFFLINE.to_string());
        let message = |m: Incoming| Some(Event::message(m));
        Ok(match what {
            Op::Send { chat, message_id, message: m, vanish } => {
                let me = me()?;
                // By WhatsApp's clock, as the answers to it are.
                let at = line.send(&chat, &message_id, m.clone(), vanish).await?.unwrap_or(now() / 1000);
                Got { at: Some(at), event: message(sent(&me, &chat, &message_id, at, m, Some(vanish))), ..Got::default() }
            }
            Op::Edit { target, message: m } => {
                line.edit(&target, m.clone()).await?;
                Got { event: message(changed(&me()?, &target, Some(m), now() / 1000)), ..Got::default() }
            }
            Op::Delete { target } => {
                line.revoke(&target).await?;
                Got { event: message(changed(&me()?, &target, None, now() / 1000)), ..Got::default() }
            }
            Op::React { target, emoji } => {
                let at = line.react(&target, &emoji).await?;
                let when = at.map_or_else(now, |s| s * 1000);
                Got { at: Some(when / 1000), event: message(reacted(&me()?, &target, &emoji, when)), ..Got::default() }
            }
            Op::Read { chat, author, messages } => {
                line.read(&chat, &author, &messages).await?;
                Got { event: Some(Event::Read { chat, messages, until: None }), ..Got::default() }
            }
            Op::Flag { chat, unread } => {
                line.flag(&chat, unread).await?;
                let event = if unread { Event::Unread { chat } } else { Event::Read { chat, messages: vec![], until: Some(Span { through: now(), with: vec![] }) } };
                Got { event: Some(event), ..Got::default() }
            }
            Op::Hides { chat } => Got { hides: line.hides(&chat).await?, ..Got::default() },
            Op::Group { chat } => {
                let group = self.groups.get(line, &chat).await?;
                Got { group: Some(group.clone()), event: Some(Event::Group { group }), ..Got::default() }
            }
            Op::LookUp { number } => Got { id: line.look_up(&number).await?, ..Got::default() },
            Op::Upload { images } => {
                let [image] = <[_; 1]>::try_from(images).map_err(|_| "other")?;
                Got { uploaded: Some(line.upload(image.data).await?), ..Got::default() }
            }
            Op::Unlink => {
                self.leaving.store(true, Ordering::SeqCst);
                if !line.unlink().await {
                    return Err(code::UNCONFIRMED.into());
                }
                Got::default()
            }
            // Not with the others: its answer is the file.
            Op::Download { .. } => return Err("other".into()),
        })
    }

    // ---------- the session ----------

    /// Opens the program's file. Whether a phone is linked to it.
    async fn open(&self, v: Value) -> Result<bool, Fault> {
        let with: Open = serde_json::from_value(v)?;
        if with.key.len() != 64 || !with.key.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err("that's no key".into());
        }
        let linked = file::linked(&with.path, &with.key).await?;
        let db = file::connect(&with.path, &with.key)?;
        db.execute_batch(TABLES)?;
        self.opened.set(Opened { with, linked, db: Mutex::new(db) }).map_err(|_| "it's open already")?;
        Ok(linked)
    }

    /// `again`: the user wants it to, whatever WhatsApp said last.
    async fn start(self: &Arc<Self>, connect: bool, again: bool) -> Result<(), Fault> {
        let o = self.opened.get().ok_or("nothing is open")?;
        if connect != o.linked {
            return Err(if connect { "no phone is linked" } else { "a phone is linked already" }.into());
        }
        if again {
            self.db()?.execute("DELETE FROM peetmail_refused", [])?;
        }
        // The bridge may have been stopped before it got to hear this.
        let refused: Option<String> = self.db()?.query_row("SELECT event FROM peetmail_refused LIMIT 1", [], |r| r.get(0)).optional()?;
        if let Some(event) = refused {
            self.say(&serde_json::from_str(&event)?);
            return Ok(());
        }
        let passing = self.clone();
        tokio::spawn(async move { passing.pass_on().await });
        let me: Arc<dyn Host> = self.clone();
        let device = file::device(o, Arc::downgrade(&me)).await?;
        self.known.store(o.linked, Ordering::SeqCst);
        self.device.set(device.clone()).map_err(|_| "it has been started already")?;
        device.start();
        Ok(())
    }
}

#[async_trait]
impl Host for Program {
    async fn hear(&self, event: Event) -> Result<(), Fault> {
        if event.lasts() {
            self.db()?.execute("INSERT INTO peetmail_later (event) VALUES (?1)", [serde_json::to_string(&event)?])?;
            self.later.notify_one();
            return Ok(());
        }
        if event == Event::LoggedOut && self.leaving.load(Ordering::SeqCst) {
            // The library says so whatever WhatsApp answered. What came of it is in the answer.
            return Ok(());
        }
        let said = serde_json::to_value(&event)?;
        if matches!(event, Event::Refused { .. }) {
            // The bridge ends this when it gets to it, which may take until the sync server is back.
            // Until then nothing may connect again, and not after a restart either.
            if let Err(e) = self.db().and_then(|c| Ok(c.execute("INSERT INTO peetmail_refused (event) VALUES (?1)", [said.to_string()])?)) {
                log::error!("that it has to stay away couldn't be written down: {e}");
            }
            if let Some(d) = self.device.get().cloned() {
                d.end();
                tokio::spawn(async move { d.close().await });
            }
        }
        self.say(&said);
        Ok(())
    }

    async fn keep(&self, event: Event) -> Result<(), Fault> {
        self.tell(&event).await?;
        if matches!(event, Event::Linked { .. }) {
            self.known.store(true, Ordering::SeqCst);
            #[cfg(debug_assertions)]
            self.db()?.execute_batch("CREATE TABLE IF NOT EXISTS peetmail_linked (yes)")?;
        }
        Ok(())
    }

    async fn arrived(&self, messages: Vec<Incoming>) -> Result<(), Fault> {
        // All at once, and then the answers: after a night there are many.
        let all = messages.into_iter().map(|m| self.telling(&Event::message(m))).collect::<Result<Vec<_>, _>>()?;
        let mut done = Ok(());
        for answer in all {
            done = done.and(kept(answer).await);
        }
        done
    }

    async fn part(&self, k: PartKey, data: Vec<u8>) -> Result<(), Fault> {
        self.db()?.execute("INSERT OR REPLACE INTO peetmail_parts (chat, sender, id, data) VALUES (?1, ?2, ?3, ?4)", rusqlite::params![k.0, k.1, k.2, data])?;
        Ok(())
    }

    async fn part_done(&self, k: PartKey) -> Result<(), Fault> {
        self.db()?.execute("DELETE FROM peetmail_parts WHERE chat = ?1 AND sender = ?2 AND id = ?3", [k.0, k.1, k.2])?;
        Ok(())
    }

    async fn unfinished(&self) -> Result<Vec<(PartKey, Vec<u8>)>, Fault> {
        let c = self.db()?;
        let mut q = c.prepare("SELECT chat, sender, id, data FROM peetmail_parts ORDER BY rowid")?;
        let rows = q.query_map([], |r| Ok(((r.get(0)?, r.get(1)?, r.get(2)?), r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    async fn part_tried(&self, k: PartKey) -> Result<bool, Fault> {
        // The bridge runs for weeks, and its server may be out of room for days.
        const MOST: u32 = 100;
        let c = self.db()?;
        // Counted first, in case it's what brings this down.
        c.execute("UPDATE peetmail_parts SET tries = tries + 1 WHERE chat = ?1 AND sender = ?2 AND id = ?3", [&k.0, &k.1, &k.2])?;
        Ok(c.execute("DELETE FROM peetmail_parts WHERE chat = ?1 AND sender = ?2 AND id = ?3 AND tries > ?4", rusqlite::params![k.0, k.1, k.2, MOST])? == 0)
    }
}

/// The program's file. It holds messages that are on their way and everybody's keys and numbers, so
/// it's all encrypted: without SQLCipher in it, this only works with the tests' stand-in.
mod file {
    use super::*;
    use std::sync::Weak;
    use peetmail_whatsapp::whatsapp_rust::store::SqliteStore;

    /// Where the tests' stand-in is, if that's what this is to talk to.
    fn stand_in() -> Option<String> {
        std::env::var("PEETMAIL_WHATSAPP_URL").ok().filter(|_| cfg!(debug_assertions))
    }

    fn keyed(key: &str) -> String {
        format!("PRAGMA key = \"x'{key}'\";")
    }

    pub fn connect(path: &std::path::Path, key: &str) -> Result<rusqlite::Connection, Fault> {
        let c = rusqlite::Connection::open(path)?;
        c.busy_timeout(Duration::from_secs(15))?;
        if stand_in().is_some() {
            return Ok(c);
        }
        // Plain SQLite takes the key without a word, and doesn't encrypt.
        let cipher: Option<String> = c.query_row("PRAGMA cipher_version", [], |r| r.get(0)).ok();
        if cipher.is_none_or(|v| v.is_empty()) {
            return Err("this program was built without encryption".into());
        }
        c.execute_batch(&keyed(key))?;
        c.execute_batch("SELECT count(*) FROM sqlite_master; PRAGMA synchronous = FULL; PRAGMA temp_store = MEMORY; PRAGMA secure_delete = ON;")?;
        Ok(c)
    }

    async fn store(path: &std::path::Path, key: &str) -> Result<SqliteStore, Fault> {
        use diesel::connection::SimpleConnection;
        use whatsapp_rust_sqlite_storage::{SqliteDatabase, SqliteDatabaseConfig, Synchronous};
        // That it's encrypted.
        drop(connect(path, key)?);
        let key = keyed(key);
        let mut config = SqliteDatabaseConfig::default().with_connection_init(move |c| {
            c.batch_execute(&key)?;
            // Fails if it's another key.
            c.batch_execute("SELECT count(*) FROM sqlite_master;")?;
            Ok(())
        });
        // The chat bridge tells WhatsApp that a message arrived: what it took to read it must be as
        // safe by then as the message.
        config.synchronous = Synchronous::Full;
        Ok(SqliteDatabase::open(&path.to_string_lossy(), config).await?.store(1))
    }

    pub async fn linked(path: &std::path::Path, key: &str) -> Result<bool, Fault> {
        use peetmail_whatsapp::whatsapp_rust::wacore::store::traits::DeviceStore;
        if stand_in().is_some() {
            return Ok(connect(path, key)?.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'peetmail_linked')", [], |r| r.get(0))?);
        }
        let store = store(path, key).await?;
        Ok(store.exists().await? && store.load().await?.is_some_and(|d| d.pn.is_some()))
    }

    pub async fn device(o: &Opened, host: Weak<dyn Host>) -> Result<Arc<Device>, Fault> {
        #[cfg(debug_assertions)]
        if let Some(url) = stand_in() {
            let n = o.with.path.file_stem().and_then(|f| f.to_str()?.rsplit('-').next()?.parse().ok()).unwrap_or(1);
            return Ok(Device::fake(peetmail_whatsapp::fake::Phone::new(url, n), o.linked, host));
        }
        Device::open(store(&o.with.path, &o.with.key).await?, &o.with.name, o.linked, host).await
    }

    #[cfg(all(test, feature = "cipher"))]
    mod tests {
        use super::*;
        use peetmail_whatsapp::whatsapp_rust::wacore::store::traits::{DeviceStore, ProtocolStore};

        const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

        #[tokio::test(flavor = "multi_thread")]
        async fn nothing_in_the_programs_file_can_be_read_without_the_key() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("whatsapp-1.db");
            let s = store(&path, KEY).await.unwrap();
            assert!(!linked(&path, KEY).await.unwrap());
            s.create().await.unwrap();
            let mut d = s.load().await.unwrap().unwrap();
            d.push_name = "Marigold".into();
            d.pn = Some("61400000001@s.whatsapp.net".parse().unwrap());
            s.save(&d).await.unwrap();
            s.store_sent_message("61400000002@s.whatsapp.net", "A", b"meet at the old mill").await.unwrap();
            let ours = connect(&path, KEY).unwrap();
            ours.execute_batch("CREATE TABLE x (y); INSERT INTO x VALUES ('crocodile')").unwrap();
            assert!(linked(&path, KEY).await.unwrap());

            let files: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|f| f.unwrap().path()).collect();
            assert!(files.iter().any(|f| f.to_string_lossy().ends_with("-wal")), "{files:?}");
            let secrets = [b"Marigold".as_slice(), b"61400000001", b"61400000002", b"old mill", b"crocodile", b"SQLite format 3", d.noise_key.private_key.serialize().as_ref()].map(<[u8]>::to_vec);
            for f in files {
                let raw = std::fs::read(&f).unwrap();
                for s in &secrets {
                    assert!(!raw.windows(s.len()).any(|w| w == s), "{f:?} has {:?}", String::from_utf8_lossy(s));
                }
            }
            drop((s, ours));
            let other = KEY.replace('0', "1");
            assert!(connect(&path, &other).is_err() && linked(&path, &other).await.is_err());
        }
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> ExitCode {
    // For the image's build: it starts here, and it encrypts.
    if std::env::args().nth(1).as_deref() == Some("--check") {
        let dir = std::env::temp_dir().join(format!("peetmail-whatsapp-check-{}", std::process::id()));
        let works = std::fs::create_dir_all(&dir).is_ok() && file::connect(&dir.join("check.db"), &"0".repeat(64)).inspect_err(|e| eprintln!("{e}")).is_ok();
        let _ = std::fs::remove_dir_all(dir);
        return if works { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    // What it says can have anything in it.
    std::panic::set_hook(Box::new(|p| eprintln!("the program broke{}", p.location().map(|l| format!(" at {}:{}", l.file(), l.line())).unwrap_or_default())));
    let _ = log::set_logger(&Log);
    log::set_max_level(log::LevelFilter::Warn);

    let (out, mut lines) = mpsc::unbounded_channel::<String>();
    let p = Arc::new(Program { out, waiting: Mutex::default(), last: AtomicU64::new(0), opened: OnceLock::new(), device: OnceLock::new(), groups: Groups::default(), later: Notify::new(), known: AtomicBool::new(false), leaving: AtomicBool::new(false) });
    let writing = tokio::spawn(async move {
        let mut out = tokio::io::stdout();
        while let Some(line) = lines.recv().await {
            if out.write_all(line.as_bytes()).await.is_err() || out.flush().await.is_err() {
                return;
            }
        }
    });
    p.say(&json!({ "type": "hello", "protocol": PROTOCOL }));
    let mut asked = BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = asked.next_line().await {
        if writing.is_finished() {
            break;
        }
        if let Err(e) = p.answer(&line).await {
            log::error!("the bridge said something odd: {e}");
        }
    }
    // Nobody listens any more, so nothing else may count as having arrived.
    if let Some(d) = p.device.get() {
        d.end();
        locked(&p.waiting).clear();
        let goodbye = async {
            // The phone said yes just as linking was given up: off its list again.
            if let Some(line) = d.line().filter(|l| l.paired() && !p.known.load(Ordering::SeqCst)) {
                line.unlink().await;
            }
            d.close().await;
        };
        let _ = tokio::time::timeout(GOODBYE, goodbye).await;
    }
    // Something may still hold on to stdin's thread.
    std::process::exit(0);
}
