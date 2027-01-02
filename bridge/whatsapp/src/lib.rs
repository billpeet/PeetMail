// The library's types nest deeper than the compiler looks by default.
#![recursion_limit = "256"]
//! WhatsApp, as a linked device of the user's phone, through an unofficial library
//! (whatsapp-rust). WhatsApp doesn't allow for that and could restrict a number over it, so
//! PeetMail does only what a person at a keyboard would: see line.rs, and docs/CHAT.md.
//!
//! - say.rs: what happens, in our own words. Shared with whoever keeps it.
//! - device.rs: the connection. Turns what the library says into that.
//! - line.rs: what goes out.
//! - keys.rs: the app's session files, without the keys.
//! - main.rs: a program around it, for the chat bridge.

/// A protobuf with these fields set. They can't be written out as structs: WhatsApp adds
/// fields all the time.
#[macro_export]
macro_rules! built {
    ($t:ty { $($field:ident: $value:expr),* $(,)? }) => {{
        #[allow(unused_mut)]
        let mut m = <$t>::default();
        $(m.$field = $value;)*
        m
    }};
}

pub mod device;
#[cfg(debug_assertions)]
pub mod fake;
pub mod ids;
pub mod keys;
pub mod line;
pub mod say;

pub use whatsapp_rust;

pub type Fault = Box<dyn std::error::Error + Send + Sync>;
