//! The numbered records of an account's messages.
//!
//! A log has one writer, which counts its records from 1. The number is part of what's signed,
//! so a reader that goes by them (`ChatKeys::read`) notices when one is missing, moved or put
//! in twice.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::envelope::{self, Place};
use crate::file::StoredFile;
use crate::keys::{BoxPublic, BoxSecret, SignPublic, SignSecret, decode, encode};
use crate::{Error, Result, json};

/// The most one record may be, encrypted and in base64. The sync server has the same limit.
pub const MAX_RECORD: usize = 256 * 1024;

const REMOVAL: u8 = 1;

/// Who adds to a log: the bridge, or a PC with messages from before there was one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Writer {
    Bridge,
    Pc,
}

/// The server says which kind a log is. If that isn't true, nothing in it opens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Log {
    pub id: String,
    pub writer: Writer,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// When it was written, in milliseconds.
    pub at: i64,
    pub event: Event,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Event {
    /// Something the service said, in its own shape: signal-helper's line, for Signal.
    Service(Value),
    /// A picture of a message that came before.
    Picture(Picture),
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

impl Log {
    fn place(&self, what: &str, seq: u64) -> Place {
        let writer = match self.writer {
            Writer::Bridge => "bridge",
            Writer::Pc => "pc",
        };
        Place::new(what).and(writer.as_bytes()).and(self.id.as_bytes()).number(seq)
    }

    pub(crate) fn seal(&self, seq: u64, record: &Record, to: &BoxPublic, by: &SignSecret) -> Result<Entry> {
        let blob = envelope::seal(&self.place("record", seq), to, by, &json::write(record))?;
        if blob.len() > MAX_RECORD { Err(Error::TooBig) } else { Ok(Entry { seq, removed: false, blob }) }
    }

    pub(crate) fn sealed_by(&self, entry: &Entry, by: &SignPublic) -> bool {
        !entry.removed && envelope::signed(&self.place("record", entry.seq), &[*by], &entry.blob).is_ok()
    }

    pub(crate) fn remove(&self, seq: u64, by: &SignSecret) -> Entry {
        let signature = by.sign(self.place("removal", seq).bytes());
        Entry { seq, removed: true, blob: encode(&[&[REMOVAL], &signature[..]].concat()) }
    }

    /// Reads the record that should be number `next`. Only `Missing` can come after a gap, and
    /// only if it accounts for all of it.
    pub(crate) fn read<'k>(&self, next: u64, entry: &Entry, to: impl IntoIterator<Item = &'k BoxSecret>, writers: &[SignPublic], removers: &[SignPublic]) -> Result<Read> {
        let gap = Err(Error::Gap { expected: next, got: entry.seq });
        if entry.removed {
            let proof = decode(&entry.blob)?;
            let (&version, signature) = proof.split_first().ok_or(Error::Garbled)?;
            if version != REMOVAL {
                return Err(Error::Newer);
            }
            let place = self.place("removal", entry.seq);
            if !removers.iter().any(|k| k.check(place.bytes(), signature).is_ok()) {
                return Err(Error::Forged);
            }
            return if entry.seq == next { Ok(Read::Removed) } else { gap };
        }
        let record: Result<Record> = json::read(&envelope::open(&self.place("record", entry.seq), to, writers, &entry.blob)?);
        if entry.seq == next {
            return record.map(Read::Record);
        }
        match record {
            Ok(r) if matches!(r.event, Event::Missing { from, to } if from <= next && next <= to && to.checked_add(1) == Some(entry.seq)) => Ok(Read::Record(r)),
            _ => gap,
        }
    }
}
