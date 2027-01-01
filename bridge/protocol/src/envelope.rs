//! How a message is encrypted to one key and signed with another.
//!
//! `version (1) ‖ id of the key it's for (16) ‖ id of the signer's (16) ‖ signature (64) ‖ HPKE key (32) ‖ ciphertext`
//!
//! What it is and where it belongs (the log and the record's number, say) is never in it. Both
//! sides know that, and it's part of what's encrypted and signed (`Place`). So a message put
//! somewhere else doesn't open there.

use hpke::aead::AesGcm256;
use hpke::kdf::HkdfSha256;
use hpke::kem::X25519HkdfSha256;
use hpke::{Deserializable, Kem, OpModeR, OpModeS, Serializable, single_shot_open, single_shot_seal};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use zeroize::Zeroizing;

use crate::keys::{BoxPublic, BoxSecret, Key, KeyId, SignPublic, SignSecret, decode, encode, random};
use crate::{Error, Result};

const VERSION: u8 = 1;

/// What something is and where it belongs, as bytes no other place has.
pub struct Place(Vec<u8>);

impl Place {
    pub fn new(what: &str) -> Self {
        Self(b"peetmail-bridge v1".to_vec()).and(what.as_bytes())
    }

    /// The length comes first, so that "ab", "c" isn't "a", "bc".
    pub fn and(mut self, part: &[u8]) -> Self {
        self.0.extend((part.len() as u64).to_be_bytes());
        self.0.extend(part);
        self
    }

    pub fn number(self, n: u64) -> Self {
        self.and(&n.to_be_bytes())
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    fn signed(&self, to: &KeyId, from: &KeyId, sealed: &[u8]) -> Vec<u8> {
        Self(self.0.clone()).and(&to.0).and(&from.0).and(sealed).0
    }
}

pub fn seal(place: &Place, to: &BoxPublic, by: &SignSecret, text: &[u8]) -> Result<String> {
    let key = <X25519HkdfSha256 as Kem>::PublicKey::from_bytes(to.bytes()).map_err(|_| Error::Garbled)?;
    let (enc, ct) = single_shot_seal::<AesGcm256, HkdfSha256, X25519HkdfSha256>(&OpModeS::Base, &key, place.bytes(), text, b"").map_err(|_| Error::Garbled)?;
    let sealed = [&enc.to_bytes()[..], &ct].concat();
    let (to, from) = (to.id(), by.public().id());
    Ok(encode(&[&[VERSION], &to.0[..], &from.0, &by.sign(&place.signed(&to, &from, &sealed)), &sealed].concat()))
}

struct Parts {
    to: KeyId,
    from: KeyId,
    signature: [u8; 64],
    sealed: Vec<u8>,
}

fn parts(blob: &str) -> Result<Parts> {
    let raw = decode(blob)?;
    let (&version, rest) = raw.split_first().ok_or(Error::Garbled)?;
    if version != VERSION {
        return Err(Error::Newer);
    }
    let (to, rest) = rest.split_first_chunk().ok_or(Error::Garbled)?;
    let (from, rest) = rest.split_first_chunk().ok_or(Error::Garbled)?;
    let (signature, sealed) = rest.split_first_chunk().ok_or(Error::Garbled)?;
    Ok(Parts { to: KeyId(*to), from: KeyId(*from), signature: *signature, sealed: sealed.to_vec() })
}

/// Who a message says it's from. Nothing has been checked yet: it's for finding the key to do
/// that with.
pub fn signer(blob: &str) -> Result<KeyId> {
    Ok(parts(blob)?.from)
}

/// Opens a message from the owner of `by` for the owner of `to`. `UnknownKey` if it says that
/// it's from or for somebody else.
pub fn open(place: &Place, to: &BoxSecret, by: &SignPublic, blob: &str) -> Result<Zeroizing<Vec<u8>>> {
    let p = parts(blob)?;
    if p.from != by.id() {
        return Err(Error::UnknownKey);
    }
    // Who it's from comes first: nothing else about it means anything before that.
    by.check(&place.signed(&p.to, &p.from, &p.sealed), &p.signature)?;
    if p.to != to.public().id() {
        return Err(Error::UnknownKey);
    }
    let (enc, ct) = p.sealed.split_first_chunk::<32>().ok_or(Error::Garbled)?;
    let enc = Deserializable::from_bytes(enc).map_err(|_| Error::Garbled)?;
    single_shot_open::<AesGcm256, HkdfSha256, X25519HkdfSha256>(&OpModeR::Base, &to.hpke(), &enc, place.bytes(), ct, b"").map(Zeroizing::new).map_err(|_| Error::Forged)
}

fn cipher(key: &Key) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key.bytes()).expect("a 256-bit key"))
}

