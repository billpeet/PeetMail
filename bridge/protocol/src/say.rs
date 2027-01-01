//! What the PCs tell the bridge to do, and what it says to them. None of it is stored.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::envelope::{self, Place};
use crate::keys::{BoxPublic, BoxSecret, KeyId, SignPublic, SignSecret, new_id};
use crate::{Error, Result, json};

/// How long a command holds: as long as the app waits for what the user does.
pub const HOLDS_MS: i64 = 110_000;
/// No command holds for longer than this, so the bridge needn't remember them for ever.
const MOST_MS: i64 = 10 * 60_000;

/// Something for the bridge to do.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Command {
    pub id: String,
    /// Until when it may be done, in milliseconds by the bridge's clock (`Status::now`).
    pub until: i64,
    /// The account it's about, by its log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,
    /// What signal-helper calls it ("send", "edit"…), or one for the bridge itself.
    pub op: String,
    #[serde(default)]
    pub what: Value,
}

impl Command {
    /// `now` is the bridge's time.
    pub fn new(op: &str, log: Option<&str>, what: Value, now: i64) -> Self {
        Self { id: new_id(), until: now + HOLDS_MS, log: log.map(Into::into), op: op.into(), what }
    }
}

/// What the bridge says.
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
    /// The bridge's time, and when it started.
    pub now: i64,
    pub started: i64,
    /// The PC that unlocked it.
    #[serde(default)]
    pub unlocked_by: Option<String>,
    /// Which log key it encrypts to.
    pub log_key: KeyId,
    #[serde(default)]
    pub logs: Vec<Head>,
}

/// How far a log goes. If the server has less than this, it's keeping something back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Head {
    pub id: String,
    pub service: String,
    pub account: String,
    pub seq: u64,
}

fn command(bridge: &str) -> Place {
    Place::new("command").and(bridge.as_bytes())
}

fn said(bridge: &str) -> Place {
    Place::new("said").and(bridge.as_bytes())
}

pub(crate) fn seal_command(bridge: &str, c: &Command, to: &BoxPublic, by: &SignSecret) -> Result<String> {
    envelope::seal(&command(bridge), to, by, &json::write(c))
}

pub(crate) fn open_command(bridge: &str, blob: &str, to: &BoxSecret, by: &SignPublic) -> Result<Command> {
    json::read(&envelope::open(&command(bridge), [to], &[*by], blob)?)
}

pub(crate) fn seal_said(bridge: &str, s: &Said, to: &BoxPublic, by: &SignSecret) -> Result<String> {
    envelope::seal(&said(bridge), to, by, &json::write(s))
}

pub(crate) fn open_said<'k>(bridge: &str, blob: &str, to: impl IntoIterator<Item = &'k BoxSecret>, by: &SignPublic) -> Result<Said> {
    json::read(&envelope::open(&said(bridge), to, &[*by], blob)?)
}

/// The commands the bridge has had, so the server can't play one again. It has to be saved
/// before the command is carried out.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Ledger {
    had: BTreeMap<String, i64>,
    /// The latest time seen. A clock that's put back doesn't make old commands new.
    latest: i64,
}

impl Ledger {
    pub fn take(&mut self, c: &Command, now: i64) -> Result<()> {
        self.latest = self.latest.max(now);
        // One that holds too long is as wrong as one that's over.
        if c.until < self.latest || c.until > self.latest.saturating_add(MOST_MS) {
            return Err(Error::Late);
        }
        let latest = self.latest;
        self.had.retain(|_, until| *until >= latest);
        if self.had.contains_key(&c.id) {
            return Err(Error::Again);
        }
        self.had.insert(c.id.clone(), c.until);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_done_once_and_in_time() {
        let mut had = Ledger::default();
        let c = Command::new("send", None, Value::Null, 1_000);
        assert_eq!(had.take(&c, 1_000), Ok(()));
        assert_eq!(had.take(&c, 2_000), Err(Error::Again));
        // Also after a restart.
        let mut had: Ledger = serde_json::from_str(&serde_json::to_string(&had).unwrap()).unwrap();
        assert_eq!(had.take(&c, c.until), Err(Error::Again));
        assert_eq!(had.take(&c, c.until + 1), Err(Error::Late));
        // And when the clock is put back.
        assert_eq!(had.take(&c, 1_000), Err(Error::Late));
        assert!(had.had.len() <= 1, "what's over is forgotten");

        let far = Command { until: 1_000 + 2 * MOST_MS, ..Command::new("send", None, Value::Null, 0) };
        assert_eq!(Ledger::default().take(&far, 1_000), Err(Error::Late));
    }
}
