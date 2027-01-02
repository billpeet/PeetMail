//! The programs that talk to Signal (signal-helper/) and WhatsApp (bridge/whatsapp/), and the line
//! to one. The app speaks to the first the same way (src-tauri/src/chat/signal/wire.rs).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use crate::log;
use crate::service::Service;

/// Has to be the program's own.
const PROTOCOL: u64 = 1;
const START: Duration = Duration::from_secs(60);

type Waiting = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

/// A line to a running program. It ends when the last of these goes.
#[derive(Clone)]
pub struct Helper {
    out: mpsc::UnboundedSender<String>,
    waiting: Waiting,
    last: Arc<AtomicU64>,
}

/// What a run of the program comes to, with the number the run was given.
#[derive(Debug)]
pub enum Said {
    Event(Value),
    /// Its file has no phone linked to it.
    Empty,
    Gone,
}

/// What a run of the program is for.
#[derive(Clone, Copy)]
pub enum Start {
    /// To show codes for a phone.
    Link,
    Connect,
    /// To connect though it was told to stay away: the user says so.
    Again,
}

/// The program's file, and the key to that.
#[derive(Clone)]
pub struct Session {
    pub service: Service,
    pub path: String,
    pub key: String,
    /// For its temporary files. The phone's history is one, encrypted, and can be gigabytes: in a
    /// container /tmp is memory. It's the run's own, and goes with it.
    pub tmp: PathBuf,
}

impl Helper {
    pub fn settle(&self, n: u64, kept: bool) {
        self.say(&if kept { json!({ "ack": n }) } else { json!({ "nack": n }) });
    }

    fn say(&self, v: &Value) {
        let _ = self.out.send(format!("{v}\n"));
    }

    /// Asks for something, and returns what came of it: an error is the program's own code.
    pub async fn ask(&self, op: &str, mut what: Value, most: Duration) -> Result<Value, String> {
        let n = self.last.fetch_add(1, Ordering::Relaxed) + 1;
        let (tell, answer) = oneshot::channel();
        self.waiting.lock().expect("nobody panics with it").insert(n, tell);
        (what["id"], what["op"]) = (n.into(), op.into());
        // It gives up first, so nothing goes out that a PC was told has failed.
        what["within"] = u64::try_from(most.as_millis()).unwrap_or(u64::MAX).into();
        self.say(&what);
        let got = tokio::time::timeout(most + Duration::from_secs(5), answer).await;
        self.waiting.lock().expect("nobody panics with it").remove(&n);
        match got {
            Ok(Ok(got)) => got,
            Ok(Err(_)) => Err("offline".into()),
            Err(_) => Err("slow".into()),
        }
    }
}

type Ends = (Box<dyn AsyncRead + Send + Unpin>, Box<dyn AsyncWrite + Send + Unpin>, Option<tokio::process::Child>);

async fn ends(program: &str, service: Service, tmp: &Path) -> Result<Ends, String> {
    // Tests have a stand-in for the one for Signal (tests/harness/fake-signal.ts).
    if let Some(addr) = program.strip_prefix("tcp:").filter(|_| cfg!(debug_assertions)) {
        let (r, w) = tokio::net::TcpStream::connect(addr).await.map_err(|e| e.to_string())?.into_split();
        return Ok((Box::new(r), Box::new(w), None));
    }
    let mut child = Command::new(Path::new(program)).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).env_remove("PAIRING_CODE").env("TMPDIR", tmp).kill_on_drop(true).spawn().map_err(|e| e.to_string())?;
    let (Some(r), Some(w), Some(err)) = (child.stdout.take(), child.stdin.take(), child.stderr.take()) else { return Err("there's no line to it".into()) };
    tokio::spawn(async move {
        let mut lines = BufReader::new(err).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            log::say(format!("{}: {line}", service.name()));
        }
    });
    Ok((Box::new(r), Box::new(w), Some(child)))
}

