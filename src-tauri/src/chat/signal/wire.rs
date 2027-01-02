//! What PeetMail and its Signal program (signal-helper/) say to each other: a JSON object per
//! line. The other side of these is signal-helper/message.go; change them together.
//!
//! `{"tell": n, …}` is something that has to be kept: Signal only hears that it arrived once
//! PeetMail has said `{"ack": n}`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};

use crate::error::{AppError, Result};

/// Has to be the program's own.
pub const PROTOCOL: u32 = 1;

/// A time in milliseconds. Whoever writes a message makes these up, and one that's out of all
/// proportion mustn't take what came along with it down.
fn ms<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<i64, D::Error> {
    Ok(within(&Value::deserialize(d)?))
}

fn all_ms<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Vec<i64>, D::Error> {
    Ok(Vec::<Value>::deserialize(d)?.iter().map(within).collect())
}

fn within(v: &Value) -> i64 {
    /// The end of the year 9999.
    const LAST: i64 = 253_402_300_799_999;
    v.as_i64().unwrap_or(LAST).clamp(0, LAST)
}

/// The messages of a chat. One that isn't understood is left out, not the rest with it.
fn each<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Vec<Msg>, D::Error> {
    let all = Option::<Vec<Value>>::deserialize(d)?.unwrap_or_default();
    let one = |v| serde_json::from_value(v).inspect_err(|_| log::error!("Signal: a message in the history wasn't understood")).ok();
    Ok(all.into_iter().filter_map(one).collect())
}

