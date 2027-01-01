//! What the PCs know of a bridge, all of them the same. It's kept on the sync server, encrypted
//! with a key that comes from the sync account's master key, so a new PC needs nothing but the
//! passphrase.
//!
//! **Keys are never thrown away**, and any two copies can be put together (`merge`). So it
//! doesn't matter which PC makes new keys when, or that the server comes up with an old copy.
//! After every change, and after getting a copy from the server:
//!
//! 1. merge the two;
//! 2. if that isn't what the server has, upload it, on the condition that the server's is still
//!    the one that was merged. If it isn't, start over.
//!
//! New keys have to be uploaded before the bridge hears of them, or it could encrypt to some
//! that got lost with this PC.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::envelope::{self, Place};
use crate::keys::{BoxPublic, BoxSecret, Key, KeyId, SignPublic, SignSecret, Token, decode, encode};
use crate::log::{self, End, Entry, LogId, Mark, Read, Record, Tail};
use crate::say::{self, BridgePublic, Code, Hello, Known, NewKeys, Notice, PcsPublic, ToBridge, Unlock};
use crate::{Error, Result, json};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatKeys {
    /// The bridge, as the server calls it.
    pub bridge: String,
    /// The newest first.
    sets: Vec<Set>,
    /// Where logs end that nothing may be added to any more.
    #[serde(default)]
    ends: Vec<End>,
    /// What a newer version put in, to give back as it was.
    #[serde(flatten)]
    more: BTreeMap<String, Value>,
}

/// The PCs' half of a set of keys, and what's known of the bridge's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Set {
    /// When it was made, in milliseconds since 1970, or just after the one before when a clock
    /// is behind.
    made: i64,
    log: BoxSecret,
    command: SignSecret,
    unlock: Key,
    secret: Key,
    /// The user carries the code to the bridge.
    by_hand: bool,
    /// Nobody may use the code any more.
    #[serde(default)]
    cancelled: bool,
    /// The bridges that answered the code. One that's stopped while it's pairing makes other
    /// keys the next time.
    #[serde(default)]
    hellos: Vec<Known>,
    /// The one that turned out to be there.
    #[serde(default)]
    used: Option<Known>,
    #[serde(flatten)]
    more: BTreeMap<String, Value>,
}

impl Set {
    fn id(&self) -> KeyId {
        self.log.public().id()
    }

    /// The bridge, or what may turn out to be it.
    fn bridges(&self) -> &[Known] {
        match &self.used {
            Some(u) => std::slice::from_ref(u),
            None if self.cancelled => &[],
            None => &self.hellos,
        }
    }

    fn code(&self, bridge: &str, token: Option<Token>) -> Code {
        Code { bridge: bridge.into(), token, pcs: PcsPublic { log: self.log.public(), command: self.command.public() }, secret: self.secret.clone() }
    }

    fn merge(&mut self, other: &Self) {
        self.cancelled |= other.cancelled;
        for h in &other.hellos {
            if !self.hellos.contains(h) {
                self.hellos.push(*h);
            }
        }
        self.hellos.sort_by_key(|h| h.keys.record.id());
        // Two differ only if the same code was given to two bridges.
        let rank = |u: &Option<Known>| u.map(|u| (u.n, u.keys.record.id()));
        self.used = std::cmp::max_by_key(self.used, other.used, rank);
        add(&mut self.more, &other.more);
    }
}

/// The same whichever comes first: of two that differ, the one that reads as the greater.
fn add(mine: &mut BTreeMap<String, Value>, other: &BTreeMap<String, Value>) {
    for (k, v) in other {
        let kept = mine.entry(k.clone()).or_insert_with(|| v.clone());
        let (theirs, ours) = (v.to_string(), kept.to_string());
        if theirs > ours {
            kept.clone_from(v);
        }
    }
}

fn place(bridge: &str) -> Place {
    Place::new("chat keys").and(bridge.as_bytes())
}

impl ChatKeys {
    pub fn new(bridge: &str) -> Self {
        Self { bridge: bridge.into(), sets: vec![], ends: vec![], more: BTreeMap::new() }
    }

    /// For the server to keep. `with` comes from the sync account's master key.
    pub fn wrap(&self, with: &Key) -> String {
        encode(&envelope::lock(&place(&self.bridge), with, &json::write(self)))
    }

    pub fn unwrap(bridge: &str, with: &Key, blob: &str) -> Result<Self> {
        let keys: Self = json::read(&envelope::unlock(&place(bridge), with, &decode(blob)?)?)?;
        if keys.bridge == bridge { Ok(keys) } else { Err(Error::Garbled) }
    }

