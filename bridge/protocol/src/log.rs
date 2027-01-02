//! The numbered records of an account's messages.
//!
//! A log has one writer, and its id says which key that writer signs with. Nothing signed with
//! another key belongs in it. Each record holds the hash of the one before. So a reader notices
//! when one is missing, moved or put in twice, and also when the server shows one reader
//! something else than another.
//!
//! When the keys are replaced, every log ends and another goes on after it (`Begin`). A key that
//! has got out can't add anything to what was written before or comes after.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::envelope::{self, Place};
use crate::file::StoredFile;
use crate::keys::{BoxPublic, BoxSecret, Hash, KeyId, SignPublic, SignSecret, decode, encode, random};
use crate::{Error, Result, json};

/// The most one record may be, encrypted and in base64. The sync server has the same limit.
pub const MAX_RECORD: usize = 256 * 1024;

const REMOVAL: u8 = 1;

/// Made by who writes it: random, and then the id of the key its records are signed with.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LogId(String);

impl LogId {
    fn new(by: &SignPublic) -> Self {
        Self(encode(&[&random::<16>()[..], &by.id().0].concat()))
    }

    pub(crate) fn by(&self) -> Result<KeyId> {
        let raw: [u8; 32] = decode(&self.0)?.try_into().map_err(|_| Error::Garbled)?;
        Ok(KeyId(raw[16..].try_into().expect("that's half of it")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn place(&self, what: &str, seq: u64) -> Place {
        Place::new(what).and(self.0.as_bytes()).number(seq)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// When it was written, in milliseconds since 1970.
    pub at: i64,
    pub event: Event,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Event {
    /// The first of a log: whose messages these are, and the log they go on from.
    Begin { service: String, account: String, after: Option<End> },
    /// Something the service said, in its own shape: signal-helper's line, for Signal.
    Service(Value),
    /// A picture of a message that came before.
    Picture(Picture),
    /// An event that doesn't fit in a record: this file is what it would be, as JSON.
    Big(StoredFile),
    /// The server lost these, and the numbers go on after them.
    Missing { from: u64, to: u64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Picture {
    pub chat: String,
    pub message: String,
    /// Which of the message's files it is.
    pub n: usize,
    /// Its media type.
    pub kind: String,
    pub file: StoredFile,
}

/// How far somebody is in a log: the number of the last record, and its hash.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Mark {
    pub seq: u64,
    last: Hash,
}

/// Where a log ends for good.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct End {
    pub log: LogId,
    pub at: Mark,
}

/// A record as the server has it. Of one that was removed, `blob` is the proof that one of the
/// PCs did that.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub seq: u64,
    #[serde(default)]
    pub removed: bool,
    pub blob: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Read {
    Record(Record),
    Removed,
}

/// The writer's end of a log.
///
/// Save it after writing and before sending `waiting` to the server, and send exactly that until
/// the server has it. A record that may have got there is never written again under the same
/// number: the server could show one to one PC, and the other to the next.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tail {
    pub log: LogId,
    at: Mark,
    waiting: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct Linked {
    prev: Hash,
    is: Record,
}

impl Tail {
    pub(crate) fn new(by: &SignPublic) -> Self {
        Self { log: LogId::new(by), at: Mark::default(), waiting: vec![] }
    }

    /// The last number, whether the server has it yet or not.
    pub fn seq(&self) -> u64 {
        self.at.seq
    }

    pub fn waiting(&self) -> &[Entry] {
        &self.waiting
    }

    /// The server has everything up to this number.
    pub fn stored(&mut self, seq: u64) {
        self.waiting.retain(|e| e.seq > seq);
    }

    /// Where it ends, if nothing more is written.
    pub fn end(&self) -> End {
        End { log: self.log.clone(), at: self.at }
    }

    /// `TooBig` (or too many levels deep to be read again) leaves everything as it was: make it
    /// an `Event::Big`.
    pub(crate) fn write(&mut self, record: &Record, to: &BoxPublic, by: &SignSecret) -> Result<()> {
        let seq = self.at.seq + 1;
        let text = json::write(&Linked { prev: self.at.last, is: record.clone() });
        let blob = envelope::seal(&self.log.place("record", seq), to, by, &text)?;
        if blob.len() > MAX_RECORD || json::read::<Linked>(&text).is_err() {
            return Err(Error::TooBig);
        }
        self.at = Mark { seq, last: Hash::of(blob.as_bytes()) };
        self.waiting.push(Entry { seq, removed: false, blob });
        Ok(())
    }
}

/// Takes the place of an entry: `version (1) ‖ id of the signer's key (16) ‖ hash of the entry
/// (32) ‖ signature (64)`. Without the hash, the record after it couldn't be checked.
pub(crate) fn remove(log: &LogId, entry: &Entry, by: &SignSecret) -> Entry {
    if entry.removed {
        return entry.clone();
    }
    let hash = Hash::of(entry.blob.as_bytes());
    let signature = by.sign(log.place("removal", entry.seq).and(hash.bytes()).bytes());
    Entry { seq: entry.seq, removed: true, blob: encode(&[&[REMOVAL], &by.public().id().0[..], hash.bytes(), &signature].concat()) }
}

struct Removal {
    by: KeyId,
    hash: [u8; 32],
    signature: Vec<u8>,
}

impl Removal {
    fn read(blob: &str) -> Result<Self> {
        let proof = decode(blob)?;
        let (&version, rest) = proof.split_first().ok_or(Error::Garbled)?;
        if version != REMOVAL {
            return Err(Error::Newer);
        }
        let (id, rest) = rest.split_first_chunk().ok_or(Error::Garbled)?;
        let (hash, signature) = rest.split_first_chunk().ok_or(Error::Garbled)?;
        Ok(Self { by: KeyId(*id), hash: *hash, signature: signature.to_vec() })
    }
}

pub(crate) fn skip_removed(mark: &Mark, entry: &Entry) -> Result<Mark> {
    let expected = mark.seq.checked_add(1).ok_or(Error::Garbled)?;
    if !entry.removed {
        return Err(Error::Garbled);
    }
    if entry.seq != expected {
        return Err(Error::Gap { expected, got: entry.seq });
    }
    Ok(Mark { seq: expected, last: Hash::from_bytes(Removal::read(&entry.blob)?.hash) })
}

/// Reads the entry after `mark`, and says where that leaves the reader. `removers` finds the key
/// of a PC that may remove things here.
pub(crate) fn read(log: &LogId, mark: &Mark, entry: &Entry, to: &BoxSecret, by: &SignPublic, removers: impl Fn(KeyId) -> Result<SignPublic>) -> Result<(Read, Mark)> {
    let next = mark.seq.checked_add(1).ok_or(Error::Garbled)?;
    let gap = Error::Gap { expected: next, got: entry.seq };
    if entry.removed {
        let r = Removal::read(&entry.blob)?;
        removers(r.by)?.check(log.place("removal", entry.seq).and(&r.hash).bytes(), &r.signature)?;
        return if entry.seq == next { Ok((Read::Removed, Mark { seq: next, last: Hash::from_bytes(r.hash) })) } else { Err(gap) };
    }
    let text = envelope::open(&log.place("record", entry.seq), to, by, &entry.blob)?;
    let after = Mark { seq: entry.seq, last: Hash::of(entry.blob.as_bytes()) };
    if entry.seq == next {
        let Linked { prev, is } = json::read(&text)?;
        return if prev == mark.last { Ok((Read::Record(is), after)) } else { Err(Error::Split) };
    }
    // Only word that records are missing can come after a gap, if it accounts for all of it.
    match json::read::<Linked>(&text) {
        Ok(Linked { is, .. }) if matches!(is.event, Event::Missing { from, to } if from <= next && next <= to && to.checked_add(1) == Some(entry.seq)) => Ok((Read::Record(is), after)),
        _ => Err(gap),
    }
}
