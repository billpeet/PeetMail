//! Pictures and other files: in pieces, each encrypted with a key that's only for this file.
//! Whoever has the `StoredFile` can read it, so that's only ever sent encrypted.

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::envelope::{self, Place};
use crate::keys::{Key, new_id};
use crate::{Error, Result};

/// What goes in a piece. Encrypted it still fits in one request to the sync server (4 MB).
pub const PIECE: u64 = 3 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredFile {
    pub id: String,
    key: Key,
    pub size: u64,
}

impl StoredFile {
    pub fn new(size: u64) -> Self {
        Self { id: new_id(), key: Key::generate(), size }
    }

    pub fn pieces(&self) -> u64 {
        self.size.div_ceil(PIECE)
    }

    /// How much of the file is in piece `n`. None when there's no such piece.
    fn length(&self, n: u64) -> Option<u64> {
        (n < self.pieces()).then(|| PIECE.min(self.size - n * PIECE))
    }

    /// Encrypts something that's in memory anyway, in one go.
    pub fn of(data: &[u8]) -> (Self, Vec<Vec<u8>>) {
        let f = Self::new(data.len() as u64);
        let pieces = data.chunks(PIECE as usize).zip(0..).map(|(piece, n)| envelope::lock(&f.place(n), &f.key, piece)).collect();
        (f, pieces)
    }

    fn place(&self, n: u64) -> Place {
        Place::new("file").and(self.id.as_bytes()).number(n)
    }

    /// Encrypts piece `n`, which has to be as long as it should be.
    pub fn seal(&self, n: u64, piece: &[u8]) -> Result<Vec<u8>> {
        if self.length(n) != Some(piece.len() as u64) {
            return Err(Error::Garbled);
        }
        Ok(envelope::lock(&self.place(n), &self.key, piece))
    }

    pub fn open(&self, n: u64, blob: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        let piece = envelope::unlock(&self.place(n), &self.key, blob)?;
        if self.length(n) == Some(piece.len() as u64) { Ok(piece) } else { Err(Error::Garbled) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_comes_back_whole_and_in_order() {
        let data: Vec<u8> = (0..PIECE + 10).map(|i| (i % 251) as u8).collect();
        let f = StoredFile::new(data.len() as u64);
        let sealed: Vec<Vec<u8>> = data.chunks(PIECE as usize).enumerate().map(|(n, p)| f.seal(n as u64, p).unwrap()).collect();
        let (whole, pieces) = StoredFile::of(&data);
        assert!(whole.open(1, &pieces[1]).unwrap()[..] == data[PIECE as usize..]);
        assert_eq!((f.pieces(), sealed.len()), (2, 2));
        assert!(sealed[0].len() < 4_000_000);
        let back: Vec<u8> = (0..2).flat_map(|n| f.open(n, &sealed[n as usize]).unwrap().to_vec()).collect();
        assert!(back == data);

        assert_eq!(f.open(0, &sealed[1]), Err(Error::Forged), "the other piece");
        assert_eq!(StoredFile::new(f.size).open(0, &sealed[0]), Err(Error::Forged), "another file");
        assert_eq!(f.seal(1, b"short"), Err(Error::Garbled));
        assert_eq!(f.seal(2, b""), Err(Error::Garbled), "there's no third");
        assert_eq!(StoredFile::new(0).pieces(), 0);
        assert_eq!(StoredFile::new(PIECE).pieces(), 1);
    }
}
