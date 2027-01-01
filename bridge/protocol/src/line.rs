//! One PC's conversation with the bridge. It lasts as long as the app runs.

use crate::chat_keys::ChatKeys;
use crate::keys::{BoxPublic, SignPublic, new_id};
use crate::say::{Command, FromBridge, HOLDS_MS, Op, Said, ToBridge};
use crate::{Error, Result};

/// What came of something the bridge said.
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    /// It's locked. This unlocks it.
    Locked(ToBridge),
    Said(Said),
    /// It has restarted, or this is an old message. Send `ask` to know.
    Ask,
    Nothing,
}

pub struct Line {
    /// What this PC is called.
    name: String,
    asked: String,
    with: Option<With>,
}

struct With {
    record: SignPublic,
    session: BoxPublic,
    /// The number of the last thing it said.
    n: u64,
    /// By how much its clock is ahead of ours.
    ahead: i64,
}

impl Line {
    pub fn new(name: &str) -> Self {
        Self { name: name.into(), asked: new_id(), with: None }
    }

    /// To be sent on connecting, and when `hear` says so.
    pub fn ask(&self) -> ToBridge {
        ToBridge::Ask(self.asked.clone())
    }

    /// `now` is this PC's time in milliseconds, from a clock that only goes forward, also while
    /// it sleeps.
    ///
    /// This can change the keys. Then merge and upload them, as after any change.
    pub fn hear(&mut self, keys: &mut ChatKeys, word: &FromBridge, now: i64) -> Result<Heard> {
        let blob = match word {
            FromBridge::Hello(hello) => return keys.greet(hello).map(|()| Heard::Nothing),
            FromBridge::Locked(notice) => return keys.unlock(notice, &self.name).map(Heard::Locked),
            FromBridge::Said(blob) => blob,
        };
        let (saying, record) = keys.open_said(blob)?;
        let ahead = saying.now.saturating_sub(now);
        match &mut self.with {
            Some(w) if w.session == saying.session => {
                if saying.n <= w.n {
                    return Err(Error::Again);
                }
                (w.record, w.n, w.ahead) = (record, saying.n, ahead);
            }
            _ if saying.asked.as_ref() == Some(&self.asked) => {
                self.with = Some(With { record, session: saying.session, n: saying.n, ahead });
                // Its answer can't be used another time.
                self.asked = new_id();
            }
            _ => return Ok(Heard::Ask),
        }
        keys.settle(&record);
        Ok(Heard::Said(saying.said))
    }

    /// Something for the bridge to do, and its id, which the answer has. `Away` until the bridge
    /// that counts has been heard: after another PC has paired a new one, say, that isn't the one
    /// this was talking to.
    pub fn command(&self, keys: &ChatKeys, op: Op, now: i64) -> Result<(String, ToBridge)> {
        let with = self.with.as_ref().filter(|w| keys.is_current(&w.record)).ok_or(Error::Away)?;
        let c = Command { id: new_id(), until: now.saturating_add(with.ahead).saturating_add(HOLDS_MS), op };
        keys.command(&with.session, &c).map(|sealed| (c.id, sealed))
    }
}
