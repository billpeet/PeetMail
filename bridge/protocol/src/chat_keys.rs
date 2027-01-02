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
//! **To make keys** (`replace`, `pair`), get and merge the server's copy first. Then upload, as
//! above, before the bridge hears of them: it must never encrypt to some that got lost with this
//! PC. If they don't `stand` after that, another PC has made some at the same moment that count
//! instead: make them again.
//!
//! **Which set counts** is for the PCs to say, and never for a bridge. Each is made for one
//! pairing, and comes after those made before it. One that's older than the set in use is dead,
//! also when nobody ever used it. So somebody with the keys of a lost PC, or a bridge that was
//! broken into, has nothing that's newer than what came after.
//!
//! Whoever knew the keys there were when a pairing code was made knows that code as well. So
//! making other keys **cancels** the codes that are still waiting, and that's final: also if
//! another PC, that hadn't heard, went along with one.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::envelope::{self, Place};
use crate::keys::{BoxPublic, BoxSecret, Key, KeyId, SignPublic, SignSecret, Token, decode, encode};
use crate::log::{self, End, Entry, Event, LogId, Mark, Read, Record, Tail};
use crate::say::{self, BridgePublic, Code, Hello, NewKeys, Notice, PcsPublic, ToBridge, Unlock};
use crate::{Error, Result, json};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatKeys {
    /// The bridge, as the server calls it.
    pub bridge: String,
    /// The newest first.
    sets: Vec<Set>,
    /// Where logs end that nothing may be added to any more.
    #[serde(default)]
    ends: Vec<Closed>,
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
    /// The set the bridge was paired with that this is for. Its own id, if the user carries the
    /// code to the bridge.
    pairing: KeyId,
    log: BoxSecret,
    command: SignSecret,
    unlock: Key,
    secret: Key,
    /// Nobody may use the code any more, or may have used it. For good.
    #[serde(default)]
    cancelled: bool,
    /// The bridges that answered the code. One that's stopped while it's pairing makes other
    /// keys the next time.
    #[serde(default)]
    hellos: Vec<BridgePublic>,
    /// The one that turned out to be there.
    #[serde(default)]
    used: Option<BridgePublic>,
    #[serde(flatten)]
    more: BTreeMap<String, Value>,
}

/// A log that nothing may be added to any more.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Closed {
    log: LogId,
    at: Mark,
    /// The bridge said so, and not a PC. That only counts for as long as it's the bridge.
    by_bridge: bool,
}

/// A bridge that's stopped again and again while it's pairing mustn't fill up the keys.
const MOST_HELLOS: usize = 30;

/// Later is greater: first by pairing, then within it.
type Rank = (i64, KeyId, i64, KeyId);

impl Set {
    fn id(&self) -> KeyId {
        self.log.public().id()
    }

    fn by_hand(&self) -> bool {
        self.pairing == self.id()
    }

    /// The bridge, or what may have been it.
    fn bridges(&self) -> &[BridgePublic] {
        match &self.used {
            Some(u) => std::slice::from_ref(u),
            None => &self.hellos,
        }
    }

    fn code(&self, bridge: &str, token: Option<Token>) -> Code {
        Code { bridge: bridge.into(), token, pcs: PcsPublic { log: self.log.public(), command: self.command.public() }, secret: self.secret.clone() }
    }

    fn merge(&mut self, other: &Self) {
        self.cancelled |= other.cancelled;
        self.hellos.extend(&other.hellos);
        self.hellos.sort();
        self.hellos.dedup();
        // Two differ only if the same code was given to two bridges.
        self.used = self.used.max(other.used);
        add(&mut self.more, &other.more);
    }
}

/// The same whichever comes first: of two values that differ, the one that reads as the greater.
fn add(mine: &mut BTreeMap<String, Value>, other: &BTreeMap<String, Value>) {
    for (k, v) in other {
        match mine.get_mut(k) {
            Some(kept) => add_value(kept, v),
            None => drop(mine.insert(k.clone(), v.clone())),
        }
    }
}

