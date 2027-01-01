//! JSON with the version in it. Something newer is told apart from something broken.
//!
//! The version in a message is the one it takes to understand it, not the newest there is: an app
//! and a bridge that aren't updated at the same moment have to go on talking. So a field that's
//! added gets a default and changes nothing here. Another kind of event or command is a new
//! `PROTOCOL`, and only messages with that in them say so. `Unlock` always stays at 1: a bridge
//! that can't be unlocked can't say that it needs updating either.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{Error, PROTOCOL, Result};

/// What it takes to understand everything there is so far.
const NEEDS: u32 = 1;

#[derive(Serialize)]
struct Written<'a, T> {
    v: u32,
    is: &'a T,
}

#[derive(Deserialize)]
struct Version {
    v: u32,
}

#[derive(Deserialize)]
struct Found<T> {
    is: T,
}

pub fn write<T: Serialize>(body: &T) -> Zeroizing<Vec<u8>> {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0 += b.len();
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let (all, mut length) = (Written { v: NEEDS, is: body }, Count(0));
    serde_json::to_writer(&mut length, &all).expect("our own types are JSON");
    // All the room it needs at once: a buffer that grows leaves copies of secrets behind.
    let mut text = Zeroizing::new(Vec::with_capacity(length.0));
    serde_json::to_writer(&mut *text, &all).expect("our own types are JSON");
    text
}

pub fn read<T: DeserializeOwned>(text: &[u8]) -> Result<T> {
    let Version { v } = serde_json::from_slice(text).map_err(|_| Error::Garbled)?;
    if v > PROTOCOL {
        return Err(Error::Newer);
    }
    serde_json::from_slice(text).map(|Found { is }| is).map_err(|_| Error::Garbled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn something_newer_is_told_from_something_broken() {
        assert_eq!(read::<i32>(&write(&5)), Ok(5));
        assert_eq!(read::<i32>(br#"{"v":2,"is":{"new":"shape"}}"#), Err(Error::Newer));
        assert_eq!(read::<i32>(br#"{"v":1,"is":"five"}"#), Err(Error::Garbled));
        assert_eq!(read::<i32>(b"5"), Err(Error::Garbled));
    }
}
