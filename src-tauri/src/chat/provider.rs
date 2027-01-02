//! What a chat service does for PeetMail. The commands (mod.rs) and the store know nothing
//! of any one of them; each is a module of its own (teams/) that's reached from here.
//!
//! To add one: a variant here, and the compiler points at everything it has to answer, but
//! for two: `accounts` and `AccountId::from_str` have to be told about it by hand. Its
//! messages go into the store like any other's, whether PeetMail fetches them (Teams) or the
//! service hands them over as they arrive.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use super::model::{Chat, Edited, Message, Outgoing, Person};
use super::store::Before;
use super::teams;
#[cfg(desktop)]
use super::{signal, whatsapp};
use crate::error::{AppError, Result};
use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Provider {
    Teams,
    #[cfg(desktop)]
    #[serde(rename = "whatsapp")]
    WhatsApp,
    #[cfg(desktop)]
    Signal,
}

/// An account at a service, as the window names it: "teams:3". The number is the service's
/// own business; for Teams it's the mail account's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct AccountId {
    pub provider: Provider,
    pub id: i64,
}

impl fmt::Display for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let provider = match self.provider {
            Provider::Teams => "teams",
            #[cfg(desktop)]
            Provider::WhatsApp => "whatsapp",
            #[cfg(desktop)]
            Provider::Signal => "signal",
        };
        write!(f, "{provider}:{}", self.id)
    }
}

impl FromStr for AccountId {
    type Err = AppError;

    fn from_str(s: &str) -> Result<Self> {
        match s.split_once(':').map(|(provider, id)| (provider, id.parse())) {
            Some(("teams", Ok(id))) => Ok(Self::teams(id)),
            #[cfg(desktop)]
            Some(("whatsapp", Ok(id))) => Ok(Self { provider: Provider::WhatsApp, id }),
            #[cfg(desktop)]
            Some(("signal", Ok(id))) => Ok(Self { provider: Provider::Signal, id }),
            _ => Err(AppError::Other("no such chat account".into())),
        }
    }
}

impl From<AccountId> for String {
    fn from(id: AccountId) -> Self {
        id.to_string()
    }
}

impl TryFrom<String> for AccountId {
    type Error = AppError;

    fn try_from(s: String) -> Result<Self> {
        s.parse()
    }
}

/// An account the window can show.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatAccount {
    pub id: AccountId,
    pub provider: Provider,
    /// What the user knows it by: an address, say.
    pub name: String,
    /// There's something to show: PeetMail may read its chats, or has them.
    pub connected: bool,
    /// The service doesn't know PeetMail (any more). Connecting starts from scratch.
    pub unlinked: bool,
    /// Chats with something new in the inbox.
    pub unread: u32,
    /// It comes through the chat bridge: unlinking it does so for every PC.
    pub bridged: bool,
    /// This PC is linked itself, and there's a chat bridge it could use.
    pub bridgeable: bool,
}

/// Every account there is, connected or not. Local: no network.
pub async fn accounts(state: &AppState) -> Result<Vec<ChatAccount>> {
    #[cfg_attr(mobile, allow(unused_mut))]
    let mut all = teams::accounts(state).await?;
    #[cfg(desktop)]
    {
        all.extend(whatsapp::accounts(state)?);
        all.extend(signal::accounts(state)?);
    }
    Ok(all)
}

/// The services a phone can be linked for.
#[cfg(desktop)]
pub fn linkable() -> Vec<Provider> {
    let signal = signal::offered().then_some(Provider::Signal);
    std::iter::once(Provider::WhatsApp).chain(signal).collect()
}

/// Links a phone. `chat-link` events with the number this returns say how it goes: the code to
/// scan, then the account.
#[cfg(desktop)]
pub fn link(app: &AppHandle, provider: Provider) -> Result<i64> {
    match provider {
        Provider::Teams => Err(AppError::Other("Teams isn't linked to a phone".into())),
        Provider::WhatsApp => whatsapp::link(app),
        Provider::Signal => signal::link(app),
    }
}

/// Gives up linking a phone, whichever service it's for: the numbers are shared.
#[cfg(desktop)]
pub fn cancel_link(id: i64) {
    whatsapp::cancel(id);
    signal::cancel(id);
}

