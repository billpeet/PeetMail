//! An account the bridge is linked to, and its log.

use std::time::{Duration, Instant};

use peetmail_bridge_protocol::log::{End, Event, LogId, Tail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::helper::Helper;
use crate::service::{Service, Told};

/// How long the program has to run for its next stop to count as the first.
const LONG_ENOUGH: Duration = Duration::from_secs(300);
const LONGEST_WAIT: Duration = Duration::from_secs(600);

/// Why it isn't connected, and won't be until the user does something.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Stopped {
    /// The phone let go of it.
    LoggedOut,
    Refused,
    /// The server has more of its log than this: the bridge's own files are an older copy.
    OldCopy,
}

/// The helper's file for it, and the key to that.
#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    pub n: u64,
    pub key: String,
}

/// What's kept of it, in the row `account:<n>`.
#[derive(Clone, Serialize, Deserialize)]
pub struct Kept {
    pub service: Service,
    /// As it's called in the app's store: "signal:<id>".
    pub account: String,
    /// The account's own id.
    pub me: String,
    /// What the helper said when it was linked, for PCs that weren't there.
    pub linked: Value,
    pub tail: Tail,
    /// What's waiting in the tail, as it was before it was encrypted for the PCs: if the server
    /// turns out to have lost something, it has to be written again after that.
    pub waiting: Vec<Event>,
    /// Those, until they're written again.
    pub again: Vec<Event>,
    /// Where the log before this one ended.
    pub after: Option<End>,
    /// Logs from before, for what hasn't arrived from them yet.
    pub ended: Vec<Tail>,
    pub session: Option<Session>,
    pub stopped: Option<Stopped>,
    /// What the helper said of that, if there's more to it than that.
    #[serde(default)]
    pub why: Option<Value>,
}

pub struct Account {
    pub n: u64,
    pub kept: Kept,
    pub told: Told,
    pub helper: Option<Helper>,
    /// The number of the helper's run.
    pub run: u64,
    pub began: Instant,
    tries: u32,
    /// The user wants it to connect, whatever the service said last.
    pub again: bool,
    /// When to start it again.
    pub due: Option<Instant>,
    /// When to stop it, to be started again: it only tries some things when it starts.
    pub over: Option<Instant>,
    pub up: bool,
    /// How the phone's history is coming, as the helper says it.
    pub history: Option<Value>,
    /// Something else it said about how it's going, that still holds.
    pub besides: Option<Value>,
}

/// As far as the server has said it has a log.
pub fn stored(t: &Tail) -> u64 {
    t.waiting().first().map_or(t.seq(), |e| e.seq - 1)
}

impl Account {
    pub fn new(n: u64, kept: Kept, told: Told) -> Self {
        let due = kept.stopped.is_none().then(Instant::now);
        Self { n, kept, told, helper: None, run: 0, began: Instant::now(), tries: 0, again: false, due, over: None, up: false, history: None, besides: None }
    }

    pub fn row(&self) -> String {
        format!("account:{}", self.n)
    }

    pub fn told_row(&self) -> String {
        format!("told:{}", self.n)
    }

    pub fn has(&self, log: &LogId) -> bool {
        self.kept.tail.log == *log || self.kept.ended.iter().any(|t| t.log == *log)
    }

    /// How it's doing, for the PCs.
    pub fn now(&self) -> Vec<Value> {
        let state = match self.kept.stopped {
            Some(Stopped::LoggedOut) => "loggedOut",
            Some(Stopped::Refused) => "refused",
            Some(Stopped::OldCopy) => "oldCopy",
            None if self.up => "connected",
            None => "disconnected",
        };
        let first = self.kept.why.clone().filter(|_| self.kept.stopped == Some(Stopped::Refused)).unwrap_or_else(|| json!({ "type": state }));
        [first].into_iter().chain(self.history.clone()).chain(self.besides.clone()).collect()
    }

    /// The program is gone. It's started again after a while, which gets longer.
    pub fn gone(&mut self) {
        (self.helper, self.up, self.history, self.besides, self.over) = (None, false, None, None, None);
        if self.began.elapsed() > LONG_ENOUGH {
            self.tries = 0;
        }
        self.tries += 1;
        self.due = Some(Instant::now() + LONGEST_WAIT.min(Duration::from_secs(1 << self.tries.min(10))));
    }

    pub fn stop(&mut self, why: Stopped) {
        (self.kept.stopped, self.kept.why) = (Some(why), None);
        (self.helper, self.up, self.due, self.over, self.history, self.besides) = (None, false, None, None, None, None);
    }

    /// The user wants it tried again.
    pub fn resume(&mut self) {
        (self.kept.stopped, self.kept.why, self.tries, self.due) = (None, None, 0, Some(Instant::now()));
    }
}
