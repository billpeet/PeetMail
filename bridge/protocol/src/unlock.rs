//! How a bridge that has (re)started gets the key to its own files from one of the PCs.
//!
//! It makes a key pair in memory for this occasion, so what the PC sends is of no use to
//! whoever finds the bridge's disk later, even if they kept what went over the line.

use serde::{Deserialize, Serialize};

use crate::bridge::{Boot, needs};
use crate::chat_keys::ChatKeys;
use crate::envelope::{self, Place};
use crate::keys::{BoxPublic, BoxSecret, Key, KeyId, decode, encode};
use crate::{Error, Result, json};

/// "I'm locked."
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notice {
    session: BoxPublic,
    /// When it started, in milliseconds.
    pub started: i64,
    /// Which key its files need. None when it's new and has none.
    needs: Option<KeyId>,
    signature: String,
}

/// A bridge waiting to be unlocked.
pub struct Locked {
    boot: Boot,
    session: BoxSecret,
    pub notice: Notice,
}

#[derive(Serialize, Deserialize)]
struct Unlock {
    key: Key,
}

fn locked(bridge: &str, session: &BoxPublic, started: i64, needs: Option<KeyId>) -> Place {
    let place = Place::new("locked").and(bridge.as_bytes()).and(session.bytes()).number(started.cast_unsigned());
    match needs {
        Some(id) => place.and(&id.0),
        None => place,
    }
}

fn unlock(bridge: &str, session: &BoxPublic) -> Place {
    Place::new("unlock").and(bridge.as_bytes()).and(session.bytes())
}

impl Locked {
    /// `saved` is what `Bridge::save` made, if there is any.
    pub fn new(boot: &Boot, saved: Option<&[u8]>, now: i64) -> Result<Self> {
        let needs = saved.map(needs).transpose()?.map(|(id, _)| id);
        let session = BoxSecret::generate();
        let public = session.public();
        let signature = encode(&boot.key.sign(locked(&boot.bridge, &public, now, needs).bytes()));
        Ok(Self { boot: boot.clone(), session, notice: Notice { session: public, started: now, needs, signature } })
    }

    /// The unlock key, if it's from one of the PCs. `Bridge::open` says whether it's the right one.
    pub fn open(&self, blob: &str) -> Result<Key> {
        let text = envelope::open(&unlock(&self.boot.bridge, &self.notice.session), [&self.session], &self.boot.commands, blob)?;
        json::read(&text).map(|Unlock { key }| key)
    }
}

impl ChatKeys {
    /// Answers a bridge that's locked, if it's ours. `UnknownKey` means that another PC has
    /// replaced the keys: get them from the server again.
    pub fn unlock(&self, notice: &Notice) -> Result<String> {
        let place = locked(&self.bridge, &notice.session, notice.started, notice.needs);
        self.now()?.boot.check(place.bytes(), &decode(&notice.signature)?)?;
        // It's signed with the key that goes with the one that's needed. The bridge may have gone
        // over to the new ones and restarted before anybody heard.
        let now = (&self.unlock, &self.command);
        let all = [Some(now), self.leaving.as_ref().map(|l| (&l.unlock, &l.command))];
        let (key, by) = all.into_iter().flatten().find(|(k, _)| notice.needs.is_none_or(|id| id == k.id())).ok_or(Error::UnknownKey)?;
        envelope::seal(&unlock(&self.bridge, &notice.session), &notice.session, by, &json::write(&Unlock { key: key.clone() }))
    }
}