impl AccountId {
    pub const fn teams(id: i64) -> Self {
        Self { provider: Provider::Teams, id }
    }

    /// How the store knows it. Ids can be reused after a sign-out, so it isn't by those. A key
    /// says whether what's stored is a copy or all there is: see `store::COPIES`.
    pub fn key(self, state: &AppState) -> Result<String> {
        match self.provider {
            Provider::Teams => teams::key_of(state, self.id),
            #[cfg(desktop)]
            Provider::WhatsApp => whatsapp::key_of(state, self.id),
            #[cfg(desktop)]
            Provider::Signal => signal::key_of(state, self.id),
        }
    }

    /// The account the store knows by this key, if it's still here.
    pub fn by_key(state: &AppState, key: &str) -> Option<Self> {
        #[cfg(desktop)]
        if let Some(a) = state.chats.all_links().ok()?.into_iter().find(|a| a.acct == key) {
            let provider = if key.starts_with(signal::SERVICE) { Provider::Signal } else { Provider::WhatsApp };
            return Some(Self { provider, id: a.id });
        }
        teams::by_key(state, key).map(Self::teams)
    }

    /// Takes PeetMail off the phone's list of linked devices, and with `forget` the account's
    /// messages off this PC. Returns what the user still has to do, if anything.
    #[cfg(desktop)]
    pub async fn unlink(self, app: &AppHandle, state: &AppState, forget: bool) -> Result<Option<String>> {
        match self.provider {
            Provider::Teams => Err(AppError::Other("that account isn't linked to a phone".into())),
            Provider::WhatsApp => whatsapp::unlink(app, state, self.id, forget).await,
            Provider::Signal => signal::unlink(app, state, self.id, forget).await,
        }
    }

    /// Asks the user for access.
    pub async fn connect(self, app: AppHandle, state: State<'_, AppState>) -> Result<()> {
        match self.provider {
            Provider::Teams => teams::connect(app, state, self.id).await,
            #[cfg(desktop)]
            Provider::WhatsApp => whatsapp::connect(&app, &state, self.id).await,
            #[cfg(desktop)]
            Provider::Signal => signal::connect(&app, &state, self.id).await,
        }
    }

    /// Brings the list of chats in the store up to date. Returns where older ones are.
    pub async fn refresh(self, state: &AppState) -> Result<Option<String>> {
        match self.provider {
            Provider::Teams => teams::refresh(state, self.id).await,
            // It's all here already.
            #[cfg(desktop)]
            Provider::WhatsApp => Ok(None),
            #[cfg(desktop)]
            Provider::Signal => Ok(None),
        }
    }

    /// Puts chats further back in the store, from where `refresh` said they are. Returns
    /// where those before them are.
    pub async fn more_chats(self, state: &AppState, next: &str) -> Result<Option<String>> {
        match self.provider {
            Provider::Teams => teams::more_chats(state, self.id, next).await,
            // It's all here already.
            #[cfg(desktop)]
            Provider::WhatsApp => Ok(None),
            #[cfg(desktop)]
            Provider::Signal => Ok(None),
        }
    }

    /// Brings a chat's messages in the store up to date.
    pub async fn fetch(self, state: &AppState, chat_id: &str) -> Result<()> {
        match self.provider {
            Provider::Teams => teams::fetch(state, self.id, chat_id).await,
            #[cfg(desktop)]
            Provider::WhatsApp => whatsapp::fetch(state, self.id, chat_id).await,
            #[cfg(desktop)]
            Provider::Signal => Ok(()),
        }
    }

    /// Puts the page before a message in the store.
    pub async fn fetch_older(self, state: &AppState, chat_id: &str, before: &Before) -> Result<()> {
        match self.provider {
            Provider::Teams => teams::fetch_older(state, self.id, chat_id, before).await,
            // It's all here already.
            #[cfg(desktop)]
            Provider::WhatsApp => Ok(()),
            #[cfg(desktop)]
            Provider::Signal => Ok(()),
        }
    }

    /// Whether the service would take a message. Asked before it's queued.
    pub fn check(self, message: &Outgoing) -> Result<()> {
        match self.provider {
            Provider::Teams => teams::check(message),
            #[cfg(desktop)]
            Provider::WhatsApp => whatsapp::check(message),
            #[cfg(desktop)]
            Provider::Signal => signal::check(message),
        }
    }

