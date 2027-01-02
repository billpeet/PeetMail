//! The real bridge and the real sync server (server/, built), with a stand-in for the program
//! that talks to Signal and PCs that do what the app does, as far as the bridge can tell.
// Each of the files with tests has a use for some of it.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashSet};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use peetmail_bridge_protocol::chat_keys::ChatKeys;
use peetmail_bridge_protocol::clock;
use peetmail_bridge_protocol::file::StoredFile;
use peetmail_bridge_protocol::keys::Token;
use peetmail_bridge_protocol::line::{Heard, Line};
use peetmail_bridge_protocol::log::{Entry, Event, LogId, Mark, Read};
use peetmail_bridge_protocol::say::{Code, FromBridge, Hello, Op, Said, Status, ToBridge};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

pub const ME: &str = "00000000-0000-4000-8000-000000000001@signal";
pub const SAM: &str = "00000000-0000-4000-8000-000000000002@signal";
pub const NUMBER: &str = "+61400000001";
const PATIENCE: Duration = Duration::from_secs(20);

pub async fn until<T>(what: &str, mut ok: impl AsyncFnMut() -> Option<T>) -> T {
    let end = Instant::now() + PATIENCE;
    loop {
        if let Some(got) = ok().await {
            return got;
        }
        assert!(Instant::now() < end, "never: {what}");
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

/// One nobody else gets: not another of these tests, and not the system for an outgoing
/// connection, which takes them from above 32767.
fn free_port() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    loop {
        let port = 20_000 + (std::process::id() as u16).wrapping_mul(31).wrapping_add(NEXT.fetch_add(1, Ordering::Relaxed)) % 12_000;
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

/// Builds the sync server, once per run.
fn server_build() -> PathBuf {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT
        .get_or_init(|| {
            let server = Path::new(env!("CARGO_MANIFEST_DIR")).join("../server");
            if std::env::var_os("PEETMAIL_SKIP_BUILD").is_none() {
                let vite = server.join("node_modules/vite/bin/vite.js");
                let out = Command::new("node").arg(vite).arg("build").current_dir(&server).output().expect("node, and `pnpm install` done");
                assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            }
            server
        })
        .clone()
}

pub struct SyncServer {
    pub dir: tempfile::TempDir,
    port: u16,
    pub bridge_port: u16,
    child: Option<Child>,
}

impl SyncServer {
    pub async fn start() -> Self {
        let mut s = Self { dir: tempfile::tempdir().unwrap(), port: free_port(), bridge_port: free_port(), child: None };
        while !s.run(true).await {
            (s.port, s.bridge_port) = (free_port(), free_port());
        }
        let db = s.db();
        db.execute_batch("INSERT INTO users (id, wrapped_key, kdf_params) VALUES (1, 'AA', '{}')").unwrap();
        for name in ["pmd_desk", "pmd_laptop"] {
            let hash: String = ring::digest::digest(&ring::digest::SHA256, name.as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect();
            db.execute("INSERT INTO devices (user_id, name, token_hash) VALUES (1, ?1, ?2)", [name, &hash]).unwrap();
        }
        s
    }

    pub fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.dir.path().join("sync.db")).unwrap()
    }

    async fn run(&mut self, fresh: bool) -> bool {
        let build = server_build();
        let child = Command::new("node")
            .arg(build.join("build"))
            .current_dir(&build)
            .env("PORT", self.port.to_string())
            .env("HOST", "127.0.0.1")
            .env("BRIDGE_PORT", self.bridge_port.to_string())
            .env("BODY_SIZE_LIMIT", "4M")
            .env("ALLOW_REGISTER", "none")
            .env("DATABASE_PATH", self.dir.path().join("sync.db"))
            .env("MIGRATIONS_DIR", build.join("drizzle"))
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        self.child = Some(child);
        let url = format!("{}/v1/health", self.url());
        until("the server", async || {
            // Something else took the port meanwhile. Nobody knows this one yet, the first time.
            if fresh && self.child.as_mut().is_some_and(|c| c.try_wait().unwrap().is_some()) {
                return Some(false);
            }
            reqwest::get(&url).await.ok().filter(|r| r.status().is_success()).map(|_| true)
        })
        .await
    }

    pub async fn up(&mut self) {
        assert!(self.run(false).await);
    }

    pub fn down(&mut self) {
        if let Some(mut c) = self.child.take() {
            c.kill().unwrap();
            c.wait().unwrap();
        }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Everything in its files.
    pub fn bytes(&self) -> Vec<u8> {
        all_bytes(self.dir.path())
    }

    /// A copy of the database as it is, to put back later. The server has to be down.
    pub fn copy(&self) -> Vec<(PathBuf, Vec<u8>)> {
        std::fs::read_dir(self.dir.path()).unwrap().flatten().map(|f| (f.path(), std::fs::read(f.path()).unwrap())).collect()
    }

    pub fn put_back(&self, copy: &[(PathBuf, Vec<u8>)]) {
        std::fs::read_dir(self.dir.path()).unwrap().flatten().for_each(|f| std::fs::remove_file(f.path()).unwrap());
        copy.iter().for_each(|(path, data)| std::fs::write(path, data).unwrap());
    }
}

pub fn all_bytes(dir: &Path) -> Vec<u8> {
    std::fs::read_dir(dir).unwrap().flatten().flat_map(|f| std::fs::read(f.path()).unwrap_or_default()).collect()
}

impl Drop for SyncServer {
    fn drop(&mut self) {
        self.down();
    }
}

pub struct Bridge {
    pub dir: tempfile::TempDir,
    server: String,
    code: String,
    signal: String,
    whatsapp: String,
    child: Option<Child>,
}

impl Bridge {
    pub fn new(server: &SyncServer, signal: &FakeSignal, whatsapp: &FakeSignal, code: &Code) -> Self {
        let mut b = Self { dir: tempfile::tempdir().unwrap(), server: format!("http://127.0.0.1:{}", server.bridge_port), code: code.to_string(), signal: signal.addr.clone(), whatsapp: whatsapp.addr.clone(), child: None };
        b.up();
        b
    }

    pub fn up(&mut self) {
        let log = std::fs::OpenOptions::new().create(true).append(true).open(self.log_path()).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_peetmail-bridge"))
            .env("SERVER", &self.server)
            .env("PAIRING_CODE", &self.code)
            .env("DATA_DIR", self.dir.path().join("data"))
            .env("HELPER", if self.signal.starts_with('/') { self.signal.clone() } else { format!("tcp:{}", self.signal) })
            .env("WHATSAPP_HELPER", format!("tcp:{}", self.whatsapp))
            .env("HISTORY_AGAIN_SECS", "1")
            .stderr(log)
            .spawn()
            .unwrap();
        self.child = Some(child);
    }

    /// Ends it as the power going would, as far as it can tell.
    pub fn kill(&mut self) {
        if let Some(mut c) = self.child.take() {
            c.kill().unwrap();
            c.wait().unwrap();
        }
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn set_code(&mut self, code: &Code) {
        self.code = code.to_string();
    }

    /// Whether it gave up by itself, and how.
    pub fn ended(&mut self) -> Option<i32> {
        self.child.as_mut()?.try_wait().unwrap().and_then(|s| s.code())
    }

    fn log_path(&self) -> PathBuf {
        self.dir.path().join("log.txt")
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.log_path()).unwrap()
    }

    pub fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.kill();
        if std::thread::panicking() {
            eprintln!("--- the bridge's log\n{}", self.log());
        }
    }
}

#[derive(Default)]
struct Shared {
    /// The lines to the programs that run now, by when they were started.
    out: BTreeMap<usize, mpsc::UnboundedSender<String>>,
    started: usize,
    linked: HashSet<String>,
    calls: Vec<Value>,
    answered: BTreeMap<u64, bool>,
    /// What's wrong with something, by what's asked for.
    fail: BTreeMap<String, String>,
    /// Another answer than it would give.
    reply: BTreeMap<String, Value>,
    tell: u64,
}

/// As tests/harness/fake-signal.ts, which the app's tests have. Another stands in for the program
/// for WhatsApp: to the bridge they're much the same.
pub struct FakeSignal {
    pub addr: String,
    s: Arc<Mutex<Shared>>,
}

pub const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

impl FakeSignal {
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let s = Arc::new(Mutex::new(Shared::default()));
        let all = s.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(serve(socket, all.clone()));
            }
        });
        Self { addr, s }
    }

    pub fn say(&self, v: &Value) {
        if let Some((_, out)) = self.s.lock().unwrap().out.last_key_value() {
            let _ = out.send(format!("{v}\n"));
        }
    }

    /// Something that has to be kept. Returns its number.
    pub fn tell(&self, mut v: Value) -> u64 {
        let n = {
            let mut s = self.s.lock().unwrap();
            s.tell += 1;
            s.tell
        };
        v["tell"] = n.into();
        self.say(&v);
        n
    }

    /// Whether the bridge has said that it has it, or couldn't keep it.
    pub fn answered(&self, n: u64) -> Option<bool> {
        self.s.lock().unwrap().answered.get(&n).copied()
    }

    pub async fn told(&self, v: Value) {
        // Turned down, it's told again, as the helper does.
        while !{
            let n = self.tell(v.clone());
            until("the bridge answers", async || self.answered(n)).await
        } {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub fn of(&self, op: &str) -> Vec<Value> {
        self.s.lock().unwrap().calls.iter().filter(|c| c["op"] == op).cloned().collect()
    }

    pub async fn asked(&self, op: &str, times: usize) -> Vec<Value> {
        until(op, async || Some(self.of(op)).filter(|c| c.len() >= times)).await
    }

    pub fn fail(&self, op: &str, code: Option<&str>) {
        let mut s = self.s.lock().unwrap();
        match code {
            Some(code) => drop(s.fail.insert(op.into(), code.into())),
            None => drop(s.fail.remove(op)),
        }
    }

    pub fn reply(&self, op: &str, ok: Value) {
        self.s.lock().unwrap().reply.insert(op.into(), ok);
    }

    pub fn running(&self) -> usize {
        self.s.lock().unwrap().out.len()
    }

    pub fn crash(&self) {
        self.s.lock().unwrap().out.pop_last();
    }

    /// The phone scans the code.
    pub async fn scan(&self) {
        self.scan_as(json!({ "type": "linked", "aci": ME, "pni": null, "number": NUMBER })).await;
    }

    /// `linked`: what the program says of whose phone it is.
    pub async fn scan_as(&self, linked: Value) {
        {
            let mut s = self.s.lock().unwrap();
            let path = s.calls.iter().rfind(|c| c["op"] == "open").unwrap()["path"].as_str().unwrap().to_string();
            s.linked.insert(path);
        }
        self.say(&json!({ "type": "scanned" }));
        self.told(linked).await;
        self.say(&json!({ "type": "connected" }));
    }
}

async fn serve(socket: tokio::net::TcpStream, all: Arc<Mutex<Shared>>) {
    let (r, mut w) = socket.into_split();
    let (out, mut lines) = mpsc::unbounded_channel::<String>();
    let mine = out.downgrade();
    let n = {
        let mut s = all.lock().unwrap();
        out.send(json!({ "type": "hello", "protocol": 1 }).to_string() + "\n").unwrap();
        s.started += 1;
        let n = s.started;
        s.out.insert(n, out);
        n
    };
    answer(r, &mut w, &mut lines, &mine, &all).await;
    all.lock().unwrap().out.remove(&n);
}

async fn answer(r: tokio::net::tcp::OwnedReadHalf, w: &mut tokio::net::tcp::OwnedWriteHalf, lines: &mut mpsc::UnboundedReceiver<String>, mine: &mpsc::WeakUnboundedSender<String>, all: &Mutex<Shared>) {
    let mut asked = BufReader::new(r).lines();
    let mut path = String::new();
    loop {
        tokio::select! {
            line = lines.recv() => match line {
                Some(line) => if w.write_all(line.as_bytes()).await.is_err() { return },
                // It crashed.
                None => return,
            },
            line = asked.next_line() => {
                let Ok(Some(line)) = line else { return };
                let c: Value = serde_json::from_str(&line).unwrap();
                let Some(out) = mine.upgrade() else { return };
                let mut s = all.lock().unwrap();
                for (k, ok) in [("ack", true), ("nack", false)] {
                    if let Some(n) = c[k].as_u64() {
                        s.answered.insert(n, ok);
                    }
                }
                let Some(op) = c["op"].as_str().map(String::from) else { continue };
                s.calls.push(c.clone());
                let refused = s.fail.get(&op).cloned();
                let ok = match op.as_str() {
                    "open" => {
                        assert!(c["key"].as_str().unwrap().len() == 64 && c["name"] == "PeetMail bridge");
                        path = c["path"].as_str().unwrap().into();
                        json!({ "linked": s.linked.contains(&path) })
                    }
                    "unlink" => { s.linked.remove(&path); Value::Null }
                    "send" => json!({ "files": c["images"].as_array().into_iter().flatten().map(|i| json!({ "kind": "image", "type": i["type"], "pointer": "sent" })).collect::<Vec<_>>(), "missed": 0 }),
                    "lookUp" => json!({ "id": SAM, "number": c["number"] }),
                    "download" => json!({ "data": PIXEL }),
                    _ => Value::Null,
                };
                let ok = s.reply.get(&op).cloned().unwrap_or(ok);
                let answer = match refused {
                    Some(code) => json!({ "re": c["id"], "error": code }),
                    None => json!({ "re": c["id"], "ok": ok }),
                };
                let _ = out.send(format!("{answer}\n"));
                if op == "connect" {
                    let _ = out.send(json!({ "type": "connected" }).to_string() + "\n");
                }
            }
        }
    }
}

/// A PC: the protocol, and the calls it makes.
pub struct Pc {
    token: &'static str,
    url: String,
    http: reqwest::Client,
    pub keys: ChatKeys,
    pub line: Line,
    pub bridge: String,
    words: mpsc::UnboundedReceiver<FromBridge>,
    pub status: Option<Status>,
    pub answers: BTreeMap<String, Result<Value, String>>,
    pub live: Vec<(String, Value)>,
    pub unlocked: usize,
}

impl Pc {
    pub async fn new(server: &SyncServer, token: &'static str) -> Self {
        let (tell, words) = mpsc::unbounded_channel();
        let (http, url) = (reqwest::Client::new(), server.url());
        let pc = Self { token, url: url.clone(), http: http.clone(), keys: ChatKeys::new(""), line: Line::new(token.trim_start_matches("pmd_")), bridge: String::new(), words, status: None, answers: BTreeMap::new(), live: vec![], unlocked: 0 };
        tokio::spawn(async move {
            while !tell.is_closed() {
                if let Ok(mut res) = http.get(format!("{url}/v1/live")).bearer_auth(token).send().await {
                    let mut buf = String::new();
                    while let Ok(Some(bytes)) = res.chunk().await {
                        buf += &String::from_utf8_lossy(&bytes);
                        while let Some(end) = buf.find("\n\n") {
                            let frame: String = buf.drain(..end + 2).collect();
                            let data = frame.lines().find_map(|l| l.strip_prefix("data: ")).map(|d| serde_json::from_str::<Value>(d).unwrap());
                            if let Some(v) = data.filter(|v| v["type"] == "say") {
                                let _ = tell.send(serde_json::from_str(v["word"].as_str().unwrap()).unwrap());
                            }
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
        pc
    }

    pub async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut req = self.http.request(method.parse().unwrap(), format!("{}{path}", self.url)).bearer_auth(self.token);
        if let Some(b) = &body {
            req = req.json(b);
        }
        let res = req.send().await.unwrap();
        let status = res.status().as_u16();
        (status, res.json().await.unwrap_or_default())
    }

    /// Pairs the first bridge, or with one there already another container.
    pub async fn code(&mut self) -> Code {
        let path = if self.bridge.is_empty() { "/v1/bridges".to_string() } else { format!("/v1/bridges/{}/containers", self.bridge) };
        let (status, made) = self.call("POST", &path, None).await;
        assert_eq!(status, 200, "{made}");
        if self.bridge.is_empty() {
            self.bridge = made["id"].as_str().unwrap().into();
            self.keys = ChatKeys::new(&self.bridge);
        }
        self.keys.pair(Token(made["token"].as_str().unwrap().into()), 1)
    }

    pub async fn say(&self, word: &ToBridge) -> u16 {
        self.call("POST", &format!("/v1/bridges/{}/say", self.bridge), Some(json!({ "word": serde_json::to_string(word).unwrap() }))).await.0
    }

    /// Takes in what the bridge has said meanwhile.
    pub async fn hear(&mut self) {
        while let Ok(word) = self.words.try_recv() {
            match self.line.hear(&mut self.keys, &word, clock::now()) {
                Ok(Heard::Locked(unlock)) => {
                    self.unlocked += 1;
                    self.say(&unlock).await;
                }
                Ok(Heard::Said(Said::Status(s))) => self.status = Some(s),
                Ok(Heard::Said(Said::Answer { to, result })) => drop(self.answers.insert(to, result)),
                Ok(Heard::Said(Said::Live { about, event })) => self.live.push((about, event)),
                Ok(Heard::Ask) => drop(self.say(&self.line.ask()).await),
                Ok(Heard::Nothing) | Err(_) => {}
            }
        }
    }

    pub async fn until<T>(&mut self, what: &str, mut ok: impl FnMut(&mut Self) -> Option<T>) -> T {
        let end = Instant::now() + PATIENCE;
        loop {
            self.hear().await;
            if let Some(got) = ok(self) {
                return got;
            }
            assert!(Instant::now() < end, "never: {what}; status {:?}", self.status);
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }

    /// Waits for the bridge to be there, unlocking it if it has to be.
    pub async fn meet(&mut self) {
        self.status = None;
        self.line.reconnected();
        let mut asked = Instant::now() - PATIENCE;
        let end = Instant::now() + PATIENCE;
        while self.status.is_none() {
            assert!(Instant::now() < end, "the bridge never came");
            if asked.elapsed() > Duration::from_millis(300) {
                self.say(&self.line.ask()).await;
                asked = Instant::now();
            }
            self.hear().await;
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }

    pub async fn command(&mut self, op: Op) -> String {
        let (id, sealed) = self.line.command(&self.keys, op, clock::now()).unwrap();
        // 503 for the moment its stream is away, as when it has just changed its token.
        let end = Instant::now() + PATIENCE;
        loop {
            match self.say(&sealed).await {
                503 if Instant::now() < end => tokio::time::sleep(Duration::from_millis(15)).await,
                status => break assert_eq!(status, 204),
            }
        }
        id
    }

    pub async fn ask(&mut self, op: Op) -> Result<Value, String> {
        let id = self.command(op).await;
        self.until("an answer", |pc| pc.answers.remove(&id)).await
    }

    pub async fn service(&mut self, op: &str, what: Value) -> Result<Value, String> {
        let log = self.log();
        self.ask(Op::Service { log, op: op.into(), what }).await
    }

    /// The log of the one account there is.
    pub fn log(&self) -> LogId {
        self.status.as_ref().unwrap().logs[0].log.clone()
    }

    /// How the account is doing.
    pub fn now(&self) -> Vec<String> {
        self.status.iter().flat_map(|s| &s.logs).flat_map(|l| &l.now).map(|v| v["type"].as_str().unwrap().to_string()).collect()
    }

    pub async fn link(&mut self, signal: &FakeSignal) {
        let before = signal.of("link").len();
        let id = self.command(Op::Link { service: "signal".into(), stop: false }).await;
        signal.asked("link", before + 1).await;
        signal.say(&json!({ "type": "code", "code": "sgnl://x" }));
        self.until("the code", |pc| pc.live.iter().any(|(about, e)| *about == id && e["code"] == "sgnl://x").then_some(())).await;
        signal.scan().await;
        self.until("linked", |pc| pc.live.iter().any(|(about, e)| *about == id && e["type"] == "linked").then_some(())).await;
        self.until("connected", |pc| (pc.now() == ["connected"]).then_some(())).await;
    }

    /// The server's copy of a log, as a PC that has nothing yet reads it. Gaps are only passed
    /// where the bridge says what's missing.
    pub async fn read(&mut self, log: &LogId) -> Vec<Event> {
        let (_, all) = self.call("GET", "/v1/logs", None).await;
        let hello = all.as_array().unwrap().iter().find(|l| l["id"] == log.as_str()).unwrap_or_else(|| panic!("no such log"))["hello"].as_str().unwrap();
        self.keys.greet(&serde_json::from_str::<Hello>(hello).unwrap()).unwrap();
        let (mut mark, mut out) = (Mark::default(), vec![]);
        loop {
            let (_, page) = self.call("GET", &format!("/v1/logs/{}?since={}", log.as_str(), mark.seq), None).await;
            let entries: Vec<Entry> = serde_json::from_value(page["entries"].clone()).unwrap();
            for e in &entries {
                match self.keys.read(log, &mark, e) {
                    Ok((read, after)) => {
                        mark = after;
                        if let Read::Record(r) = read {
                            out.push(r.event);
                        }
                    }
                    Err(peetmail_bridge_protocol::Error::Gap { .. }) => {}
                    Err(e) => panic!("record after {}: {e}", mark.seq),
                }
            }
            if page["more"] != true {
                assert_eq!(page["head"], mark.seq, "there's something that can't be read");
                return out;
            }
        }
    }

    /// The texts of the messages in the log, in order.
    pub async fn texts(&mut self) -> Vec<String> {
        let log = self.log();
        self.read(&log).await.iter().filter_map(|e| if let Event::Service(v) = e { Some(v["message"]["said"]["text"].as_str()?.to_string()) } else { None }).collect()
    }

    /// Puts a file there for the bridge.
    pub async fn upload(&self, data: &[u8]) -> StoredFile {
        let (file, pieces) = StoredFile::of(data);
        for (n, p) in pieces.into_iter().enumerate() {
            let res = self.http.put(format!("{}/v1/files/{}/{n}", self.url, file.id)).bearer_auth(self.token).body(p).send().await.unwrap();
            assert_eq!(res.status(), 204);
        }
        file
    }

    pub async fn download(&self, file: &StoredFile) -> Option<Vec<u8>> {
        let mut out = vec![];
        for n in 0..file.pieces() {
            let res = self.http.get(format!("{}/v1/files/{}/{n}", self.url, file.id)).bearer_auth(self.token).send().await.unwrap();
            if !res.status().is_success() {
                return None;
            }
            out.extend_from_slice(&file.open(n, &res.bytes().await.unwrap()).unwrap());
        }
        Some(out)
    }
}

pub fn message(at: u64, text: &str) -> Value {
    json!({ "type": "message", "message": { "chat": SAM, "from": SAM, "at": at, "said": { "text": text } } })
}

pub struct World {
    pub server: SyncServer,
    pub signal: FakeSignal,
    pub whatsapp: FakeSignal,
    pub bridge: Bridge,
    pub pc: Pc,
}

/// A bridge that's paired with one PC.
pub async fn paired() -> World {
    let server = SyncServer::start().await;
    let (signal, whatsapp) = (FakeSignal::start().await, FakeSignal::start().await);
    let mut pc = Pc::new(&server, "pmd_desk").await;
    let code = pc.code().await;
    let bridge = Bridge::new(&server, &signal, &whatsapp, &code);
    pc.meet().await;
    World { server, signal, whatsapp, bridge, pc }
}

/// And linked to a phone.
pub async fn linked() -> World {
    let mut w = paired().await;
    w.pc.link(&w.signal).await;
    w
}