/// Starts the program.
pub fn run(program: &str, n: u64, session: Session, start: Start, tell: mpsc::UnboundedSender<(u64, Said)>) -> Helper {
    let (out, lines) = mpsc::unbounded_channel();
    let helper = Helper { out, waiting: Waiting::default(), last: Arc::default() };
    // Not a whole one: it mustn't keep the program going by itself.
    let (program, waiting, line, tmp) = (program.to_string(), helper.waiting.clone(), helper.clone_weak(), session.tmp.clone());
    let service = session.service;
    tokio::spawn(async move {
        if let Err(e) = talk(&program, n, session, start, &tell, lines, &waiting, line).await {
            log::say(format!("the program for {}: {e}", service.name()));
        }
        let _ = std::fs::remove_dir_all(tmp);
        // Whoever still waits for an answer won't get one.
        waiting.lock().expect("nobody panics with it").clear();
        let _ = tell.send((n, Said::Gone));
    });
    helper
}

struct Weak {
    out: mpsc::WeakUnboundedSender<String>,
    waiting: Waiting,
    last: Arc<AtomicU64>,
}

impl Helper {
    fn clone_weak(&self) -> Weak {
        Weak { out: self.out.downgrade(), waiting: self.waiting.clone(), last: self.last.clone() }
    }
}

impl Weak {
    fn upgrade(&self) -> Option<Helper> {
        Some(Helper { out: self.out.upgrade()?, waiting: self.waiting.clone(), last: self.last.clone() })
    }
}

#[allow(clippy::too_many_arguments)]
async fn talk(program: &str, n: u64, session: Session, start: Start, tell: &mpsc::UnboundedSender<(u64, Said)>, mut lines: mpsc::UnboundedReceiver<String>, waiting: &Waiting, line: Weak) -> Result<(), String> {
    std::fs::create_dir_all(&session.tmp).map_err(|e| e.to_string())?;
    let (r, mut w, mut child) = ends(program, session.service, &session.tmp).await?;
    let mut said = BufReader::new(r).lines();
    let done = loop {
        tokio::select! {
            out = lines.recv() => match out {
                Some(out) => w.write_all(out.as_bytes()).await.map_err(|e| e.to_string())?,
                // Nobody has a use for it any more. It ends when the line to it does.
                None => break Ok(()),
            },
            got = said.next_line() => {
                let Some(text) = got.map_err(|e| e.to_string())? else { break Err("it stopped".into()) };
                let Ok(mut v) = serde_json::from_str::<Value>(&text) else { break Err("it said something odd".into()) };
                if let Some(re) = v["re"].as_u64() {
                    if let Some(who) = waiting.lock().expect("nobody panics with it").remove(&re) {
                        let _ = who.send(match v["error"].as_str() {
                            Some(code) => Err(code.into()),
                            None => Ok(v["ok"].take()),
                        });
                    }
                } else if v["type"] == "hello" {
                    if v["protocol"] != PROTOCOL {
                        break Err(format!("it speaks version {} and not {PROTOCOL}", v["protocol"]));
                    }
                    if let Some(h) = line.upgrade() {
                        tokio::spawn(open(h, n, session.clone(), start, tell.clone()));
                    }
                } else {
                    let _ = tell.send((n, Said::Event(v)));
                }
            }
        }
    };
    let _ = w.shutdown().await;
    if let Some(child) = &mut child && tokio::time::timeout(Duration::from_secs(5), child.wait()).await.is_err() {
        let _ = child.kill().await;
    }
    done
}

/// Gives the program its file, and sets it to work.
async fn open(h: Helper, n: u64, s: Session, start: Start, tell: mpsc::UnboundedSender<(u64, Said)>) {
    let what = match h.ask("open", json!({ "path": s.path, "key": s.key, "name": "PeetMail bridge" }), START).await {
        Ok(got) if matches!(start, Start::Link) => h.ask("link", json!({}), START).await.map(|_| got),
        Ok(got) if got["linked"] == true => h.ask("connect", json!({ "again": matches!(start, Start::Again) }), START).await,
        Ok(_) => return drop(tell.send((n, Said::Empty))),
        Err(e) => Err(e),
    };
    // Offline at the start, most likely: it's tried again after a while.
    if what.is_err() {
        let _ = tell.send((n, Said::Gone));
    }
}
