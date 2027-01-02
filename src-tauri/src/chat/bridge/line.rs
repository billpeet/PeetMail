//! What's at the other end of a session's line, in the place of the helper.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::{mpsc, Mutex as Turn};

use super::engine;
use crate::error::{AppError, Result};

/// How long to wait before telling it again what it couldn't store: its disk may be full.
const PAUSE: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 3000 });
/// For a session to start, and to store something.
const PATIENCE: Duration = Duration::from_secs(120);

/// The line to the session of one linked account.
struct Pipe {
    out: mpsc::UnboundedSender<String>,
    acks: Turn<mpsc::UnboundedReceiver<(u64, bool)>>,
}

/// What each session was last told of how it's going, of each kind (`kind`): one that's just starting
/// hears that first.
static LAST: LazyLock<Mutex<HashMap<i64, [Option<String>; 3]>>> = LazyLock::new(Mutex::default);

static PIPES: LazyLock<Mutex<HashMap<i64, Arc<Pipe>>>> = LazyLock::new(Mutex::default);

fn pipes() -> std::sync::MutexGuard<'static, HashMap<i64, Arc<Pipe>>> {
    PIPES.lock().unwrap_or_else(|e| e.into_inner())
}

/// A new line for a session: its own end of it.
pub fn end(id: i64, acct: String) -> DuplexStream {
    let (near, far) = tokio::io::duplex(64 * 1024);
    let (out, lines) = mpsc::unbounded_channel();
    let (settle, acks) = mpsc::unbounded_channel();
    let pipe = Arc::new(Pipe { out: out.clone(), acks: Turn::new(acks) });
    {
        // Whatever is said meanwhile comes after this.
        let mut pipes = pipes();
        for line in LAST.lock().unwrap_or_else(|e| e.into_inner()).get(&id).into_iter().flatten().flatten() {
            let _ = out.send(line.clone());
        }
        pipes.insert(id, pipe.clone());
    }
    tauri::async_runtime::spawn(async move {
        carry(far, lines, out.downgrade(), &settle, &acct).await;
        drop(out);
        let mut all = pipes();
        if all.get(&id).is_some_and(|p| Arc::ptr_eq(p, &pipe)) {
            all.remove(&id);
        }
    });
    near
}

/// Passes on what the session says, until it hangs up.
async fn carry(far: DuplexStream, mut lines: mpsc::UnboundedReceiver<String>, out: mpsc::WeakUnboundedSender<String>, settle: &mpsc::UnboundedSender<(u64, bool)>, acct: &str) {
    let (r, mut w) = tokio::io::split(far);
    let mut said = BufReader::new(r).lines();
    loop {
        tokio::select! {
            Some(line) = lines.recv() => if w.write_all(line.as_bytes()).await.is_err() { return },
            got = said.next_line() => {
                let Ok(Some(text)) = got else { return };
                let Ok(mut v) = serde_json::from_str::<Value>(&text) else { continue };
                if let Some(n) = v["ack"].as_u64().or(v["nack"].as_u64()) {
                    let _ = settle.send((n, v["ack"].is_u64()));
                    continue;
                }
                let (Some(re), Some(op), Some(out)) = (v["id"].as_u64(), v["op"].as_str().map(String::from), out.upgrade()) else { continue };
                if let Some(o) = v.as_object_mut() {
                    o.remove("id");
                    o.remove("op");
                }
                let acct = acct.to_string();
                tauri::async_runtime::spawn(async move {
                    let answer = match engine::carry_out(&acct, &op, v).await {
                        Ok(ok) => json!({ "re": re, "ok": ok }),
                        Err(code) => json!({ "re": re, "error": code }),
                    };
                    let _ = out.send(format!("{answer}\n"));
                });
            }
        }
    }
}

/// What doesn't take the place of something else.
fn kind(v: &Value) -> usize {
    match v["type"].as_str() {
        Some("history") => 1,
        Some("restricted") => 2,
        _ => 0,
    }
}

