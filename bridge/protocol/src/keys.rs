//! The kinds of key. Secret ones don't show in debug output and are wiped when dropped.

use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hpke::kem::X25519HkdfSha256;
use hpke::{Deserializable, Kem, Serializable};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use ring::{digest, hmac};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use zeroize::Zeroizing;

use crate::{Error, Result};

pub(crate) fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    getrandom::fill(&mut b).expect("the system has random numbers");
    b
}

pub(crate) fn encode(b: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(b)
}

pub(crate) fn decode(text: &str) -> Result<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).map_err(|_| Error::Garbled)
}

/// A fresh name nobody can guess.
pub fn new_id() -> String {
    encode(&random::<16>())
}

/// 32 bytes, base64url in JSON.
macro_rules! bytes32 {
    ($name:ident) => {
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
                s.serialize_str(&Zeroizing::new(encode(&self.0[..])))
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
                let text = Zeroizing::new(String::deserialize(d)?);
                let raw = Zeroizing::new(decode(&text).map_err(de::Error::custom)?);
                let raw: [u8; 32] = raw.as_slice().try_into().map_err(|_| de::Error::custom("a key has the wrong length"))?;
                Ok(Self(raw.into()))
            }
        }
    };
}

macro_rules! secret {
    ($name:ident) => {
        #[derive(Clone, PartialEq, Eq)]
        pub struct $name(Zeroizing<[u8; 32]>);

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "(..)"))
            }
        }

        bytes32!($name);
    };
}

macro_rules! public {
    ($name:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct $name([u8; 32]);

        impl $name {
            pub fn id(&self) -> KeyId {
                KeyId::of(&self.0)
            }

            pub(crate) fn bytes(&self) -> &[u8; 32] {
                &self.0
            }
        }

        bytes32!($name);
    };
}

/// Which key something was made for: the start of the key's SHA-256.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyId(pub(crate) [u8; 16]);

impl KeyId {
    fn of(key: &[u8]) -> Self {
        let hash = digest::digest(&digest::SHA256, key);
        Self(hash.as_ref()[..16].try_into().expect("a hash is longer than this"))
    }
}

impl Serialize for KeyId {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for KeyId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let raw = decode(&String::deserialize(d)?).map_err(de::Error::custom)?;
        Ok(Self(raw.try_into().map_err(|_| de::Error::custom("a key's id has the wrong length"))?))
    }
}

secret!(Key);
secret!(BoxSecret);
secret!(SignSecret);
public!(BoxPublic);
public!(SignPublic);

/// For encrypting and for MACs, by whoever has it.
impl Key {
    pub fn generate() -> Self {
        Self(random().into())
    }

    /// One that was worked out from another, such as the sync account's master key.
    pub fn from_bytes(raw: [u8; 32]) -> Self {
        Self(raw.into())
    }

    /// Gives nothing away: the key is random, and far too long to guess.
    pub fn id(&self) -> KeyId {
        KeyId::of(&self.0[..])
    }

    pub(crate) fn bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub(crate) fn mac(&self, text: &[u8]) -> String {
        encode(hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &self.0[..]), text).as_ref())
    }

    pub(crate) fn check_mac(&self, text: &[u8], mac: &str) -> Result<()> {
        hmac::verify(&hmac::Key::new(hmac::HMAC_SHA256, &self.0[..]), text, &decode(mac)?).map_err(|_| Error::Forged)
    }
}

/// For reading what was encrypted to its public half.
impl BoxSecret {
    pub fn generate() -> Self {
        Self(Zeroizing::new(X25519HkdfSha256::gen_keypair().0.to_bytes().into()))
    }

    pub(crate) fn hpke(&self) -> <X25519HkdfSha256 as Kem>::PrivateKey {
        Deserializable::from_bytes(&self.0[..]).expect("any 32 bytes are an X25519 key")
    }

    pub fn public(&self) -> BoxPublic {
        BoxPublic(X25519HkdfSha256::sk_to_pk(&self.hpke()).to_bytes().into())
    }
}

/// For showing who something is from.
impl SignSecret {
    pub fn generate() -> Self {
        Self(random().into())
    }

    fn pair(&self) -> Ed25519KeyPair {
        Ed25519KeyPair::from_seed_unchecked(&self.0[..]).expect("any 32 bytes are an Ed25519 seed")
    }

    pub fn public(&self) -> SignPublic {
        SignPublic(self.pair().public_key().as_ref().try_into().expect("an Ed25519 key is 32 bytes"))
    }

    pub(crate) fn sign(&self, text: &[u8]) -> [u8; 64] {
        self.pair().sign(text).as_ref().try_into().expect("an Ed25519 signature is 64 bytes")
    }
}

impl SignPublic {
    pub(crate) fn check(&self, text: &[u8], signature: &[u8]) -> Result<()> {
        UnparsedPublicKey::new(&ED25519, self.0).verify(text, signature).map_err(|_| Error::Forged)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_survive_json_and_secrets_dont_show() {
        let (a, b, c) = (Key::generate(), BoxSecret::generate(), SignSecret::generate());
        let text = serde_json::to_string(&(&a, &b, &c, b.public(), c.public(), a.id())).unwrap();
        let back: (Key, BoxSecret, SignSecret, BoxPublic, SignPublic, KeyId) = serde_json::from_str(&text).unwrap();
        assert!(back == (a.clone(), b.clone(), c.clone(), b.public(), c.public(), a.id()));
        assert_eq!(format!("{a:?} {b:?} {c:?}"), "Key(..) BoxSecret(..) SignSecret(..)");
        assert!(serde_json::from_str::<Key>("\"AAAA\"").is_err(), "too short");
        assert_ne!(new_id(), new_id());
    }
}
