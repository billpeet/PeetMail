//! One PC's conversation with the bridge. It lasts as long as the app runs.

use crate::chat_keys::ChatKeys;
use crate::keys::{BoxPublic, new_id};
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
    asked: String,
    with: Option<With>,
}

struct With {
    session: BoxPublic,
    /// The number of the last thing it said.
    n: u64,
    /// By how much its clock is ahead of ours.
    ahead: i64,
}

impl Default for Line {
    fn default() -> Self {
        Self { asked: new_id(), with: None }
    }
}

impl Line {
    /// To be sent on connecting, and when `hear` says so.
    pub fn ask(&self) -> ToBridge {
        ToBridge::Ask(self.asked.clone())
    }

    /// `now` is this PC's time in milliseconds, from a clock that only goes forward.
    ///
    /// This can change the keys. Then merge and upload them, as after any change.
    pub fn hear(&mut self, keys: &mut ChatKeys, word: &FromBridge, now: i64) -> Result<Heard> {
        let blob = match word {
            FromBridge::Hello(hello) => return keys.greet(hello).map(|()| Heard::Nothing),
            FromBridge::Locked(notice) => return keys.unlock(notice).map(Heard::Locked),
            FromBridge::Said(blob) => blob,
        };
        let (saying, record) = keys.open_said(blob)?;
        let ahead = saying.now.saturating_sub(now);
        match &mut self.with {
            Some(w) if w.session == saying.session => {
                if saying.n <= w.n {
                    return Err(Error::Again);
                }
                (w.n, w.ahead) = (saying.n, ahead);
            }
            _ if saying.asked.as_ref() == Some(&self.asked) => {
                self.with = Some(With { session: saying.session, n: saying.n, ahead });
                // Its answer can't be used another time.
                self.asked = new_id();
            }
            _ => return Ok(Heard::Ask),
        }
        keys.settle(&record);
        Ok(Heard::Said(saying.said))
    }

    /// Something for the bridge to do, and its id, which the answer has.
    pub fn command(&self, keys: &ChatKeys, op: Op, now: i64) -> Result<(String, ToBridge)> {
        let with = self.with.as_ref().ok_or(Error::Away)?;
        let c = Command { id: new_id(), until: now.saturating_add(with.ahead).saturating_add(HOLDS_MS), op };
        keys.command(&with.session, &c).map(|sealed| (c.id, sealed))
    }
}
