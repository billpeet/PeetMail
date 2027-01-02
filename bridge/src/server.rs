//! The sync server, by its calls for a bridge (server/src/lib/server/bridge-port.ts).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use peetmail_bridge_protocol::file::StoredFile;
use peetmail_bridge_protocol::keys::Token;
use peetmail_bridge_protocol::log::Entry;
use peetmail_bridge_protocol::say::{FromBridge, Hello, ToBridge};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::log;

/// A request has to fit in 4 MB, and an entry can be 256 KB.
const BATCH_BYTES: usize = 3 * 1024 * 1024;
const BATCH: usize = 1000;
const SLOW: Duration = Duration::from_secs(60);
/// The server says something every 25 seconds.
const SILENCE: Duration = Duration::from_secs(70);

#[derive(Debug, Clone, PartialEq)]
pub enum Trouble {
    /// The server has the log only up to here.
    Behind(u64),
    /// It doesn't know this bridge, or a PC signed it out.
    SignedOut,
    /// It won't ever take this.
    Refused(String),
    /// It may be different in a moment.
    Passing(String),
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Behind(head) => write!(f, "the server has the log up to {head}"),
            Self::SignedOut => f.write_str("the server doesn't know this bridge any more"),
            Self::Refused(why) | Self::Passing(why) => f.write_str(why),
        }
    }
}

pub type Answer<T> = Result<T, Trouble>;

pub struct Server {
    http: reqwest::Client,
    base: String,
    token: Mutex<Token>,
}

/// What its live stream says.
#[derive(Debug)]
pub enum Heard {
    /// Connected: what was said before that is lost.
    Ready,
    /// A PC says something.
    Word { from: i64, word: ToBridge },
    SignedOut,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum Event {
    Ready,
    Say { from: i64, word: String },
    #[serde(other)]
    Other,
}

/// How often something that may pass is tried again.
pub struct Patience(u32);

impl Patience {
    pub fn new() -> Self {
        Self(0)
    }

    pub async fn wait(&mut self) {
        tokio::time::sleep(Duration::from_millis(500) * (1 << self.0)).await;
        self.0 = (self.0 + 1).min(6);
    }
}

fn passing(e: reqwest::Error) -> Trouble {
    Trouble::Passing(format!("the server can't be reached: {}", e.without_url()))
}

impl Server {
    pub fn new(base: &str, token: Token) -> Self {
        let http = reqwest::Client::builder().no_proxy().connect_timeout(Duration::from_secs(10)).build().expect("a client without TLS");
        Self { http, base: base.trim_end_matches('/').into(), token: Mutex::new(token) }
    }

    pub fn use_token(&self, token: Token) {
        *self.token.lock().expect("nobody panics with it") = token;
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http.request(method, format!("{}/v1/bridge/{path}", self.base)).bearer_auth(self.token().0)
    }

    fn token(&self) -> Token {
        self.token.lock().expect("nobody panics with it").clone()
    }

    async fn send(&self, req: reqwest::RequestBuilder) -> Answer<reqwest::Response> {
        #[derive(Deserialize, Default)]
        struct Body {
            #[serde(default)]
            error: String,
            #[serde(default)]
            head: u64,
        }
        let res = req.send().await.map_err(passing)?;
        let status = res.status().as_u16();
        if res.status().is_success() {
            return Ok(res);
        }
        let Body { error, head } = res.json().await.unwrap_or_default();
        Err(match (status, error.as_str()) {
            (401, _) => Trouble::SignedOut,
            (409, "behind") => Trouble::Behind(head),
            (408 | 429 | 500.., _) => Trouble::Passing(format!("the server answered {status}")),
            _ => Trouble::Refused(format!("the server answered {status} {error}")),
        })
    }

    async fn ask(&self, req: reqwest::RequestBuilder) -> Answer<Value> {
        let text = self.send(req.timeout(SLOW)).await?.text().await.map_err(passing)?;
        if text.is_empty() { Ok(Value::Null) } else { serde_json::from_str(&text).map_err(|_| Trouble::Passing("that isn't a sync server".into())) }
    }

    /// Another token. The one it has now goes on working until the other is used.
    pub async fn renew_token(&self) -> Answer<Token> {
        let got = self.ask(self.request(reqwest::Method::POST, "token")).await?;
        got["token"].as_str().map(|t| Token(t.into())).ok_or_else(|| Trouble::Passing("the server gave no token".into()))
    }

    /// How far the server has each of this bridge's logs.
    pub async fn heads(&self) -> Answer<HashMap<String, u64>> {
        #[derive(Deserialize)]
        struct Log {
            id: String,
            head: u64,
        }
        let got = self.ask(self.request(reqwest::Method::GET, "logs")).await?;
        let all: Vec<Log> = serde_json::from_value(got).map_err(|_| Trouble::Passing("the server gave no list of logs".into()))?;
        Ok(all.into_iter().map(|l| (l.id, l.head)).collect())
    }

