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
//! - `say`: commands to the bridge, and what it answers.
//! - `chat_keys`: everything the PCs know, and replacing it.
//! - `bridge`: what the bridge itself knows.
//! - `pairing`: how the bridge and the PCs get each other's keys.
//! - `unlock`: how a bridge that has restarted gets at its own files.
//! - `file`: pictures and other files.

mod envelope;
mod json;

pub mod bridge;
pub mod chat_keys;
pub mod file;
pub mod keys;
pub mod log;
pub mod pairing;
pub mod say;
pub mod unlock;

/// The version both sides have to agree on.
pub const PROTOCOL: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Changed on the way, made by somebody else, or meant for another place.
    #[error("it isn't genuine")]
    Forged,
    /// Genuine as far as can be told, but for a key that isn't here.
    #[error("it's for a key that isn't here")]
    UnknownKey,
    /// Not in a shape this version knows.
    #[error("it can't be understood")]
    Garbled,
    #[error("it's from a newer version")]
    Newer,
    /// A record isn't the one that comes next.
    #[error("record {expected} should be next, not {got}")]
    Gap { expected: u64, got: u64 },
    #[error("it's too big")]
    TooBig,
    /// A command that came after its time.
    #[error("it came too late")]
    Late,
    /// A command that was here before.
    #[error("it was here before")]
    Again,
    /// Nobody is pairing a bridge, or none is paired.
    #[error("there's no bridge to do this with")]
    NotPaired,
}

pub type Result<T> = std::result::Result<T, Error>;
