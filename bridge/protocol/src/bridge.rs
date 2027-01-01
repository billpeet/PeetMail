//! What the bridge itself knows. `Bridge` is its secrets, in a file encrypted with the unlock
//! key. `Boot` is the little it needs before that, in a file that isn't.

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::chat_keys::{NewKeys, PcsPublic};
use crate::envelope::{self, Place};
use crate::keys::{BoxPublic, BoxSecret, Key, KeyId, SignPublic, SignSecret};
use crate::log::{Entry, Log, Record, Writer};
use crate::say::{self, Command, Ledger, Said};
use crate::{Error, Result, json};

/// What the PCs know of the bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgePublic {
    pub record: SignPublic,
    pub inbox: BoxPublic,
    pub boot: SignPublic,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bridge {
    pub(crate) id: String,
    pub(crate) record: SignSecret,
    pub(crate) inbox: BoxSecret,
    pub(crate) pcs: PcsPublic,
    /// Encrypts its other files. It stays the same when the unlock key is replaced, so that
    /// only changes one file.
    pub(crate) files: Key,
    pub(crate) had: Ledger,
}

/// Not encrypted. Whoever has it can ask to be unlocked, if they can reach the server as the
/// bridge does.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Boot {
    pub(crate) bridge: String,
    pub(crate) key: SignSecret,
    /// Who may unlock it. Two while the keys are being replaced.
    pub(crate) commands: Vec<SignPublic>,
}

fn secrets(bridge: &str) -> Place {
    Place::new("bridge secrets").and(bridge.as_bytes())
}

/// Which unlock key a file of secrets needs.
pub(crate) fn needs(saved: &[u8]) -> Result<(KeyId, &[u8])> {
    let (id, rest) = saved.split_first_chunk().ok_or(Error::Garbled)?;
    Ok((KeyId(*id), rest))
}

impl Bridge {
    /// For the disk: the id of the unlock key, then everything encrypted with it.
    pub fn save(&self, unlock: &Key) -> Vec<u8> {
        [&unlock.id().0[..], &envelope::lock(&secrets(&self.id), unlock, &json::write(self))].concat()
    }

    pub fn open(boot: &Boot, unlock: &Key, saved: &[u8]) -> Result<Self> {
        let (id, rest) = needs(saved)?;
        if id != unlock.id() {
            return Err(Error::UnknownKey);
        }
        json::read(&envelope::unlock(&secrets(&boot.bridge), unlock, rest)?)
    }

    /// Encrypts another of its files. `name` is part of it, so they can't be swapped.
    pub fn lock_file(&self, name: &str, data: &[u8]) -> Vec<u8> {
        envelope::lock(&Place::new("bridge file").and(self.id.as_bytes()).and(name.as_bytes()), &self.files, data)
    }

    pub fn unlock_file(&self, name: &str, blob: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        envelope::unlock(&Place::new("bridge file").and(self.id.as_bytes()).and(name.as_bytes()), &self.files, blob)
    }

    /// For `Status`: the log key it encrypts to.
    pub fn log_key(&self) -> KeyId {
        self.pcs.log.id()
    }

    pub fn write(&self, log: &Log, seq: u64, record: &Record) -> Result<Entry> {
        if log.writer != Writer::Bridge {
            return Err(Error::Forged);
        }
        log.seal(seq, record, &self.pcs.log, &self.record)
    }

    /// Whether the bridge wrote this itself. After a crash the server can be ahead of what the
    /// bridge remembers, and that's how it knows that it's right.
    pub fn wrote(&self, log: &Log, entry: &Entry) -> bool {
        log.writer == Writer::Bridge && log.sealed_by(entry, &self.record.public())
    }

    pub fn say(&self, said: &Said) -> Result<String> {
        say::seal_said(&self.id, said, &self.pcs.log, &self.record)
    }

    /// A command to carry out. Save the bridge (`save`) before doing so: if it was stopped half
    /// way, it mustn't take the same one again.
    pub fn take(&mut self, blob: &str, now: i64) -> Result<Command> {
        let c = say::open_command(&self.id, blob, &self.inbox, &self.pcs.command)?;
        self.had.take(&c, now)?;
        Ok(c)
    }

    /// Goes over to new keys. Save in this order, so that it can be unlocked wherever it stops:
    /// what this returns, then the bridge with the new unlock key, then `Boot::settled`.
    pub fn switch(&mut self, boot: &Boot, new: &NewKeys) -> Boot {
        let old = std::mem::replace(&mut self.pcs, new.pcs);
        Boot { commands: vec![new.pcs.command, old.command], ..boot.clone() }
    }
}

impl Boot {
    /// Once the secrets are saved, only the PCs they name may unlock it.
    pub fn settled(&self, bridge: &Bridge) -> Self {
        Self { commands: vec![bridge.pcs.command], ..self.clone() }
    }
}
