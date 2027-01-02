//! What PeetMail and its chat bridge say to each other, and how it's encrypted
//! (docs/CHAT-BRIDGE.md). No network and no files: both sides do that themselves.
//!
//! Everything passes through the sync server, which is on the internet and isn't trusted. It
//! can drop things or hold them back. It must not be able to read, make up, change, reorder or
//! repeat anything without being noticed.
//!
//! - `keys`: the kinds of key there are.
//! - `envelope`: how a message is encrypted and signed.
//! - `log`: the numbered records of an account's messages.
//! - `file`: pictures and other files.
//! - `say`: commands to the bridge, and what it says.
//! - `bridge`: the bridge's side of it all.
//! - `chat_keys`: what the PCs know, all of them the same.
//! - `line`: one PC's conversation with the bridge.
//! - `clock`: the time they go by.
//!
//! The PCs and the bridge have a **set** of keys between them: each makes its own half. Keys are
//! only ever replaced as a set, by making another. That goes the same way each time: a PC gives
//! the bridge a `Code` with its public keys and a secret, and the bridge answers with its own
//! and a MAC made with that secret (`Hello`). The first time, and after the bridge has lost its
//! disk, the user carries the code there. Otherwise it goes along in a command.

mod envelope;
mod json;

pub mod bridge;
pub mod chat_keys;
pub mod clock;
pub mod file;
pub mod keys;
pub mod line;
pub mod log;
pub mod say;

#[cfg(test)]
mod sample;
#[cfg(test)]
mod tests;

/// The version both sides have to agree on.
pub const PROTOCOL: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Changed on the way, made by somebody else, or meant for another place.
    #[error("it isn't genuine")]
    Forged,
    /// It names a key that isn't here. Another PC may have made new ones: get the chat keys from
    /// the server, and `merge` them.
    #[error("it's for or from a key that isn't here")]
    UnknownKey,
    /// Said with keys that have been replaced since.
    #[error("it's from keys that were replaced")]
    Replaced,
    /// Not in a shape this version knows.
    #[error("it can't be understood")]
    Garbled,
    #[error("it's from a newer version")]
    Newer,
    /// A record isn't the one that comes next.
    #[error("record {expected} should be next, not {got}")]
    Gap { expected: u64, got: u64 },
    /// A record doesn't follow on the one before: the server has shown somebody something else.
    #[error("it doesn't follow on what came before")]
    Split,
    /// The log was closed before this record.
    #[error("it's past the end of its log")]
    PastEnd,
    /// The log should be closed, and it isn't known yet where (`ChatKeys::close`, `begun`).
    #[error("it isn't known where this log ends")]
    NotClosed,
    #[error("it's too big")]
    TooBig,
    /// A command that came after its time.
    #[error("it came too late")]
    Late,
    /// Something that was here before.
    #[error("it was here before")]
    Again,
    /// No bridge is paired.
    #[error("there's no bridge to do this with")]
    NotPaired,
    /// The bridge hasn't been heard yet.
    #[error("the bridge isn't there")]
    Away,
}

pub type Result<T> = std::result::Result<T, Error>;
