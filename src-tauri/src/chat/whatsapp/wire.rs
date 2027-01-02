//! What goes to WhatsApp, in words for the user when it doesn't get there: over the connection
//! this PC has itself (bridge/whatsapp/src/line.rs, which says what PeetMail does there and what
//! it never does), or by way of the chat bridge, which has the same one.

use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use peetmail_whatsapp::device::Device;
use peetmail_whatsapp::line::{self, code};
use peetmail_whatsapp::say::{Got, Group, Jpeg, Op, Target, Uploaded, Wanted};
use serde_json::Value;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::chat::signal::wire::{Line as Pipe, WANTS};
use crate::error::{AppError, Result};

/// The most a file in a message may weigh, on its way here.
const MAX_FILE: u64 = 200 * 1024 * 1024;

#[derive(Clone)]
pub enum Wire {
    /// This PC is a linked device itself.
    Phone(Arc<Device>),
    Bridge(Arc<Pipe>),
}

/// What went wrong, in words. `what` was being done.
pub fn words(code: &str, what: &str) -> String {
    match code {
        code::UNCONFIRMED => "WhatsApp didn't confirm it. It may have gone all the same: look on your phone. Trying again won't show it twice.",
        code::STRANGERS => "WhatsApp doesn't let you write to this person at the moment. It limits messages to people who haven't written to you. Wait a day or so before you try again.",
        code::LATER => "WhatsApp didn't take it. Wait a while before you try again.",
        code::REFUSED => "WhatsApp refused it, so it wasn't delivered.",
        code::TOO_BIG => "That file is too big for PeetMail. Open it on your phone.",
        code::OFFLINE => "PeetMail isn't connected to WhatsApp at the moment.",
        // The chat bridge's own.
        "away" => "Your chat bridge isn't connected at the moment.",
        "files" => "That couldn't be passed on by your sync server. Try again.",
        "server" => "Your sync server can't store anything at the moment, so your chat bridge didn't do it.",
        "unkept" => "It was sent, but your chat bridge couldn't save it. Try again to keep it: nobody gets it twice.",
        "unlinked" => "Your chat bridge isn't linked to your phone.",
        "slow" => "WhatsApp didn't answer in time. Check your connection and try again.",
        _ => return format!("WhatsApp didn't take it: {what} failed. Check your connection and try again."),
    }
    .into()
}

fn said<T>(what: &str, got: line::Result<T>) -> Result<T> {
    got.map_err(|code| AppError::Other(words(&code, what)))
}

/// Has the chat bridge do it.
async fn ask(pipe: &Pipe, op: &Op) -> line::Result<Value> {
    let Ok(Value::Object(mut v)) = serde_json::to_value(op) else { return Err(code::FAILED.into()) };
    let Some(Value::String(name)) = v.remove("op") else { return Err(code::FAILED.into()) };
    pipe.try_ask(&name, v.into(), WANTS).await
}

async fn got(pipe: &Pipe, op: Op) -> line::Result<Got> {
    let v = ask(pipe, &op).await?;
    if v.is_null() { Ok(Got::default()) } else { serde_json::from_value(v).map_err(|_| code::FAILED.into()) }
}

/// The same on either way: with the line, or as an operation for the chat bridge.
macro_rules! either {
    ($self:expr, $what:expr, |$l:ident| $here:expr, $op:expr, |$g:ident| $there:expr) => {
        said(
            $what,
            match $self {
                Self::Phone(d) => match d.line() {
                    Some($l) => $here.await,
                    None => Err(code::OFFLINE.into()),
                },
                Self::Bridge(p) => got(p, $op).await.map(|$g| $there),
            },
        )
    };
}

impl Wire {
    /// Sends a message. Returns when WhatsApp took it, in seconds.
    pub async fn send(&self, chat: &str, id: &str, message: wa::Message, vanish: u32) -> Result<Option<i64>> {
        either!(self, "sending", |l| l.send(chat, id, message, vanish), Op::Send { chat: chat.into(), message_id: id.into(), message, vanish }, |g| g.at)
    }

    /// Returns when WhatsApp took it, in seconds.
    pub async fn react(&self, t: &Target, emoji: &str) -> Result<Option<i64>> {
        either!(self, "reacting", |l| l.react(t, emoji), Op::React { target: t.clone(), emoji: emoji.into() }, |g| g.at)
    }

    pub async fn edit(&self, t: &Target, message: wa::Message) -> Result<()> {
        either!(self, "editing", |l| l.edit(t, message), Op::Edit { target: t.clone(), message }, |_g| ())
    }

    pub async fn revoke(&self, t: &Target) -> Result<()> {
        either!(self, "deleting", |l| l.revoke(t), Op::Delete { target: t.clone() }, |_g| ())
    }

    /// Read receipts, unless the user has those turned off in WhatsApp.
    pub async fn read(&self, chat: &str, author: &str, ids: &[String]) -> Result<()> {
        either!(self, "marking as read", |l| l.read(chat, author, ids), Op::Read { chat: chat.into(), author: author.into(), messages: ids.to_vec() }, |_g| ())
    }

