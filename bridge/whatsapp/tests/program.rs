//! The program as the chat bridge runs it, with a stand-in for WhatsApp behind it (fake.rs).
#![cfg(debug_assertions)]

use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const ROSA: &str = "61400000002@s.whatsapp.net";
const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

/// As tests/harness/fake-whatsapp.ts, which the app's tests have.
#[derive(Clone, Default)]
struct Phone {
    events: Arc<Mutex<Vec<Value>>>,
    calls: Arc<Mutex<Vec<Value>>>,
}

impl Phone {
    async fn start() -> (Self, String) {
        let phone = Self::default();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let p = phone.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(p.clone().answer(socket));
            }
        });
        (phone, url)
    }

    async fn answer(self, mut socket: TcpStream) -> std::io::Result<()> {
        let mut raw = vec![];
        loop {
            let mut buf = [0; 4096];
            let n = socket.read(&mut buf).await?;
            if n == 0 {
                return Ok(());
            }
            raw.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&raw).into_owned();
            let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
            let length = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length: ")?.parse().ok()).unwrap_or(0);
            if body.len() < length {
                continue;
            }
            let reply = if let Some((_, after)) = head.lines().next().unwrap().split_once("after=") {
                let after: usize = after.split(' ').next().unwrap().parse().unwrap();
                json!(self.events.lock().unwrap().get(after..).unwrap_or_default())
            } else {
                self.calls.lock().unwrap().push(serde_json::from_str(body).unwrap());
                json!({ "at": 7, "data": "AAEC" })
            }
            .to_string();
            socket.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len()).as_bytes()).await?;
            return Ok(());
        }
    }

    fn happen(&self, what: Value) {
        self.events.lock().unwrap().push(what);
    }
}

struct Program {
    child: Child,
    say: ChildStdin,
    said: Lines<BufReader<ChildStdout>>,
    asked: u64,
}

impl Program {
    async fn start(url: &str, path: &std::path::Path) -> (Self, bool) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_peetmail-whatsapp")).env("PEETMAIL_WHATSAPP_URL", url).stdin(Stdio::piped()).stdout(Stdio::piped()).kill_on_drop(true).spawn().unwrap();
        let (say, said) = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()).lines());
        let mut p = Self { child, say, said, asked: 0 };
        assert_eq!(p.next().await, json!({ "type": "hello", "protocol": 1 }));
        let got = p.ask("open", json!({ "path": path, "key": KEY, "name": "PeetMail bridge" })).await.unwrap();
        (p, got["linked"] == true)
    }

    async fn write(&mut self, v: &Value) {
        self.say.write_all(format!("{v}\n").as_bytes()).await.unwrap();
    }

    async fn next(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(10), self.said.next_line()).await.expect("it says nothing").unwrap().expect("it has stopped");
        serde_json::from_str(&line).unwrap()
    }

    /// The next thing it says of this kind, which is the next of all.
    async fn hear(&mut self, kind: &str) -> Value {
        let v = self.next().await;
        assert_eq!(v["type"], kind, "{v}");
        v
    }

    async fn ack(&mut self, v: &Value) {
        self.write(&json!({ "ack": v["tell"] })).await;
    }

    async fn keep(&mut self, kind: &str) -> Value {
        let v = self.hear(kind).await;
        assert!(v["tell"].is_u64(), "{v}");
        self.ack(&v).await;
        v
    }

    async fn ask(&mut self, op: &str, mut what: Value) -> Result<Value, String> {
        self.asked += 1;
        (what["id"], what["op"], what["within"]) = (self.asked.into(), op.into(), 5000.into());
        self.write(&what).await;
        let v = self.next().await;
        assert_eq!(v["re"], self.asked, "{v}");
        v["error"].as_str().map_or(Ok(v["ok"].clone()), |e| Err(e.into()))
    }

    async fn linked(&mut self, phone: &Phone) {
        self.ask("link", json!({})).await.unwrap();
        phone.happen(json!({ "type": "code", "code": "2@one" }));
        assert_eq!(self.hear("code").await["code"], "2@one");
        phone.happen(json!({ "type": "linked", "pn": "61400000001@s.whatsapp.net", "lid": "900@lid" }));
        phone.happen(json!({ "type": "connected" }));
        let v = self.keep("linked").await;
        assert_eq!(v["pn"], "61400000001@s.whatsapp.net");
        self.hear("connected").await;
        self.hear("caughtUp").await;
    }
}