/// Encrypts with a key both sides have: `version (1) ‖ nonce (12) ‖ ciphertext`.
pub fn lock(place: &Place, key: &Key, text: &[u8]) -> Vec<u8> {
    let nonce = random::<NONCE_LEN>();
    let mut out = Vec::with_capacity(1 + NONCE_LEN + text.len() + AES_256_GCM.tag_len());
    out.push(VERSION);
    out.extend(nonce);
    out.extend(text);
    let tag = cipher(key)
        .seal_in_place_separate_tag(Nonce::assume_unique_for_key(nonce), Aad::from(place.bytes()), &mut out[1 + NONCE_LEN..])
        .expect("it isn't longer than AES-GCM can take");
    out.extend(tag.as_ref());
    out
}

pub fn unlock(place: &Place, key: &Key, blob: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let (&version, rest) = blob.split_first().ok_or(Error::Garbled)?;
    if version != VERSION {
        return Err(Error::Newer);
    }
    let (nonce, ct) = rest.split_first_chunk::<NONCE_LEN>().ok_or(Error::Garbled)?;
    let mut text = Zeroizing::new(ct.to_vec());
    let length = cipher(key).open_in_place(Nonce::assume_unique_for_key(*nonce), Aad::from(place.bytes()), &mut text).map_err(|_| Error::Forged)?.len();
    text.truncate(length);
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_opens_for_who_its_for_where_it_belongs() {
        let (to, by) = (BoxSecret::generate(), SignSecret::generate());
        let place = || Place::new("test").and(b"a").number(1);
        let blob = seal(&place(), &to.public(), &by, b"hi").unwrap();
        assert_eq!(signer(&blob), Ok(by.public().id()));
        assert_eq!(&open(&place(), &to, &by.public(), &blob).unwrap()[..], b"hi");
        assert_eq!(open(&Place::new("test").and(b"a").number(2), &to, &by.public(), &blob), Err(Error::Forged), "another place");
        assert_eq!(open(&place(), &to, &SignSecret::generate().public(), &blob), Err(Error::UnknownKey), "another sender");
        assert_eq!(open(&place(), &BoxSecret::generate(), &by.public(), &blob), Err(Error::UnknownKey), "for somebody else");
        // Somebody else who says that they're the sender.
        let mut raw = decode(&seal(&place(), &to.public(), &SignSecret::generate(), b"hi").unwrap()).unwrap();
        raw[17..33].copy_from_slice(&by.public().id().0);
        assert_eq!(open(&place(), &to, &by.public(), &encode(&raw)), Err(Error::Forged));
    }

    #[test]
    fn no_byte_of_it_can_be_changed_or_left_out() {
        let (to, by) = (BoxSecret::generate(), SignSecret::generate());
        let place = Place::new("test");
        let raw = decode(&seal(&place, &to.public(), &by, b"hi").unwrap()).unwrap();
        for i in 0..raw.len() {
            let mut bad = raw.clone();
            bad[i] ^= 1;
            assert!(open(&place, &to, &by.public(), &encode(&bad)).is_err(), "byte {i}");
            assert!(open(&place, &to, &by.public(), &encode(&raw[..i])).is_err(), "cut at {i}");
        }
        let key = Key::generate();
        let raw = lock(&place, &key, b"hi");
        assert_eq!(&unlock(&place, &key, &raw).unwrap()[..], b"hi");
        for i in 0..raw.len() {
            let mut bad = raw.clone();
            bad[i] ^= 1;
            assert!(unlock(&place, &key, &bad).is_err(), "byte {i}");
            assert!(unlock(&place, &key, &raw[..i]).is_err(), "cut at {i}");
        }
        assert!(unlock(&Place::new("other"), &key, &raw).is_err());
        assert!(unlock(&place, &Key::generate(), &raw).is_err());
    }

    #[test]
    fn places_made_of_different_parts_differ() {
        let all = [Place::new("ab").and(b"c"), Place::new("a").and(b"bc"), Place::new("abc"), Place::new("ab").and(b"c").and(b""), Place::new("ab").number(99)];
        for (i, a) in all.iter().enumerate() {
            assert!(all[i + 1..].iter().all(|b| a.bytes() != b.bytes()));
        }
    }
}