    /// Adds as many of these as fit in one request. Returns how many that were.
    pub async fn append(&self, log: &str, entries: &[Entry], hello: &Hello, gap: bool) -> Answer<usize> {
        let mut size = 0;
        let fit = entries.iter().take(BATCH).enumerate().take_while(|(i, e)| {
            size += e.blob.len() + 40;
            *i == 0 || size <= BATCH_BYTES
        });
        let batch: Vec<Value> = fit.map(|(_, e)| json!({ "seq": e.seq, "blob": e.blob })).collect();
        let hello = serde_json::to_string(hello).expect("our own types are JSON");
        self.ask(self.request(reqwest::Method::PUT, &format!("logs/{log}")).json(&json!({ "entries": batch, "hello": hello, "gap": gap }))).await?;
        Ok(batch.len())
    }

    /// Something for one PC, or all of them. Whoever isn't there doesn't hear it.
    pub async fn say(&self, to: Option<i64>, word: &FromBridge) -> Answer<()> {
        let word = serde_json::to_string(word).expect("our own types are JSON");
        self.ask(self.request(reqwest::Method::POST, "say").json(&json!({ "to": to, "word": word }))).await.map(drop)
    }

    /// Stores a file, encrypted: for good with a `log`, else for a PC to come and get.
    pub async fn put_file(&self, file: &StoredFile, data: &[u8], log: Option<&str>) -> Answer<()> {
        let piece = usize::try_from(peetmail_bridge_protocol::file::PIECE).expect("3 MB fits");
        for (n, part) in data.chunks(piece).enumerate() {
            let sealed = file.seal(n as u64, part).map_err(|e| Trouble::Refused(e.to_string()))?;
            let mut req = self.request(reqwest::Method::PUT, &format!("files/{}/{n}", file.id)).header("content-type", "application/octet-stream").body(sealed);
            if let Some(log) = log {
                req = req.query(&[("log", log)]);
            }
            self.ask(req).await?;
        }
        Ok(())
    }

    /// A file a PC has put there, and then it's gone.
    pub async fn take_file(&self, file: &StoredFile, most: u64) -> Answer<Vec<u8>> {
        if file.size > most {
            return Err(Trouble::Refused("a file is too big".into()));
        }
        let mut data = Vec::with_capacity(usize::try_from(file.size).unwrap_or_default());
        for n in 0..file.pieces() {
            let res = self.send(self.request(reqwest::Method::GET, &format!("files/{}/{n}", file.id)).timeout(SLOW)).await?;
            let sealed = res.bytes().await.map_err(passing)?;
            data.extend_from_slice(&file.open(n, &sealed).map_err(|e| Trouble::Refused(e.to_string()))?);
        }
        // It goes by itself in an hour, too.
        let _ = self.ask(self.request(reqwest::Method::DELETE, &format!("files/{}", file.id))).await;
        Ok(data)
    }

    /// Passes on what the live stream says, for as long as anybody listens.
    pub async fn listen(&self, tell: mpsc::UnboundedSender<Heard>) {
        let mut patience = Patience::new();
        while !tell.is_closed() {
            let token = self.token();
            match self.stream(&tell, &mut patience).await {
                // The server closes the stream of a token that has been replaced. PCs can't say
                // anything until there's another.
                _ if token != self.token() => continue,
                Trouble::SignedOut => {
                    let _ = tell.send(Heard::SignedOut);
                    return;
                }
                why => log::say(format!("the live stream: {why}")),
            }
            patience.wait().await;
        }
    }

    async fn stream(&self, tell: &mpsc::UnboundedSender<Heard>, patience: &mut Patience) -> Trouble {
        let quiet = || Trouble::Passing("the server went quiet".into());
        let mut stream = match tokio::time::timeout(SLOW, self.send(self.request(reqwest::Method::GET, "live"))).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(e)) => return e,
            Err(_) => return quiet(),
        };
        let mut buf = Vec::new();
        loop {
            match tokio::time::timeout(SILENCE, stream.chunk()).await {
                Err(_) => return quiet(),
                Ok(Err(e)) => return passing(e),
                Ok(Ok(None)) => return Trouble::Passing("the server closed it".into()),
                Ok(Ok(Some(bytes))) => buf.extend_from_slice(&bytes),
            }
            while let Some(end) = buf.windows(2).position(|w| w == b"\n\n") {
                let frame: Vec<u8> = buf.drain(..end + 2).collect();
                match event(&String::from_utf8_lossy(&frame)) {
                    Some(Event::Ready) => {
                        *patience = Patience::new();
                        let _ = tell.send(Heard::Ready);
                    }
                    Some(Event::Say { from, word }) => match serde_json::from_str(&word) {
                        Ok(word) => drop(tell.send(Heard::Word { from, word })),
                        Err(_) => log::say("a PC said something this version doesn't know"),
                    },
                    Some(Event::Other) | None => {}
                }
            }
        }
    }
}

/// One server-sent event. None for a comment.
fn event(frame: &str) -> Option<Event> {
    serde_json::from_str(frame.lines().find_map(|l| l.strip_prefix("data:"))?.trim()).ok()
}
