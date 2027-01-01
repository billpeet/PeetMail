//! How the bridge and the PCs get each other's keys.
//!
//! The user carries a code from a PC to the bridge, and the server never sees it. It has the
//! PCs' public keys, and a secret that shows that the bridge's answer is from whoever has the
//! code. The PC then sends the unlock key as it does after every restart (`unlock`). Until
//! then the bridge has nothing on disk, and one that's stopped in between just starts over.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::bridge::{Boot, Bridge, BridgePublic};
use crate::chat_keys::{ChatKeys, Pairing, PcsPublic};
use crate::envelope::Place;
use crate::keys::{BoxSecret, Key, SignSecret, decode, encode};
use crate::say::Ledger;
use crate::{Error, Result, json};

const START: &str = "peetmail-bridge-";

/// Good for one pairing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Code {
    pub bridge: String,
    /// Gets the bridge in at the server, which changes it for another at once.
    pub token: String,
    pcs: PcsPublic,
    secret: Key,
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{START}{}", encode(&json::write(self)))
    }
}

impl FromStr for Code {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        json::read(&decode(text.trim().strip_prefix(START).ok_or(Error::Garbled)?)?)
    }
}

/// The bridge's answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub keys: BridgePublic,
    mac: String,
}

fn place(bridge: &str, k: &BridgePublic) -> Place {
    Place::new("hello").and(bridge.as_bytes()).and(k.record.bytes()).and(k.inbox.bytes()).and(k.boot.bytes())
}

impl ChatKeys {
    /// Starts pairing, or starts over. Upload the keys before showing the code.
    pub fn pair(&mut self, token: &str) -> Code {
        let secret = Key::generate();
        // A bridge that never got further than hello isn't one to remember.
        if self.pairing.take().is_some_and(|p| p.greeted) {
            self.bridges.remove(0);
        }
        self.pairing = Some(Pairing { secret: secret.clone(), greeted: false });
        self.rev += 1;
        Code { bridge: self.bridge.clone(), token: token.into(), pcs: self.public(), secret }
    }

    /// Takes on the bridge that has the code. It may say hello again while it's still pairing,
    /// with other keys. Upload the keys before unlocking it.
    pub fn greet(&mut self, hello: &Hello) -> Result<()> {
        let pairing = self.pairing.as_mut().ok_or(Error::NotPaired)?;
        pairing.secret.check_mac(place(&self.bridge, &hello.keys).bytes(), &hello.mac)?;
        if std::mem::replace(&mut pairing.greeted, true) {
            self.bridges[0] = hello.keys;
        } else {
            self.bridges.insert(0, hello.keys);
            // It has the keys from the code, which are the new ones, whatever the one before knew.
            self.leave();
        }
        self.rev += 1;
        Ok(())
    }
}

impl Bridge {
    /// Makes the keys of a new bridge. Nothing may go to disk before it has been unlocked.
    pub fn pair(code: &Code) -> (Self, Boot, Hello) {
        let (record, inbox, boot) = (SignSecret::generate(), BoxSecret::generate(), SignSecret::generate());
        let keys = BridgePublic { record: record.public(), inbox: inbox.public(), boot: boot.public() };
        let mac = code.secret.mac(place(&code.bridge, &keys).bytes());
        let bridge = Self { id: code.bridge.clone(), record, inbox, pcs: code.pcs, files: Key::generate(), had: Ledger::default() };
        let boot = Boot { bridge: code.bridge.clone(), key: boot, commands: vec![code.pcs.command] };
        (bridge, boot, Hello { keys, mac })
    }
}
