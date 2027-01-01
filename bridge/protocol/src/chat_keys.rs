//! Everything the PCs know about a bridge. All of them have the same. It's kept on the sync
//! server, encrypted with a key that comes from the sync account's master key, so a new PC
//! needs nothing but the passphrase.
//!
//! **Replacing the keys** (`replace`) takes a few steps, and can stop after any of them:
//!
//! 1. A PC makes new keys and uploads the result. It still has the old ones in it (`leaving`).
//! 2. It sends the bridge the new ones (`new_keys`), in a command signed with the old key.
//! 3. The bridge says in its status that it encrypts to the new log key. Then the old ones are
//!    let go of (`settle`), except what's needed to read older records.
//!
//! Uploading comes first: the bridge must never encrypt to a key that could still get lost.

use serde::{Deserialize, Serialize};

use crate::bridge::BridgePublic;
use crate::envelope::{self, Place};
use crate::keys::{BoxPublic, BoxSecret, Key, SignPublic, SignSecret, decode, encode};
use crate::log::{Entry, Log, Read, Record, Writer};
use crate::say::{self, Command, Said, Status};
use crate::{Error, Result, json};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatKeys {
    /// The bridge, as the server calls it.
    pub bridge: String,
    /// Goes up with every change, so the server can't pass off an older copy as the latest.
    pub rev: u64,
    /// The newest first. Older ones are for older records.
    log: Vec<BoxSecret>,
    pub(crate) command: SignSecret,
    /// What was signed with command keys from before: removals, and logs PCs wrote.
    #[serde(default)]
    past_commands: Vec<SignPublic>,
    pub(crate) unlock: Key,
    #[serde(default)]
    pub(crate) leaving: Option<Leaving>,
    /// The newest first. An older one is the same bridge before its disk was lost.
    #[serde(default)]
    pub(crate) bridges: Vec<BridgePublic>,
    #[serde(default)]
    pub(crate) pairing: Option<Pairing>,
}

/// The keys the bridge goes by until it has heard of the new ones.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Leaving {
    pub(crate) command: SignSecret,
    pub(crate) unlock: Key,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Pairing {
    pub(crate) secret: Key,
    /// The first of `bridges` is from this pairing.
    pub(crate) greeted: bool,
}

/// What the bridge needs to know of the PCs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcsPublic {
    pub log: BoxPublic,
    pub command: SignPublic,
}

/// What a bridge is told when the keys are replaced: `what` of a "keys" command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewKeys {
    pub pcs: PcsPublic,
    pub unlock: Key,
}

fn place(bridge: &str) -> Place {
    Place::new("chat keys").and(bridge.as_bytes())
}

impl ChatKeys {
    pub fn generate(bridge: &str) -> Self {
        Self {
            bridge: bridge.into(),
            rev: 1,
            log: vec![BoxSecret::generate()],
            command: SignSecret::generate(),
            past_commands: vec![],
            unlock: Key::generate(),
            leaving: None,
            bridges: vec![],
            pairing: None,
        }
    }

    /// For the server to keep. `with` comes from the sync account's master key.
    pub fn wrap(&self, with: &Key) -> String {
        encode(&envelope::lock(&place(&self.bridge), with, &json::write(self)))
    }

    pub fn unwrap(bridge: &str, with: &Key, blob: &str) -> Result<Self> {
        let keys: Self = json::read(&envelope::unlock(&place(bridge), with, &decode(blob)?)?)?;
        if keys.bridge == bridge && !keys.log.is_empty() { Ok(keys) } else { Err(Error::Garbled) }
    }

    pub fn public(&self) -> PcsPublic {
        PcsPublic { log: self.log[0].public(), command: self.command.public() }
    }

    pub(crate) fn now(&self) -> Result<&BridgePublic> {
        self.bridges.first().ok_or(Error::NotPaired)
    }

    /// The key the bridge takes commands by.
    fn signer(&self) -> &SignSecret {
        self.leaving.as_ref().map_or(&self.command, |l| &l.command)
    }

    pub fn command(&self, c: &Command) -> Result<String> {
        say::seal_command(&self.bridge, c, &self.now()?.inbox, self.signer())
    }

    /// Something the bridge said. `UnknownKey` means that another PC has replaced the keys:
    /// get them from the server again.
    pub fn hear(&self, blob: &str) -> Result<Said> {
        say::open_said(&self.bridge, blob, &self.log, &self.now()?.record)
    }

    fn commands(&self) -> Vec<SignPublic> {
        let leaving = self.leaving.as_ref().map(|l| l.command.public());
        [self.command.public()].into_iter().chain(leaving).chain(self.past_commands.iter().copied()).collect()
    }

    /// Reads the record of `log` that should be number `next`. After a `Missing`, go on from
    /// the entry's own number. `UnknownKey`: as for `hear`.
    pub fn read(&self, log: &Log, next: u64, entry: &Entry) -> Result<Read> {
        let pcs = self.commands();
        let writers = match log.writer {
            Writer::Bridge => self.bridges.iter().map(|b| b.record).collect(),
            Writer::Pc => pcs.clone(),
        };
        log.read(next, entry, &self.log, &writers, &pcs)
    }

    /// Adds to a log of this PC's own.
    pub fn write(&self, log: &Log, seq: u64, record: &Record) -> Result<Entry> {
        if log.writer != Writer::Pc {
            return Err(Error::Forged);
        }
        log.seal(seq, record, &self.log[0].public(), &self.command)
    }

    /// Takes the place of a record whose message is gone.
    pub fn remove(&self, log: &Log, seq: u64) -> Entry {
        log.remove(seq, &self.command)
    }

    /// Makes new keys. Upload the result, then send `new_keys`. Does nothing if that's already
    /// under way. Not while pairing: the code has the keys in it.
    pub fn replace(&mut self) -> Result<()> {
        self.now()?;
        if self.pairing.is_some() {
            return Err(Error::NotPaired);
        }
        if self.leaving.is_some() {
            return Ok(());
        }
        self.log.insert(0, BoxSecret::generate());
        let command = std::mem::replace(&mut self.command, SignSecret::generate());
        let unlock = std::mem::replace(&mut self.unlock, Key::generate());
        self.leaving = Some(Leaving { command, unlock });
        self.rev += 1;
        Ok(())
    }

    /// What the bridge has yet to hear of.
    pub fn new_keys(&self) -> Option<NewKeys> {
        self.leaving.as_ref().map(|_| NewKeys { pcs: self.public(), unlock: self.unlock.clone() })
    }

    /// Only what shows who signed something stays of the keys the bridge went by. False when
    /// there are none.
    pub(crate) fn leave(&mut self) -> bool {
        let old = self.leaving.take();
        self.past_commands.splice(0..0, old.iter().map(|l| l.command.public()));
        old.is_some()
    }

    /// Lets go of what the bridge no longer needs. True when that changed something, and it
    /// has to be uploaded.
    pub fn settle(&mut self, status: &Status) -> bool {
        // A bridge that has its keys can say so, which ends the pairing.
        let paired = self.pairing.take_if(|p| p.greeted).is_some();
        let left = status.log_key == self.public().log.id() && self.leave();
        let changed = paired || left;
        self.rev += u64::from(changed);
        changed
    }
}