/// Something that happened in a chat. People and chats go by an id with what it is behind the
/// @: "…@signal", "…@pni" for somebody known only by their number, "…@group".
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Msg {
    pub chat: String,
    pub from: String,
    /// When it was sent, in milliseconds.
    #[serde(deserialize_with = "ms")]
    pub at: i64,

    // One of these.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub said: Option<Said>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit: Option<Edit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub react: Option<React>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete: Option<Target>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timer: Option<Timer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<Changed>,
    /// "in", "out", "video" (out) or "group".
    #[serde(skip_serializing_if = "String::is_empty")]
    pub call: String,
    pub gone: bool,

    // From the history.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<Reaction>,
    pub edited: bool,
    /// The times it went by after `at`: an edit has one of its own.
    #[serde(skip_serializing_if = "Vec::is_empty", deserialize_with = "all_ms")]
    pub versions: Vec<i64>,
    pub unread: bool,
    /// When its time began to run, if it disappears.
    #[serde(deserialize_with = "ms")]
    pub began: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Said {
    pub text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ranges: Vec<Range>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<File>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote: Option<Quoted>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cards: Vec<Card>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll: Option<Poll>,
    /// To be looked at once, on the phone.
    pub once: bool,
    pub other: bool,
    /// The rest of a long text couldn't be fetched.
    pub cut: bool,
    /// It disappears so many seconds after it's read.
    pub lasts: u32,
    pub version: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Timer {
    pub lasts: u32,
    /// Which change to the chat's setting this is.
    pub version: u32,
}

/// Counted in UTF-16 units. `style`: b, i, s, m or h.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Range {
    pub start: usize,
    pub length: usize,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub style: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub who: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct File {
    /// Where it is and the key to it, for the program to know. Empty when it can't be had.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pointer: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hash: String,
    /// "image", "gif", "video", "audio", "voice", "sticker" or "file".
    pub kind: String,
    #[serde(rename = "type", skip_serializing_if = "String::is_empty")]
    pub mime: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub seconds: u32,
    pub size: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Quoted {
    pub from: String,
    #[serde(deserialize_with = "ms")]
    pub at: i64,
    pub text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ranges: Vec<Range>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub kind: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Card {
    pub name: String,
    pub numbers: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Poll {
    pub question: String,
    pub options: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Target {
    pub from: String,
    #[serde(deserialize_with = "ms")]
    pub at: i64,
    pub admin: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Edit {
    #[serde(deserialize_with = "ms")]
    pub at: i64,
    pub new: Said,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct React {
    pub from: String,
    #[serde(deserialize_with = "ms")]
    pub at: i64,
    pub emoji: String,
    pub remove: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reaction {
    pub from: String,
    pub emoji: String,
    #[serde(deserialize_with = "ms")]
    pub at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Changed {
    pub title: Option<String>,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub lasts: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Group {
    pub id: String,
    pub title: String,
    pub members: Vec<String>,
    pub lasts: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Named {
    pub id: String,
    pub name: Option<String>,
    pub profile: Option<String>,
    pub number: Option<String>,
}

/// A chat out of the phone's history, or a part of one: the newest messages come first.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Past {
    pub chat: String,
    pub group: Option<Group>,
    #[serde(deserialize_with = "each")]
    pub messages: Vec<Msg>,
    pub archived: bool,
    pub unread: bool,
    pub muted_until: u64,
    pub timer: Timer,
    /// No more of this chat follows.
    pub last: bool,
    /// When the last thing in the whole chat happened, as the phone had it.
    #[serde(deserialize_with = "ms")]
    pub newest: i64,
    pub done: u32,
    pub total: u32,
}

/// Something the program says by itself.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Event {
    Hello { protocol: u32 },
    Code { code: String },
    Scanned,
    Failed { why: String },
    Linked { aci: String, pni: Option<String>, #[serde(default)] number: String },
    Connected,
    Disconnected,
    LoggedOut,
    Refused,
    CaughtUp,
    /// How the phone's history is coming: "waiting", "fetching", "none", "unanswered", "failed"
    /// or "done".
    History { state: String },
    Past { past: Past },
    Message { message: Box<Msg> },
    Unreadable { target: Target },
    /// `at`: when, on the phone.
    Read { messages: Vec<Target>, #[serde(default, deserialize_with = "ms")] at: i64 },
    Removed { chat: String, messages: Vec<Target> },
    Cleared { chat: String, messages: Vec<Target>, whole: bool },
    People { people: Vec<Named> },
    Group { group: Group },
    /// Two ids for one person.
    Same { pni: String, aci: String },
    /// Not the program's: it's a chat bridge at the other end, and it isn't connected to Signal.
    /// `words`: why, if it isn't just a moment.
    Bridge { words: Option<String> },
    /// Somebody's safety number has changed.
    NewKeys { who: String, at: i64 },
}

/// What went wrong with something the user wanted, in words.
pub fn words(code: &str) -> &'static str {
    match code {
        "offline" => "PeetMail isn't connected to Signal at the moment.",
        "gone" => "Signal doesn't have this file any more. It may still be on your phone.",
        "challenge" => "Signal wants to be sure that you're a person. Open Signal on your phone and answer what it asks, then try again.",
        "limited" => "Signal says this is too much at once. Wait a while before you try again.",
        "unregistered" => "This person isn't on Signal any more, so it wasn't delivered.",
        "away" => "Your chat bridge isn't connected at the moment.",
        "files" => "That couldn't be passed on by your sync server. Try again.",
        "server" => "Your sync server can't store anything at the moment, so your chat bridge didn't do it.",
        "unkept" => "It was sent, but your chat bridge couldn't save it. Try again to keep it: nobody gets it twice.",
        "linking" => "Your phone is still being linked. Wait a moment, then try again.",
        "unlinked" => "Your chat bridge isn't linked to your phone.",
        "slow" => "Signal didn't answer in time. Check your connection and try again.",
        _ => "Signal didn't take it. Check your connection and try again.",
    }
}

pub const WANTS: Duration = Duration::from_secs(120);

/// The line to the program.
#[derive(Default)]
pub struct Line {
    out: Mutex<Option<mpsc::UnboundedSender<String>>>,
    waiting: Mutex<HashMap<u64, oneshot::Sender<std::result::Result<Value, String>>>>,
    last: AtomicU64,
}

impl Line {
    fn waiting(&self) -> std::sync::MutexGuard<'_, HashMap<u64, oneshot::Sender<std::result::Result<Value, String>>>> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A new program is at the other end, or with None nobody any more.
    pub fn attach(&self, out: Option<mpsc::UnboundedSender<String>>) {
        *self.out.lock().unwrap_or_else(|e| e.into_inner()) = out;
        // Whoever still waits for the one before won't hear any more.
        self.waiting().clear();
    }

    pub fn say(&self, v: &Value) {
        if let Some(out) = self.out.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let _ = out.send(format!("{v}\n"));
        }
    }

    /// The answer to something that was asked.
    pub fn answered(&self, v: &mut Value) {
        let Some(n) = v["re"].as_u64() else { return };
        if let Some(who) = self.waiting().remove(&n) {
            let _ = who.send(match v["error"].as_str() {
                Some(code) => Err(code.into()),
                None => Ok(v["ok"].take()),
            });
        }
    }

    pub async fn ask(&self, op: &str, what: Value, most: Duration) -> Result<Value> {
        self.try_ask(op, what, most).await.map_err(|code| AppError::Other(words(&code).into()))
    }

    /// The same, and what went wrong as the program calls it.
    pub async fn try_ask(&self, op: &str, mut what: Value, most: Duration) -> std::result::Result<Value, String> {
        let n = self.last.fetch_add(1, Ordering::SeqCst) + 1;
        let (tell, answer) = oneshot::channel();
        self.waiting().insert(n, tell);
        what["id"] = n.into();
        what["op"] = op.into();
        self.say(&what);
        let answer = tokio::time::timeout(most, answer).await;
        self.waiting().remove(&n);
        let code = match answer {
            Ok(Ok(Ok(v))) => return Ok(v),
            Ok(Ok(Err(code))) => code,
            Ok(Err(_)) => "offline".into(),
            Err(_) => "slow".into(),
        };
        log::warn!(target: "signal", "{op}: {code}");
        Err(code)
    }

    /// For what the user does: as long as a slow connection may need. The program gives up
    /// first (main.go), so nothing goes out that was said to have failed.
    pub async fn wants(&self, op: &str, what: Value) -> Result<Value> {
        self.ask(op, what, WANTS).await
    }

    /// PeetMail has something that was told, or couldn't keep it.
    pub fn settle(&self, n: u64, kept: bool) {
        self.say(&if kept { json!({ "ack": n }) } else { json!({ "nack": n }) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_answer_reaches_whoever_asked_and_a_lost_program_does_too() {
        let line = std::sync::Arc::new(Line::default());
        let (out, mut heard) = mpsc::unbounded_channel();
        line.attach(Some(out));
        let l = line.clone();
        let asked = tokio::spawn(async move { l.wants("send", json!({ "text": "a\nb" })).await });
        let said = heard.recv().await.unwrap();
        assert_eq!(said.matches('\n').count(), 1, "one line, whatever is in it");
        let v: Value = serde_json::from_str(&said).unwrap();
        assert_eq!((v["op"].as_str(), v["text"].as_str()), (Some("send"), Some("a\nb")));
        line.answered(&mut json!({ "re": 99, "ok": 1 }));
        line.answered(&mut json!({ "re": v["id"], "ok": 7 }));
        assert_eq!(asked.await.unwrap().unwrap(), 7);

        let l = line.clone();
        let refused = tokio::spawn(async move { l.wants("send", json!({})).await });
        let v: Value = serde_json::from_str(&heard.recv().await.unwrap()).unwrap();
        line.answered(&mut json!({ "re": v["id"], "error": "challenge" }));
        assert!(refused.await.unwrap().unwrap_err().to_string().contains("person"));

        let l = line.clone();
        let lost = tokio::spawn(async move { l.wants("send", json!({})).await });
        heard.recv().await.unwrap();
        line.attach(None);
        assert!(lost.await.unwrap().unwrap_err().to_string().contains("isn't connected"));
    }

    #[test]
    fn what_the_program_says_is_understood() {
        // As signal-helper/message_test.go has it.
        let v = r#"{"type":"message","tell":3,"message":{"chat":"ab@group","from":"s@signal","at":5,"said":{"text":"hi","ranges":[{"start":0,"length":2,"style":"b"}],"files":[{"pointer":"egFr","kind":"image","type":"image/jpeg","width":8}],"quote":{"from":"k@signal","at":4,"text":"q"},"lasts":60}}}"#;
        let Event::Message { message } = serde_json::from_str(v).unwrap() else { panic!() };
        let said = message.said.unwrap();
        assert_eq!((said.lasts, said.files[0].mime.as_str(), said.quote.unwrap().at), (60, "image/jpeg", 4));
        let v = r#"{"type":"past","past":{"chat":"s@signal","messages":[{"chat":"s@signal","from":"s@signal","at":7,"gone":true}],"timer":{"lasts":60},"last":true,"mutedUntil":9223372036854775807,"done":1,"total":2}}"#;
        let Event::Past { past } = serde_json::from_str(v).unwrap() else { panic!() };
        assert!(past.last && past.messages[0].gone && past.timer.lasts == 60);
        assert!(serde_json::from_str::<Event>(r#"{"type":"loggedOut"}"#).is_ok());
    }

    #[test]
    fn a_message_made_up_to_go_wrong_doesnt_take_others_along() {
        let v = r#"{"type":"past","past":{"chat":"s@signal","messages":[
            {"chat":"s@signal","from":"s@signal","at":7,"said":{"text":"a","quote":{"from":"k@signal","at":18446744073709551615}}},
            {"chat":"s@signal","from":"s@signal","at":8,"said":{"text":"b","lasts":"soon"}},
            {"chat":"s@signal","from":"s@signal","at":9,"said":{"text":"c"}}]}}"#;
        let Event::Past { past } = serde_json::from_str(v).unwrap() else { panic!() };
        assert_eq!(past.messages.iter().map(|m| m.at).collect::<Vec<_>>(), [7, 9]);
        let quote = past.messages[0].said.as_ref().unwrap().quote.as_ref().unwrap();
        assert!(quote.at > 0 && quote.at.checked_add(i64::from(u32::MAX) * 1000).is_some());
    }
}