fn add_value(mine: &mut Value, other: &Value) {
    if let (Value::Object(mine), Value::Object(other)) = (&mut *mine, other) {
        for (k, v) in other {
            match mine.get_mut(k) {
                Some(kept) => add_value(kept, v),
                None => drop(mine.insert(k.clone(), v.clone())),
            }
        }
        return;
    }
    let (theirs, ours) = (other.to_string(), mine.to_string());
    if theirs > ours {
        mine.clone_from(other);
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

    fn rank(&self, set: &Set) -> Rank {
        let paired = self.sets.iter().find(|s| s.id() == set.pairing).map_or(i64::MIN, |p| p.made);
        (paired, set.pairing, set.made, set.id())
    }

    /// The set the bridge uses, as far as is known here.
    fn current(&self) -> Result<&Set> {
        self.sets.iter().filter(|s| s.used.is_some() && !self.cancelled(s)).max_by_key(|s| self.rank(s)).ok_or(Error::NotPaired)
    }

    /// Whether the code it goes back to was cancelled.
    fn cancelled(&self, set: &Set) -> bool {
        self.sets.iter().any(|s| s.id() == set.pairing && s.cancelled)
    }

    pub(crate) fn is_current(&self, record: &SignPublic) -> bool {
        self.current().is_ok_and(|s| s.used.is_some_and(|b| b.record == *record))
    }

    /// Whether a bridge that goes by this set is the one that counts, or would be if it's there.
    fn alive(&self, set: &Set) -> bool {
        match self.current() {
            Ok(now) if now.id() == set.id() => true,
            Ok(now) => set.used.is_none() && !self.cancelled(set) && self.rank(set) > self.rank(now),
            Err(_) => !self.cancelled(set),
        }
    }

    /// Whether a code that was made here still waits for its bridge: nobody has cancelled it, and
    /// no later one is in use.
    pub fn waits(&self, set: KeyId) -> bool {
        self.sets.iter().any(|s| s.id() == set && s.used.is_none() && self.alive(s))
    }

    /// Whether keys that were made here still count, after merging. If not, make them again.
    pub fn stands(&self, set: KeyId) -> bool {
        let newest = self.sets.iter().max_by_key(|s| (s.made, s.id()));
        newest.is_some_and(|s| s.id() == set && self.alive(s)) || self.current().is_ok_and(|s| s.id() == set)
    }

    /// A few characters that are the same on every PC that goes by the same keys. The server
    /// could give a new PC an old copy of them, and only somebody who looks at both would notice.
    pub fn fingerprint(&self) -> Option<String> {
        self.current().ok().map(|s| encode(&s.id().0[..6]))
    }

    fn make(&mut self, pairing: Option<KeyId>, now: i64) -> &Set {
        let log = BoxSecret::generate();
        let set = Set {
            made: self.sets.iter().map(|s| s.made.saturating_add(1)).fold(now, i64::max),
            pairing: pairing.unwrap_or(log.public().id()),
            log,
            command: SignSecret::generate(),
            unlock: Key::generate(),
            secret: Key::generate(),
            cancelled: false,
            hellos: vec![],
            used: None,
            more: BTreeMap::new(),
        };
        self.sets.insert(0, set);
        &self.sets[0]
    }

    /// Makes keys for a bridge that has none: a new one, or one that lost its disk. `now` is in
    /// milliseconds since 1970. See above for what goes before and after. Until that bridge is
    /// there, the one from before goes on.
    ///
    /// If there was one before, read all its logs to the end first. Once the new one is there,
    /// `close` them where that was, or other PCs can't read them any more. Close no log that
    /// couldn't be read: it isn't one of ours.
    pub fn pair(&mut self, token: Token, now: i64) -> Code {
        self.cancel_pairing();
        let bridge = self.bridge.clone();
        self.make(None, now).code(&bridge, Some(token))
    }

    /// A code the user was given and hasn't used is worth nothing any more. Making other keys does
    /// the same.
    pub fn cancel_pairing(&mut self) {
        self.sets.iter_mut().filter(|s| s.by_hand() && s.used.is_none()).for_each(|s| s.cancelled = true);
    }

    /// Makes new keys, as after losing a PC, and returns which. See above for what goes before and
    /// after. Then send `new_keys` until the bridge has them. When another PC is lost before
    /// that, do it again.
    pub fn replace(&mut self, now: i64) -> Result<KeyId> {
        let pairing = self.current()?.pairing;
        self.cancel_pairing();
        Ok(self.make(Some(pairing), now).id())
    }

    /// What the bridge has yet to hear of: `Op::Replace`.
    pub fn new_keys(&self) -> Option<NewKeys> {
        // Only for the bridge that's there: with those for another, neither could be used.
        let pairing = self.current().ok()?.pairing;
        let newest = self.sets.iter().filter(|s| s.pairing == pairing && s.used.is_none() && self.alive(s)).max_by_key(|s| self.rank(s))?;
        Some(NewKeys { code: newest.code(&self.bridge, None), unlock: newest.unlock.clone() })
    }

    /// Takes note of a bridge that has one of the codes. `Line::hear` does this, and the server
    /// keeps one with every log: if the bridge lost its disk before any PC had heard it, that's
    /// all there is to read the log by.
    pub fn greet(&mut self, hello: &Hello) -> Result<()> {
        let set = self.sets.iter_mut().find(|s| s.id() == hello.set).ok_or(Error::UnknownKey)?;
        hello.check(&self.bridge, &set.secret)?;
        if set.used.is_none() && !set.hellos.contains(&hello.keys) {
            if set.hellos.len() >= MOST_HELLOS {
                return Err(Error::TooBig);
            }
            set.hellos.push(hello.keys);
            set.hellos.sort();
        }
        Ok(())
    }

    /// The set of a bridge that says something, and which bridge it is. `Replaced` when that
    /// isn't the one that counts.
    fn speaker(&self, is: impl Fn(&BridgePublic) -> bool) -> Result<(&Set, BridgePublic)> {
        let find = |s: &Set| s.bridges().iter().copied().find(|b| is(b));
        let (set, bridge) = self.sets.iter().find_map(|s| Some((s, find(s)?))).ok_or(Error::UnknownKey)?;
        if self.alive(set) { Ok((set, bridge)) } else { Err(Error::Replaced) }
    }

    pub(crate) fn open_said(&self, blob: &str) -> Result<(say::Saying, SignPublic)> {
        let from = envelope::signer(blob)?;
        let (set, bridge) = self.speaker(|b| b.record.id() == from)?;
        Ok((json::read(&envelope::open(&say::said(&self.bridge), &set.log, &bridge.record, blob)?)?, bridge.record))
    }

    /// The bridge with this key is there, and goes by the keys it was given.
    pub(crate) fn settle(&mut self, record: &SignPublic) {
        let Ok((set, bridge)) = self.speaker(|b| b.record == *record) else { return };
        let id = set.id();
        self.sets.iter_mut().filter(|s| s.id() == id).for_each(|s| s.used = Some(bridge));
    }

    pub(crate) fn unlock(&self, notice: &Notice, name: &str) -> Result<ToBridge> {
        let (set, bridge) = self.speaker(|b| b.boot.id() == notice.by)?;
        bridge.boot.check(say::locked(&self.bridge, &notice.session, notice.needs, notice.protocol).bytes(), &decode(&notice.signature)?)?;
        match notice.needs {
            // Only a bridge that's pairing has no file. This isn't the one we know.
            None if set.used.is_some() => return Err(Error::Forged),
            Some(id) if id != set.unlock.id() => return Err(Error::UnknownKey),
            _ => {}
        }
        let text = json::write(&Unlock { key: set.unlock.clone(), by: name.into() });
        envelope::seal(&say::unlock(&self.bridge, &notice.session), &notice.session, &set.command, &text).map(ToBridge::Unlock)
    }

    pub(crate) fn command(&self, session: &BoxPublic, c: &say::Command) -> Result<ToBridge> {
        envelope::seal(&say::command(&self.bridge), session, &self.current()?.command, &json::write(c)).map(ToBridge::Command)
    }

    /// Whose log it is: the set, the key it's signed with, and whether that's the bridge's.
    fn writer(&self, log: &LogId) -> Result<(&Set, SignPublic, bool)> {
        let by = log.by()?;
        let bridges = self.sets.iter().filter_map(|s| Some((s, s.bridges().iter().find(|b| b.record.id() == by)?.record, true)));
        let pcs = self.sets.iter().map(|s| (s, s.command.public(), false)).filter(|(_, k, _)| k.id() == by);
        bridges.chain(pcs).next().ok_or(Error::UnknownKey)
    }

    /// Reads the entry of `log` after `mark`, and returns where that leaves the reader. Save that
    /// along with what it did.
    ///
    /// Every log but those of the bridge as it is now has to be closed. Each `Event::Begin` is for
    /// `begun`.
    pub fn read(&self, log: &LogId, mark: &Mark, entry: &Entry) -> Result<(Read, Mark)> {
        self.read_as(log, mark, entry, false)
    }

    /// Reads a log of a bridge from before that nobody has closed, to find its end: the PC that
    /// paired another was stopped before it could. Then `close` it. Don't do this if that bridge
    /// was broken into: everything it can still sign is believed here.
    pub fn read_unclosed(&self, log: &LogId, mark: &Mark, entry: &Entry) -> Result<(Read, Mark)> {
        self.read_as(log, mark, entry, true)
    }

    /// Whether the log of this set ends there. What a bridge says of that only counts for as long
    /// as no other has been paired.
    fn counts(&self, end: &Closed, set: &Set) -> bool {
        !end.by_bridge || self.current().is_ok_and(|s| s.pairing == set.pairing)
    }

    fn read_as(&self, log: &LogId, mark: &Mark, entry: &Entry, unclosed: bool) -> Result<(Read, Mark)> {
        let (set, key, bridge) = self.writer(log)?;
        let end = self.ends.iter().find(|e| e.log == *log && self.counts(e, set));
        match end {
            Some(e) if entry.seq > e.at.seq => return Err(Error::PastEnd),
            None if !(bridge && (unclosed || self.alive(set))) => return Err(Error::NotClosed),
            _ => {}
        }
        // Keys from before this log have no say in it.
        let may_remove = |id| {
            let remover = self.sets.iter().find(|s| s.command.public().id() == id).ok_or(Error::UnknownKey)?;
            // One that isn't known to be in use may be all the same: another PC knows.
            if self.cancelled(remover) || (remover.used.is_none() && !self.alive(remover)) {
                return Err(if remover.used.is_some() { Error::Forged } else { Error::UnknownKey });
            }
            if self.rank(remover) >= self.rank(set) { Ok(remover.command.public()) } else { Err(Error::Forged) }
        };
        let read = log::read(log, mark, entry, &set.log, &key, may_remove)?;
        if end.is_some_and(|e| read.1.seq == e.at.seq && read.1 != e.at) { Err(Error::Split) } else { Ok(read) }
    }

    /// Goes on after an entry that was removed, without a proof that counts: by a PC whose keys
    /// turned out to be void, or by the server itself. What came after can still be read, and
    /// whether the entry was really the one it says shows with the next. Get the keys from the
    /// server and try `read` first, and tell the user: nobody can say who removed this.
    pub fn skip_removed(&self, mark: &Mark, entry: &Entry) -> Result<Mark> {
        log::skip_removed(mark, entry)
    }

    /// Where a log of a bridge from before has to be closed, by every PC, at what it has read: of
    /// several, the last counts. Nothing that bridge adds after that is believed.
    pub fn should_close(&self, log: &LogId) -> bool {
        let Ok((set, _, true)) = self.writer(log) else { return false };
        self.current().is_ok_and(|now| now.pairing != set.pairing && self.rank(now) > self.rank(set))
    }

    /// The bridge's log `log` has an `Event::Begin`, which says where the one before it ended.
    /// `Replaced` when it isn't known yet whether that can be believed.
    pub fn begun(&mut self, log: &LogId, event: &Event) -> Result<()> {
        let Event::Begin { after: Some(End { log: before, at }), .. } = event else { return Ok(()) };
        let ((now, _, new), (then, _, old)) = (self.writer(log)?, self.writer(before)?);
        // It can only end its own, and not the one it's on.
        if !new || !old || now.pairing != then.pairing || self.rank(then) >= self.rank(now) {
            return Err(Error::Forged);
        }
        // Somebody with keys that were never used can write a log too. So it has to be the
        // bridge's that counts, or one that was ended by a log that is: read the newest first.
        if !self.alive(now) && !self.ends.iter().any(|e| e.log == *log && self.counts(e, now)) {
            return Err(Error::Replaced);
        }
        self.add_end(Closed { log: before.clone(), at: *at, by_bridge: true });
        Ok(())
    }

    /// Nothing after this belongs in its log. For a log of this PC's that's finished, which the
    /// others can't read before that, and for those of a bridge that was replaced (`pair`).
    pub fn close(&mut self, end: End) {
        self.add_end(Closed { log: end.log, at: end.at, by_bridge: false });
    }

    fn add_end(&mut self, end: Closed) {
        // What a PC says goes before what a bridge does. Of two PCs, one may have closed it before
        // it had read everything.
        let rank = |e: &Closed| (!e.by_bridge, e.at);
        match self.ends.iter_mut().find(|e| e.log == end.log) {
            Some(e) if rank(e) < rank(&end) => *e = end,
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

    /// Whether one of the PCs wrote this log, as its key says: the server may say something else.
    pub fn by_pc(&self, log: &LogId) -> bool {
        matches!(self.writer(log), Ok((_, _, false)))
    }

    /// The last number of a log that one of the PCs wrote, once that PC has said where it ends. Nobody
    /// reads it before that.
    pub fn finished(&self, log: &LogId) -> Option<u64> {
        let end = self.ends.iter().find(|e| e.log == *log && !e.by_bridge)?;
        self.by_pc(log).then_some(end.at.seq)
    }

    /// Whether a log of this PC's goes by the keys in use. Somebody may have those from before: what
    /// was written with them can be finished, and the rest belongs in another.
    pub fn goes_on(&self, tail: &Tail) -> bool {
        self.current().is_ok_and(|s| tail.log.by().is_ok_and(|by| by == s.command.public().id()))
    }

    /// Takes the place of an entry whose message is gone. `Away` for a log of a bridge that
    /// hasn't been heard yet: nobody would believe it, and the record would be gone.
    pub fn remove(&self, log: &LogId, entry: &Entry) -> Result<Entry> {
        let now = self.current()?;
        if self.rank(now) < self.rank(self.writer(log)?.0) {
            return Err(Error::Away);
        }
        Ok(log::remove(log, entry, &now.command))
    }

    /// Every code there has been, for somebody who has these keys and shouldn't.
    #[cfg(test)]
    pub(crate) fn codes(&self) -> Vec<Code> {
        self.sets.iter().map(|s| s.code(&self.bridge, None)).collect()
    }

    /// Removes an entry with each of the keys there have been.
    #[cfg(test)]
    pub(crate) fn removals(&self, log: &LogId, entry: &Entry) -> Vec<Entry> {
        self.sets.iter().map(|s| log::remove(log, entry, &s.command)).collect()
    }
}