    /// Sends a message, and returns it as the service has it. `id` is its own in the outbox:
    /// the same one again is the same message.
    pub async fn post(self, state: &AppState, chat_id: &str, id: &str, message: &Outgoing) -> Result<Message> {
        match self.provider {
            Provider::Teams => {
                let _ = id;
                teams::post(state, self.id, chat_id, message).await
            }
            #[cfg(desktop)]
            Provider::WhatsApp => whatsapp::post(state, self.id, chat_id, id, message).await,
            #[cfg(desktop)]
            Provider::Signal => signal::post(state, self.id, chat_id, id, message).await,
        }
    }

    pub async fn edit(self, state: &AppState, chat_id: &str, message_id: &str, text: &str) -> Result<Edited> {
        match self.provider {
            Provider::Teams => teams::edit(state, self.id, chat_id, message_id, text).await,
            #[cfg(desktop)]
            Provider::WhatsApp => whatsapp::edit(state, self.id, chat_id, message_id, text).await,
            #[cfg(desktop)]
            Provider::Signal => signal::edit(state, self.id, chat_id, message_id, text).await,
        }
    }

    /// Deletes one of my messages for everyone, or brings it back.
    pub async fn delete(self, state: &AppState, chat_id: &str, message_id: &str, undo: bool) -> Result<()> {
        match self.provider {
            Provider::Teams => teams::delete(state, self.id, chat_id, message_id, undo).await,
            #[cfg(desktop)]
            Provider::WhatsApp => whatsapp::delete(state, self.id, chat_id, message_id, undo).await,
            #[cfg(desktop)]
            Provider::Signal => signal::delete(state, self.id, chat_id, message_id, undo).await,
        }
    }

    pub async fn react(self, state: &AppState, chat_id: &str, message_id: &str, emoji: &str, on: bool) -> Result<()> {
        match self.provider {
            Provider::Teams => teams::react(state, self.id, chat_id, message_id, emoji, on).await,
            #[cfg(desktop)]
            Provider::WhatsApp => whatsapp::react(state, self.id, chat_id, message_id, emoji, on).await,
            #[cfg(desktop)]
            Provider::Signal => signal::react(state, self.id, chat_id, message_id, emoji, on).await,
        }
    }

    /// Tells the service a chat is read or unread.
    pub async fn mark(self, state: &AppState, chat_id: &str, unread: bool) -> Result<()> {
        match self.provider {
            Provider::Teams => teams::mark(state, self.id, chat_id, unread).await,
            #[cfg(desktop)]
            Provider::WhatsApp => whatsapp::mark(state, self.id, chat_id, unread).await,
            #[cfg(desktop)]
            Provider::Signal => signal::mark(state, self.id, chat_id, unread).await,
        }
    }

    /// People to start a chat with.
    pub async fn people(self, state: &AppState, query: &str) -> Result<Vec<Person>> {
        match self.provider {
            Provider::Teams => teams::people(state, self.id, query).await,
            #[cfg(desktop)]
            Provider::WhatsApp => whatsapp::people(state, self.id, query).await,
            #[cfg(desktop)]
            Provider::Signal => signal::people(state, self.id, query).await,
        }
    }

    /// Starts a chat, or finds the one there already is with one person.
    pub async fn create(self, state: &AppState, people: Vec<Person>, topic: Option<&str>) -> Result<Chat> {
        match self.provider {
            Provider::Teams => teams::create(state, self.id, people, topic).await,
            #[cfg(desktop)]
            Provider::WhatsApp => whatsapp::create(state, self.id, people, topic).await,
            #[cfg(desktop)]
            Provider::Signal => signal::create(state, self.id, people, topic).await,
        }
    }

    /// Whether a picture in a message is kept by the service. Others are somewhere on the web.
    pub fn keeps_picture(self, url: &str) -> bool {
        match self.provider {
            Provider::Teams => teams::keeps_picture(url),
            #[cfg(desktop)]
            Provider::WhatsApp => whatsapp::keeps_picture(url),
            #[cfg(desktop)]
            Provider::Signal => signal::keeps_picture(url),
        }
    }

