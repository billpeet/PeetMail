//! What the PCs and the bridge say to each other. The sync server passes it on and keeps none
//! of it.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::envelope::Place;
use crate::keys::{BoxPublic, Key, KeyId, SignPublic, Token};
use crate::log::LogId;
use crate::Result;

/// How long a command holds: a little less than the app waits for it. What the user was told
/// has failed mustn't still go out.
pub const HOLDS_MS: i64 = 110_000;

/// What goes to the bridge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToBridge {
    /// "How are you?" The answer has this in it, so it can't be an old one.
    Ask(String),
    Unlock(String),
    Command(String),
}

/// What comes from it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FromBridge {
    Hello(Hello),
    Locked(Notice),
    Said(String),
}

/// The PCs' half of a set of keys, and a secret to answer with. Good for one set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Code {
    pub bridge: String,
    /// Gets the bridge in at the server. Not in one that goes to a bridge that's in already.
    pub token: Option<Token>,
    pub(crate) pcs: PcsPublic,
    pub(crate) secret: Key,
}

/// The bridge's half. Nothing in it is secret, so the bridge says it as often as it likes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    /// Which set it's for: the id of its log key.
    pub(crate) set: KeyId,
    pub(crate) keys: BridgePublic,
    /// Shows that it has the secret of this set's code.
    pub(crate) mac: String,
}

/// What the bridge needs to know of the PCs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcsPublic {
    /// Everything for the PCs is encrypted to this.
    pub(crate) log: BoxPublic,
    pub(crate) command: SignPublic,
}

/// What the PCs need to know of the bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct BridgePublic {
    pub(crate) record: SignPublic,
    pub(crate) boot: SignPublic,
}

/// "I'm locked."
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notice {
    /// The id of its boot key.
    pub(crate) by: KeyId,
    pub(crate) session: BoxPublic,
    /// Which key its file needs. None when it's new and has no file.
    pub(crate) needs: Option<KeyId>,
    /// The newest version it knows. A PC can only tell it to be updated while it's locked by this.
    pub protocol: u32,
    pub(crate) signature: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Unlock {
    pub key: Key,
    /// What the PC is called, to show on the others.
    pub by: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Command {
    pub id: String,
    /// Until when it may be done, by the bridge's clock (`Saying::now`).
    pub(crate) until: i64,
    pub op: Op,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Op {
    /// For the service, in its own words: signal-helper's "send", "edit" and so on.
    Service { log: LogId, op: String, what: Value },
    /// Link a phone. `stop`: or give that up, as long as the phone hasn't said yes.
    Link {
        service: String,
        #[serde(default)]
        stop: bool,
    },
    /// Go over to another set of keys: `Running::renew`.
    Replace(NewKeys),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewKeys {
    pub(crate) code: Code,
    /// A bridge that's running needs no unlocking, so it gets the key along with it.
    pub(crate) unlock: Key,
}

impl NewKeys {
    /// Which set they are.
    pub fn set(&self) -> KeyId {
        self.code.set()
    }
}

/// Something the bridge says, and when.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Saying {
    /// Commands are encrypted to this. The bridge makes another each time it starts.
    pub session: BoxPublic,
    /// Goes up with everything it says.
    pub n: u64,
    /// Milliseconds since it started.
    pub now: i64,
    /// Whose question this is the answer to.
    pub asked: Option<String>,
    pub said: Said,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Said {
    Answer { to: String, result: std::result::Result<Value, String> },
    Status(Status),
    /// Something that's only worth knowing now: how linking goes. `about` is the command that
    /// began it.
    Live { about: String, event: Value },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub protocol: u32,
    pub version: String,
    /// The PC that unlocked it.
    #[serde(default)]
    pub unlocked_by: Option<String>,
    #[serde(default)]
    pub logs: Vec<Head>,
}

/// How far a log goes. If the server has less than this, it's keeping something back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Head {
    pub log: LogId,
    pub service: String,
    pub account: String,
    /// The last one the server has said it has.
    pub seq: u64,
    /// How the account is doing, as the service says it: signal-helper's "connected", "history"
    /// and so on.
    #[serde(default)]
    pub now: Vec<Value>,
}

pub(crate) fn command(bridge: &str) -> Place {
    Place::new("command").and(bridge.as_bytes())
}

pub(crate) fn said(bridge: &str) -> Place {
    Place::new("said").and(bridge.as_bytes())
}

fn greeting(bridge: &str, set: &KeyId, k: &BridgePublic) -> Place {
    Place::new("hello").and(bridge.as_bytes()).and(&set.0).and(k.record.bytes()).and(k.boot.bytes())
}

impl Hello {
    /// `secret` is that of the set's code.
    pub(crate) fn new(bridge: &str, set: KeyId, keys: BridgePublic, secret: &Key) -> Self {
        Self { set, keys, mac: secret.mac(greeting(bridge, &set, &keys).bytes()) }
    }

    pub(crate) fn check(&self, bridge: &str, secret: &Key) -> Result<()> {
        secret.check_mac(greeting(bridge, &self.set, &self.keys).bytes(), &self.mac)
    }
}

impl Code {
    /// The set it's for: `ChatKeys::stands` says whether it's still any good.
    pub fn set(&self) -> KeyId {
        self.pcs.log.id()
    }
}

impl Command {
    /// Whether it may still be done. Ask again right before doing it, if it had to wait.
    pub fn holds(&self, now: i64) -> bool {
        now <= self.until
    }

    /// For how long it still holds. None when it doesn't.
    pub fn left(&self, now: i64) -> Option<std::time::Duration> {
        u64::try_from(self.until.saturating_sub(now)).ok().filter(|left| *left > 0).map(std::time::Duration::from_millis)
    }
}

pub(crate) fn locked(bridge: &str, session: &BoxPublic, needs: Option<KeyId>, protocol: u32) -> Place {
    let place = Place::new("locked").and(bridge.as_bytes()).and(session.bytes()).number(protocol.into());
    match needs {
        Some(id) => place.and(&id.0),
        None => place,
    }
}

pub(crate) fn unlock(bridge: &str, session: &BoxPublic) -> Place {
    Place::new("unlock").and(bridge.as_bytes()).and(session.bytes())
}
