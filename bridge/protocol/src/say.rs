//! What the PCs and the bridge say to each other. The sync server passes it on and keeps none
//! of it.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::envelope::Place;
use crate::keys::{BoxPublic, Key, KeyId, SignPublic, Token};
use crate::log::LogId;
use crate::{Error, Result};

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
    pub(crate) bridge: Known,
    /// Shows that it has the secret of this set's code, and of the one it was paired with.
    pub(crate) mac: String,
}

/// A bridge, and which set of keys it's on. Only the bridge can count those: PCs that haven't
/// heard of each other's would give two the same number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Known {
    pub keys: BridgePublic,
    /// The set it was paired with.
    pub paired: KeyId,
    /// How many sets it has had since, with this one.
    pub n: u64,
}

/// What the bridge needs to know of the PCs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcsPublic {
    /// Everything for the PCs is encrypted to this.
    pub(crate) log: BoxPublic,
    pub(crate) command: SignPublic,
}

/// What the PCs need to know of the bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
    pub(crate) signature: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Unlock {
    pub key: Key,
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
    /// Link a phone.
    Link { service: String },
    /// Go over to another set of keys: `Running::renew`.
    Replace(NewKeys),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewKeys {
    pub(crate) code: Code,
    /// A bridge that's running needs no unlocking, so it gets the key along with it.
    pub(crate) unlock: Key,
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
    /// Something that's only worth knowing now: the code to scan, or that the connection is
    /// gone. `about` is a log, or the command that began the linking.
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
    pub seq: u64,
}

pub(crate) fn command(bridge: &str) -> Place {
    Place::new("command").and(bridge.as_bytes())
}

pub(crate) fn said(bridge: &str) -> Place {
    Place::new("said").and(bridge.as_bytes())
}

/// `paired` is the secret of the code it was paired with, and `code` that of this set's.
pub(crate) fn hello(bridge: &str, set: &KeyId, k: &Known, paired: &Key, code: &Key) -> Hello {
    let place = Place::new("hello").and(bridge.as_bytes()).and(&set.0).and(k.keys.record.bytes()).and(k.keys.boot.bytes()).and(&k.paired.0).number(k.n);
    let one = code.mac(place.bytes());
    Hello { set: *set, bridge: *k, mac: paired.mac(place.and(one.as_bytes()).bytes()) }
}

impl Hello {
    /// `paired` and `code` as above.
    pub(crate) fn check(&self, bridge: &str, paired: &Key, code: &Key) -> Result<()> {
        let right = hello(bridge, &self.set, &self.bridge, paired, code).mac;
        // Under a key made for the occasion, how far they agree can't be told from how long it takes.
        let blind = Key::generate();
        if blind.mac(right.as_bytes()) == blind.mac(self.mac.as_bytes()) { Ok(()) } else { Err(Error::Forged) }
    }
}

pub(crate) fn locked(bridge: &str, session: &BoxPublic, needs: Option<KeyId>) -> Place {
    let place = Place::new("locked").and(bridge.as_bytes()).and(session.bytes());
    match needs {
        Some(id) => place.and(&id.0),
        None => place,
    }
}

pub(crate) fn unlock(bridge: &str, session: &BoxPublic) -> Place {
    Place::new("unlock").and(bridge.as_bytes()).and(session.bytes())
}
