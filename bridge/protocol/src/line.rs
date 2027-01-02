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
    /// It has just connected: what it hears may be old, until its question is answered.
    unsure: bool,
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
        Self { name: name.into(), asked: new_id(), with: None, unsure: true }
    }

    /// The connection is there again. What's heard now may have been said at any time since the
    /// last one: `ask`, and only what's heard after the answer is believed.
    pub fn reconnected(&mut self) {
        (self.asked, self.unsure) = (new_id(), true);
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
        let answer = saying.asked.as_ref() == Some(&self.asked);
        match &mut self.with {
            Some(w) if w.session == saying.session => {
                if saying.n <= w.n {
                    return Err(Error::Again);
                }
                if self.unsure && !answer {
                    return Ok(Heard::Ask);
                }
                // Something that was held up makes the bridge's clock look slow, never fast.
                (w.record, w.n, w.ahead) = (record, saying.n, w.ahead.max(ahead));
            }
            _ if answer => self.with = Some(With { record, session: saying.session, n: saying.n, ahead }),
            _ => return Ok(Heard::Ask),
        }
        if answer {
            // It can't be used another time.
            (self.asked, self.unsure) = (new_id(), false);
        }
        keys.settle(&record);
        Ok(Heard::Said(saying.said))
    }

    /// For how long the bridge has been running, in milliseconds. None until it has been heard.
    pub fn up_for(&self, now: i64) -> Option<i64> {
        self.with.as_ref().map(|w| now.saturating_add(w.ahead))
    }

    /// Something for the bridge to do, and its id, which the answer has. `Away` until the bridge
    /// that counts has been heard: after another PC has paired a new one, say, that isn't the one
    /// this was talking to.
    pub fn command(&self, keys: &ChatKeys, op: Op, now: i64) -> Result<(String, ToBridge)> {
        let c = self.make(keys, op, now)?;
        self.seal(keys, &c).map(|sealed| (c.id, sealed))
    }

    /// The same in two steps, to keep the command for as long as it isn't answered.
    pub fn make(&self, keys: &ChatKeys, op: Op, now: i64) -> Result<Command> {
        let with = self.there(keys)?;
        Ok(Command { id: new_id(), until: now.saturating_add(with.ahead).saturating_add(HOLDS_MS), op })
    }

    /// Say it again when the keys have changed before there was an answer: the bridge doesn't take
    /// what's signed with the old ones any more, and doesn't do anything twice. Not `Op::Replace`,
    /// which would change them once more.
    pub fn seal(&self, keys: &ChatKeys, c: &Command) -> Result<ToBridge> {
        keys.command(&self.there(keys)?.session, c)
    }

    fn there(&self, keys: &ChatKeys) -> Result<&With> {
        self.with.as_ref().filter(|w| keys.is_current(&w.record)).ok_or(Error::Away)
    }
}