    /// Shows a chat as read or unread on the user's other devices. Nobody else hears of it.
    pub async fn flag(&self, chat: &str, unread: bool) -> Result<()> {
        either!(self, "marking", |l| l.flag(chat, unread), Op::Flag { chat: chat.into(), unread }, |_g| ())
    }

    /// Whether a group goes by ids that hide people's numbers; None when that isn't known.
    pub async fn hides(&self, chat: &str) -> Result<Option<bool>> {
        if !chat.ends_with("@g.us") {
            return Ok(None);
        }
        either!(self, "looking up a group", |l| l.hides(chat), Op::Hides { chat: chat.into() }, |g| g.hides)
    }

    pub async fn group(&self, id: &str) -> Result<Group> {
        let found = either!(self, "looking up a group", |l| async { l.group(id).await.map(Some) }, Op::Group { chat: id.into() }, |g| g.group)?;
        found.ok_or_else(|| AppError::Other("that group isn't known".into()))
    }

    /// Whether somebody with this number is on WhatsApp, and the id they go by.
    pub async fn look_up(&self, number: &str) -> Result<Option<String>> {
        either!(self, "looking up the number", |l| l.look_up(number), Op::LookUp { number: number.into() }, |g| g.id)
    }

    /// The file in a message; None when WhatsApp doesn't have it any more.
    pub async fn download(&self, m: &wa::Message, id: &str) -> Result<Option<Vec<u8>>> {
        let pipe = match self {
            Self::Phone(d) => return said("downloading", match d.line() {
                Some(l) => l.download(m, id, MAX_FILE).await,
                None => Err(code::OFFLINE.into()),
            }),
            Self::Bridge(p) => p,
        };
        match ask(pipe, &Op::Download { file: Wanted { message: m.clone(), id: id.into() } }).await {
            Ok(v) => Ok(Some(STANDARD.decode(v["data"].as_str().unwrap_or_default()).map_err(|_| AppError::Other("That file came through damaged. Try again.".into()))?)),
            Err(code) if code == code::GONE => Ok(None),
            Err(code) => said("downloading", Err(code)),
        }
    }

    pub async fn upload(&self, jpeg: Vec<u8>) -> Result<Uploaded> {
        let up = either!(self, "sending the picture", |l| async { l.upload(jpeg).await.map(Some) }, Op::Upload { images: vec![Jpeg { data: jpeg }] }, |g| g.uploaded)?;
        up.ok_or_else(|| AppError::Other(words(code::FAILED, "sending the picture")))
    }

    /// Takes this device, or the chat bridge's, off the phone's list. False when WhatsApp didn't
    /// confirm it.
    pub async fn unlink(&self) -> bool {
        match self {
            Self::Phone(d) => match d.line() {
                Some(l) => l.unlink().await,
                None => false,
            },
            Self::Bridge(p) => ask(p, &Op::Unlink).await.is_ok(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peetmail_whatsapp::built;
    use serde_json::json;
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn what_goes_by_way_of_the_bridge_is_what_its_helper_understands() {
        let pipe = Arc::new(Pipe::default());
        let (out, mut heard) = mpsc::unbounded_channel();
        pipe.attach(Some(out));
        let wire = Wire::Bridge(pipe.clone());
        let hi = built!(wa::Message { conversation: Some("hi".into()) });
        let w = wire.clone();
        let m = hi.clone();
        let sent = tokio::spawn(async move { w.send("c@g.us", "A", m, 60).await });
        let v: Value = serde_json::from_str(&heard.recv().await.unwrap()).unwrap();
        assert_eq!((&v["messageId"], v["id"].is_u64()), (&json!("A"), true), "the request has an id of its own");
        assert_eq!(serde_json::from_value::<Op>(v.clone()).unwrap(), Op::Send { chat: "c@g.us".into(), message_id: "A".into(), message: hi, vanish: 60 });
        // The bridge has taken the event out.
        pipe.answered(&mut json!({ "re": v["id"], "ok": { "at": 7, "event": null } }));
        assert_eq!(sent.await.unwrap().unwrap(), Some(7));

        let w = wire.clone();
        let refused = tokio::spawn(async move { w.flag("c", true).await });
        let v: Value = serde_json::from_str(&heard.recv().await.unwrap()).unwrap();
        pipe.answered(&mut json!({ "re": v["id"], "error": "strangers" }));
        assert!(refused.await.unwrap().unwrap_err().to_string().contains("haven't written to you"));

        let w = wire.clone();
        let gone = tokio::spawn(async move { w.download(&wa::Message::default(), "A").await });
        let v: Value = serde_json::from_str(&heard.recv().await.unwrap()).unwrap();
        pipe.answered(&mut json!({ "re": v["id"], "error": "gone" }));
        assert_eq!(gone.await.unwrap().unwrap(), None);
    }

    #[test]
    fn what_went_wrong_is_said_in_words() {
        assert!(words("unconfirmed", "sending").contains("didn't confirm"));
        assert!(words("failed", "editing").contains("editing failed"));
        assert!(words("away", "sending").contains("chat bridge"));
    }
}