/// Says how it's going to a session. False when it isn't there: then it hears it when it is.
pub fn say(id: i64, v: &Value) -> bool {
    let pipes = pipes();
    LAST.lock().unwrap_or_else(|e| e.into_inner()).entry(id).or_default()[kind(v)] = Some(format!("{v}\n"));
    pipes.get(&id).is_some_and(|p| p.out.send(format!("{v}\n")).is_ok())
}

/// Tells a session something it has to keep, and returns once it has.
pub async fn tell(id: i64, mut v: Value, n: u64) -> Result<()> {
    v["tell"] = n.into();
    let line = format!("{v}\n");
    let end = tokio::time::Instant::now() + PATIENCE;
    let late = || AppError::Other("a chat couldn't be stored".into());
    loop {
        if tokio::time::Instant::now() > end {
            return Err(late());
        }
        let Some(pipe) = pipes().get(&id).cloned() else {
            // It's just starting, or starting again.
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let mut acks = pipe.acks.lock().await;
        if pipe.out.send(line.clone()).is_err() {
            continue;
        }
        loop {
            match tokio::time::timeout_at(end, acks.recv()).await {
                Err(_) => return Err(late()),
                // The session is gone.
                Ok(None) => break,
                Ok(Some((k, true))) if k == n => return Ok(()),
                Ok(Some((k, false))) if k == n => {
                    tokio::time::sleep(PAUSE).await;
                    break;
                }
                Ok(Some(_)) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session that stores all it hears, but for the first time it hears `fails`.
    async fn store(end: DuplexStream, fails: u64) -> Vec<u64> {
        let (r, mut w) = tokio::io::split(end);
        let mut lines = BufReader::new(r).lines();
        let (mut heard, mut failed) = (vec![], false);
        while let Ok(Some(line)) = lines.next_line().await {
            let v: Value = serde_json::from_str(&line).unwrap();
            let Some(n) = v["tell"].as_u64() else { continue };
            heard.push(n);
            let what = if n == fails && !failed { "nack" } else { "ack" };
            failed |= n == fails;
            w.write_all(format!("{}\n", json!({ what: n })).as_bytes()).await.unwrap();
            if n == 9 {
                break;
            }
        }
        heard
    }

    #[tokio::test]
    async fn a_session_that_starts_hears_how_its_going() {
        assert!(!say(-2, &json!({ "type": "connected" })), "it isn't there yet");
        say(-2, &json!({ "type": "history", "state": "done" }));
        let mut lines = BufReader::new(end(-2, "signal:x".into())).lines();
        assert!(say(-2, &json!({ "type": "bridge", "words": null })));
        let mut heard = vec![];
        for _ in 0..3 {
            heard.push(serde_json::from_str::<Value>(&lines.next_line().await.unwrap().unwrap()).unwrap()["type"].as_str().unwrap().to_string());
        }
        assert_eq!(heard, ["connected", "history", "bridge"]);
        drop(lines);
        let mut lines = BufReader::new(end(-2, "signal:x".into())).lines();
        assert!(lines.next_line().await.unwrap().unwrap().contains("bridge"), "only what was last");
    }

    #[tokio::test]
    async fn what_has_to_be_kept_is_told_until_it_is() {
        // Before the session is there.
        let early = tokio::spawn(tell(-1, json!({ "type": "x" }), 1));
        tokio::time::sleep(Duration::from_millis(200)).await;
        let session = tokio::spawn(store(end(-1, "signal:x".into()), 2));
        early.await.unwrap().unwrap();
        tell(-1, json!({ "type": "x" }), 2).await.unwrap();
        // The session ends, and another takes its place.
        tell(-1, json!({ "type": "x" }), 9).await.unwrap();
        assert_eq!(session.await.unwrap(), [1, 2, 2, 9]);
        let (told, again) = tokio::join!(tell(-1, json!({ "type": "x" }), 9), async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            store(end(-1, "signal:x".into()), 0).await
        });
        told.unwrap();
        assert_eq!(again, [9]);
    }
}