#[tokio::test]
async fn a_phone_is_linked_and_what_it_says_is_kept_before_anything_else_comes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("whatsapp-3.db");
    let (phone, url) = Phone::start().await;
    let (mut p, linked) = Program::start(&url, &path).await;
    assert!(!linked);
    assert!(p.ask("connect", json!({})).await.is_err(), "there's nobody to connect as");
    assert_eq!(p.ask("send", json!({})).await, Err("other".into()));
    p.linked(&phone).await;

    // A history in which one chat is long.
    let messages: Vec<Value> = (0..450).map(|n| json!({ "id": format!("M{n}"), "at": 1000 + n, "text": "hi" })).collect();
    phone.happen(json!({ "type": "history", "progress": 100, "pushNames": { ROSA: "rosa" }, "chats": [{ "id": ROSA, "name": "Rosa", "messages": messages }] }));
    assert_eq!(p.keep("people").await["people"][0]["push"], "rosa");
    // All in one: nothing else may come between, or the PCs take it for the end.
    let v = p.keep("past").await;
    let seen: Vec<&str> = v["past"]["messages"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert_eq!((seen.len(), seen[0], seen[449], v["past"]["conversation"].is_string()), (450, "M449", "M0", true));
    assert_eq!(p.hear("history").await["state"], "done");

    // Contacts come one by one, and go on together.
    for n in 0..5 {
        phone.happen(json!({ "type": "contact", "id": format!("6140000001{n}@s.whatsapp.net"), "name": format!("N{n}") }));
    }
    phone.happen(json!({ "type": "read", "chat": ROSA, "ids": ["M1"] }));
    assert_eq!(p.keep("people").await["people"].as_array().unwrap().len(), 5);
    // One that couldn't be stored is told again.
    let v = p.hear("read").await;
    p.write(&json!({ "nack": v["tell"] })).await;
    assert_eq!(p.keep("read").await["messages"], json!(["M1"]));

    // What was done on the phone isn't said twice. So it's still there after a restart.
    phone.happen(json!({ "type": "read", "chat": ROSA, "ids": ["M2"] }));
    p.hear("read").await;
    phone.happen(json!({ "type": "cleared", "chat": ROSA, "until": 9 }));
    tokio::time::sleep(Duration::from_millis(300)).await;

    // Ended and started again, it's the same device.
    drop(p.say);
    assert!(tokio::time::timeout(Duration::from_secs(5), p.child.wait()).await.expect("it ends when the line to it does").unwrap().success());
    let (mut p, linked) = Program::start(&url, &path).await;
    assert!(linked && p.ask("link", json!({})).await.is_err());
    phone.events.lock().unwrap().clear();
    p.ask("connect", json!({})).await.unwrap();
    assert_eq!(p.keep("read").await["messages"], json!(["M2"]));
    assert_eq!(p.keep("cleared").await["until"]["through"], 9999);
}

#[tokio::test]
async fn told_to_stay_away_it_says_so_at_once_and_does() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("whatsapp-1.db");
    let (phone, url) = Phone::start().await;
    let (mut p, _) = Program::start(&url, &path).await;
    p.linked(&phone).await;
    // The bridge can't store anything at the moment, and doesn't answer.
    phone.happen(json!({ "type": "read", "chat": ROSA, "ids": ["A"] }));
    p.hear("read").await;
    phone.happen(json!({ "type": "contact", "id": ROSA, "name": "Rosa" }));
    phone.happen(json!({ "type": "limited" }));
    assert_eq!(p.hear("refused").await["why"], "limited");
    phone.happen(json!({ "type": "messages", "messages": [{ "chat": ROSA, "id": "B", "at": 5, "text": "hi" }] }));
    assert!(tokio::time::timeout(Duration::from_millis(500), p.said.next_line()).await.is_err(), "nothing is taken in any more");

    // The bridge was stopped before it got to that.
    drop(p);
    phone.events.lock().unwrap().clear();
    phone.happen(json!({ "type": "connected" }));
    let (mut p, _) = Program::start(&url, &path).await;
    p.write(&json!({ "id": 9, "op": "connect", "again": false })).await;
    assert_eq!(p.hear("refused").await["why"], "limited");
    assert_eq!(p.next().await["re"], 9);
    assert!(tokio::time::timeout(Duration::from_millis(500), p.said.next_line()).await.is_err(), "it doesn't connect");
    // Until the user says so.
    drop(p);
    let (mut p, _) = Program::start(&url, &path).await;
    p.ask("connect", json!({ "again": true })).await.unwrap();
    let mut heard = vec![];
    while heard.last().is_none_or(|k| k != "caughtUp") {
        let v = p.next().await;
        heard.push(v["type"].as_str().unwrap().to_string());
        if v["tell"].is_u64() {
            p.ack(&v).await;
        }
    }
    assert!(heard.contains(&"connected".into()), "{heard:?}");
}

#[tokio::test]
async fn what_the_user_does_comes_back_as_another_device_would_hear_it() {
    let dir = tempfile::tempdir().unwrap();
    let (phone, url) = Phone::start().await;
    let (mut p, _) = Program::start(&url, &dir.path().join("whatsapp-1.db")).await;
    p.linked(&phone).await;
    // conversation: "hi"
    let got = p.ask("send", json!({ "chat": ROSA, "messageId": "S1", "message": "CgJoaQ==", "vanish": 0 })).await.unwrap();
    assert_eq!(got["at"], 7);
    let m = &got["event"]["message"];
    assert_eq!((&got["event"]["type"], &m["id"], &m["fromMe"], &m["at"], &m["message"]), (&json!("message"), &json!("S1"), &json!(true), &json!(7), &json!("CgJoaQ==")));
    assert_eq!(phone.calls.lock().unwrap()[0]["text"], "hi");
    let target = json!({ "chat": ROSA, "id": "S1", "author": "61400000001@s.whatsapp.net", "mine": true });
    assert_eq!(p.ask("react", json!({ "target": target, "emoji": "👍" })).await.unwrap()["event"]["type"], "message");
    assert_eq!(p.ask("flag", json!({ "chat": ROSA, "unread": true })).await.unwrap()["event"], json!({ "type": "unread", "chat": ROSA }));
    assert_eq!(p.ask("read", json!({ "chat": ROSA, "author": ROSA, "messages": ["A"] })).await.unwrap()["event"]["messages"], json!(["A"]));
    // A picture (width 1, height 1), by what the bridge keeps of its message.
    assert_eq!(p.ask("download", json!({ "file": { "type": "image/png", "message": "GgQwATgB", "id": "P" } })).await.unwrap()["data"], "AAEC");
    assert_eq!(p.ask("dance", json!({})).await, Err("other".into()));
}