    /// The id a chat goes by now. It can change while something is on its way.
    pub fn now(self, state: &AppState, acct: &str, chat_id: &str) -> Result<String> {
        match self.provider {
            Provider::Teams => {
                let _ = (state, acct);
                Ok(chat_id.into())
            }
            #[cfg(desktop)]
            Provider::WhatsApp => state.chats.chat_id_now(acct, chat_id),
            #[cfg(desktop)]
            Provider::Signal => state.chats.chat_id_now(acct, chat_id),
        }
    }

    /// Stores a picture that `keeps_picture`.
    pub fn keep_picture(self, state: &AppState, acct: &str, url: &str, kind: &str, data: &[u8]) -> Result<()> {
        match self.provider {
            Provider::Teams => state.chats.save_picture(acct, url, kind, data, super::now()),
            #[cfg(desktop)]
            Provider::WhatsApp => whatsapp::keep_picture(state, acct, url, kind, data),
            #[cfg(desktop)]
            Provider::Signal => signal::keep_picture(state, acct, url, kind, data),
        }
    }

    /// A copy of the file in a message is about to be in this folder: it goes when the message does.
    pub fn opened(self, state: &AppState, chat_id: &str, message_id: &str, folder: &std::path::Path) -> Result<()> {
        match self.provider {
            Provider::Teams => {
                let _ = (state, chat_id, message_id, folder);
                Ok(())
            }
            #[cfg(desktop)]
            Provider::WhatsApp => state.chats.opened(&self.key(state)?, chat_id, message_id, &folder.to_string_lossy()),
            #[cfg(desktop)]
            Provider::Signal => state.chats.opened(&self.key(state)?, chat_id, message_id, &folder.to_string_lossy()),
        }
    }

    /// What the nth file in a message is called. Local: no network.
    pub fn file_name(self, state: &AppState, chat_id: &str, message_id: &str, n: usize) -> Result<String> {
        match self.provider {
            Provider::Teams => {
                let _ = (state, chat_id, message_id, n);
                Err(AppError::Other("Teams keeps its files in OneDrive".into()))
            }
            #[cfg(desktop)]
            Provider::WhatsApp => whatsapp::file_name(state, self.id, chat_id, message_id),
            #[cfg(desktop)]
            Provider::Signal => signal::file_name(state, self.id, chat_id, message_id, n),
        }
    }

    /// The nth file in a message, when the service keeps it. WhatsApp never has more than one.
    pub async fn file(self, state: &AppState, chat_id: &str, message_id: &str, n: usize) -> Result<Vec<u8>> {
        match self.provider {
            Provider::Teams => {
                let _ = (state, chat_id, message_id, n);
                Err(AppError::Other("Teams keeps its files in OneDrive".into()))
            }
            #[cfg(desktop)]
            Provider::WhatsApp => whatsapp::file(state, self.id, chat_id, message_id).await,
            #[cfg(desktop)]
            Provider::Signal => signal::file(state, self.id, chat_id, message_id, n).await,
        }
    }

    /// The bytes of a picture the service keeps.
    pub async fn picture(self, state: &AppState, url: &str) -> Result<Vec<u8>> {
        match self.provider {
            Provider::Teams => teams::picture(state, self.id, url).await,
            #[cfg(desktop)]
            Provider::WhatsApp => whatsapp::picture(state, self.id, url).await,
            #[cfg(desktop)]
            Provider::Signal => signal::picture(state, self.id, url).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_goes_to_the_window_and_back_by_its_name() {
        let id = AccountId::teams(3);
        assert_eq!(serde_json::to_value(id).unwrap(), "teams:3");
        assert_eq!(serde_json::from_value::<AccountId>("teams:3".into()).unwrap(), id);
        #[cfg(desktop)]
        {
            assert_eq!(serde_json::from_value::<AccountId>("whatsapp:1".into()).unwrap().to_string(), "whatsapp:1");
            assert_eq!(serde_json::to_value(Provider::WhatsApp).unwrap(), "whatsapp");
            assert_eq!(serde_json::from_value::<AccountId>("signal:2".into()).unwrap().to_string(), "signal:2");
            assert_eq!(serde_json::to_value(Provider::Signal).unwrap(), "signal");
        }
        for bad in ["3", "teams:", "teams:x", "carrier-pigeon:3", ""] {
            assert!(serde_json::from_value::<AccountId>(bad.into()).is_err(), "{bad}");
        }
    }
}