    /// Adds what another copy knows. The result is the same whichever is added to which.
    pub fn merge(&mut self, other: &Self) -> Result<()> {
        if self.bridge != other.bridge {
            return Err(Error::Garbled);
        }
        for theirs in &other.sets {
            match self.sets.iter_mut().find(|s| s.id() == theirs.id()) {
                Some(mine) => mine.merge(theirs),
                None => self.sets.push(theirs.clone()),
            }
        }
        self.sets.sort_by_key(|s| Reverse((s.made, s.id())));
        for end in &other.ends {
            self.add_end(end.clone());
        }
        add(&mut self.more, &other.more);
        Ok(())
    }

    /// The set the bridge uses, as far as is known here.
    pub(crate) fn current(&self) -> Result<&Set> {
        self.sets.iter().filter(|s| s.used.is_some()).max_by_key(|s| self.rank(s)).ok_or(Error::NotPaired)
    }

    /// Which set came into use when. The last time the user paired a bridge comes first: one
    /// from before that can count as far as it likes. None when it isn't in use.
    fn rank(&self, set: &Set) -> Option<(i64, KeyId, u64, KeyId)> {
        let used = set.used.as_ref()?;
        let paired = self.sets.iter().find(|s| s.id() == used.paired)?;
        Some((paired.made, paired.id(), used.n, set.id()))
    }

    fn make(&mut self, by_hand: bool, now: i64) -> &Set {
        let set = Set {
            made: self.sets.first().map_or(now, |s| now.max(s.made.saturating_add(1))),
            log: BoxSecret::generate(),
            command: SignSecret::generate(),
            unlock: Key::generate(),
            secret: Key::generate(),
            by_hand,
            cancelled: false,
            hellos: vec![],
            used: None,
            more: BTreeMap::new(),
        };
        self.sets.insert(0, set);
        &self.sets[0]
    }

    /// Makes keys for a bridge that has none: a new one, or one that lost its disk. Upload them
    /// before showing the code. Until that bridge is there, the one from before goes on.
    ///
    /// For one that lost its disk, or was broken into, `close` the old one's logs as well. `now` is
    /// in milliseconds since 1970.
    pub fn pair(&mut self, token: Token, now: i64) -> Code {
        self.cancel_pairing();
        let bridge = self.bridge.clone();
        self.make(true, now).code(&bridge, Some(token))
    }

    /// Codes the user was given and that haven't been used are worth nothing any more.
    pub fn cancel_pairing(&mut self) {
        self.sets.iter_mut().filter(|s| s.by_hand && s.used.is_none()).for_each(|s| s.cancelled = true);
    }

    /// Makes new keys, as after losing a PC. Upload them, then send `new_keys` until that's None.
    /// When another PC is lost before the bridge has heard, do it again.
    pub fn replace(&mut self, now: i64) -> Result<()> {
        self.current()?;
        self.make(false, now);
        Ok(())
    }

    /// What the bridge has yet to hear of: `Op::Replace`.
    pub fn new_keys(&self) -> Option<NewKeys> {
        let now = self.current().ok()?;
        let newest = self.sets.iter().find(|s| !s.by_hand && s.used.is_none())?;
        ((newest.made, newest.id()) > (now.made, now.id())).then(|| NewKeys { code: newest.code(&self.bridge, None), unlock: newest.unlock.clone() })
    }

    /// Takes note of a bridge that has one of the codes. `Line::hear` does this, and the server
    /// keeps one with every log: if the bridge lost its disk before any PC had heard it, that's
    /// all there is to read the log by.
    pub fn greet(&mut self, hello: &Hello) -> Result<()> {
        let find = |id| self.sets.iter().position(|s| s.id() == id).ok_or(Error::UnknownKey);
        let (set, paired) = (find(hello.set)?, find(hello.bridge.paired)?);
        hello.check(&self.bridge, &self.sets[paired].secret, &self.sets[set].secret)?;
        let set = &mut self.sets[set];
        if set.used.is_none() && !set.cancelled && !set.hellos.contains(&hello.bridge) {
            set.hellos.push(hello.bridge);
            set.hellos.sort_by_key(|h| h.keys.record.id());
        }
        Ok(())
    }

    /// The set of a bridge that says something, and which bridge it is. `Replaced` when that
    /// isn't the one any more.
    fn speaker(&self, is: impl Fn(&BridgePublic) -> bool) -> Result<(&Set, BridgePublic)> {
        let find = |s: &Set| s.bridges().iter().map(|b| b.keys).find(|b| is(b));
        let (set, bridge) = self.sets.iter().find_map(|s| Some((s, find(s)?))).ok_or(Error::UnknownKey)?;
        if set.used.is_some() && set.id() != self.current()?.id() { Err(Error::Replaced) } else { Ok((set, bridge)) }
    }

