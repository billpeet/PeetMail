//! What an agent names: a message, a draft, a chat. Anybody can make one up, so it can't be
//! read here. Only what implements `Gate` gets at it, and in PeetMail that's `agent::Access`
//! alone. An operation that forgot to check has nothing to pass on, and doesn't compile.

use std::convert::Infallible;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Checks what it opens. To implement it anywhere else is to go around the check.
pub trait Gate {}

macro_rules! ids {
    ($($(#[$doc:meta])* $name:ident)*) => { $(
        $(#[$doc])*
        #[derive(Clone, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn open(&self, _: &impl Gate) -> &str {
                &self.0
            }
        }

        impl FromStr for $name {
            type Err = Infallible;
            fn from_str(s: &str) -> Result<Self, Infallible> {
                Ok(Self(s.into()))
            }
        }

        // A request can end up in a log or an error.
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "(…)"))
            }
        }
    )* };
}

ids! {
    /// A mail account: `mail:1`.
    Mail
    /// `msg:12`.
    Message
    /// `draft:3`.
    Draft
    /// `folder:4`, or a Gmail label: `label:2`.
    Folder
    /// Something an agent changed: `step:7`.
    Step
    /// Something the user was asked to send: `k4f9x2`.
    Asked
    /// `teams:1`, `whatsapp:2`, `signal:3`.
    ChatAccount
    /// Its account, then the service's own id for it: `teams:1/19:…`.
    Chat
    /// A message of a chat that's named beside it.
    ChatMessage
}