    pub(crate) fn open_said(&self, blob: &str) -> Result<(say::Saying, SignPublic)> {
        let from = envelope::signer(blob)?;
        let (set, bridge) = self.speaker(|b| b.record.id() == from)?;
        Ok((json::read(&envelope::open(&say::said(&self.bridge), &set.log, &bridge.record, blob)?)?, bridge.record))
    }

    /// The bridge with this key is there, and goes by the keys it was given.
    pub(crate) fn settle(&mut self, record: &SignPublic) {
        for set in self.sets.iter_mut().filter(|s| s.used.is_none()) {
            set.used = set.bridges().iter().find(|b| b.keys.record == *record).copied();
        }
    }

    pub(crate) fn unlock(&self, notice: &Notice) -> Result<ToBridge> {
        let (set, bridge) = self.speaker(|b| b.boot.id() == notice.by)?;
        bridge.boot.check(say::locked(&self.bridge, &notice.session, notice.needs).bytes(), &decode(&notice.signature)?)?;
        match notice.needs {
            // Only a bridge that's pairing has no file. This isn't the one we know.
            None if set.used.is_some() => return Err(Error::Forged),
            Some(id) if id != set.unlock.id() => return Err(Error::UnknownKey),
            _ => {}
        }
        envelope::seal(&say::unlock(&self.bridge, &notice.session), &notice.session, &set.command, &json::write(&Unlock { key: set.unlock.clone() })).map(ToBridge::Unlock)
    }

    pub(crate) fn command(&self, session: &BoxPublic, c: &say::Command) -> Result<ToBridge> {
        envelope::seal(&say::command(&self.bridge), session, &self.current()?.command, &json::write(c)).map(ToBridge::Command)
    }

    /// Reads the entry of `log` after `mark`, and returns where that leaves the reader. Save that
    /// along with what it did.
    ///
    /// Every log but those of the bridge as it is now has to be closed. When a log begins with
    /// where another ended, `close` that.
    pub fn read(&self, log: &LogId, mark: &Mark, entry: &Entry) -> Result<(Read, Mark)> {
        let by = log.by()?;
        let bridges = self.sets.iter().filter_map(|s| Some((s, s.bridges().iter().find(|b| b.keys.record.id() == by)?.keys.record, true)));
        let pcs = self.sets.iter().map(|s| (s, s.command.public(), false)).filter(|(_, k, _)| k.id() == by);
        let (set, key, bridge) = bridges.chain(pcs).next().ok_or(Error::UnknownKey)?;
        let now = self.current().ok();
        let open = bridge && (set.used.is_none() || now.is_some_and(|s| s.id() == set.id()));
        let end = self.ends.iter().find(|e| e.log == *log);
        match end {
            Some(e) if entry.seq > e.at.seq => return Err(Error::PastEnd),
            None if !open => return Err(Error::NotClosed),
            _ => {}
        }
        // Keys from before this log have no say in it.
        let may_remove = |id| {
            let remover = self.sets.iter().find(|s| s.command.public().id() == id).ok_or(Error::UnknownKey)?;
            if remover.used.is_some() && self.rank(remover) >= self.rank(set) { Ok(remover.command.public()) } else { Err(Error::Forged) }
        };
        let read = log::read(log, mark, entry, &set.log, &key, may_remove)?;
        if end.is_some_and(|e| read.1.seq == e.at.seq && read.1 != e.at) { Err(Error::Split) } else { Ok(read) }
    }

    /// Nothing that comes after this belongs in its log. A log a PC wrote can't be read by the
    /// others before that.
    pub fn close(&mut self, end: End) {
        self.add_end(end);
    }

    fn add_end(&mut self, end: End) {
        match self.ends.iter_mut().find(|e| e.log == end.log) {
            // A PC may have closed it before it had read everything.
            Some(e) if e.at < end.at => *e = end,
            Some(_) => {}
            None => self.ends.push(end),
        }
        self.ends.sort_by(|a, b| a.log.as_str().cmp(b.log.as_str()));
    }

    /// Starts a log of this PC's own.
    pub fn log(&self) -> Result<Tail> {
        Ok(Tail::new(&self.current()?.command.public()))
    }

    /// Adds to it. See `Tail` for what to do next.
    pub fn write(&self, tail: &mut Tail, record: &Record) -> Result<()> {
        let by = tail.log.by()?;
        let set = self.sets.iter().find(|s| s.command.public().id() == by).ok_or(Error::UnknownKey)?;
        tail.write(record, &set.log.public(), &set.command)
    }

    /// Takes the place of an entry whose message is gone.
    pub fn remove(&self, log: &LogId, entry: &Entry) -> Result<Entry> {
        Ok(log::remove(log, entry, &self.current()?.command))
    }
}
