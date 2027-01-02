//! Which accounts agents may use, and the one way from an id an agent gave to something in
//! PeetMail. Whatever isn't there and whatever an agent may not know of get the same answer.

use peetmail_cli::ids::{self, Gate};
use peetmail_cli::{Code, Failure};
use rusqlite::{Connection, OptionalExtension};

use crate::chat::AccountId;
use crate::db;
use crate::error::Result;
use crate::state::AppState;

/// "1" when agents may use PeetMail at all.
pub const KEY_AGENT_ACCESS: &str = "agent_access";
/// `agent_mail:<account>`: "1" for a ticked mail account.
const MAIL: &str = "agent_mail:";
/// `agent_chat:<service>:<number>`: a ticked chat account, as the store knows it. Were its
/// number ever another account's, that one isn't ticked.
const CHAT: &str = "agent_chat:";

type Opened<T> = std::result::Result<T, Failure>;

#[derive(Debug, PartialEq)]
pub struct Access {
    mail: Vec<i64>,
    chats: Vec<ChatAccount>,
}

/// A ticked chat account, and its key in the store.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatAccount {
    pub id: AccountId,
    pub acct: String,
}

/// A message, and where it is. `folder`: the role of its folder.
#[derive(Debug, PartialEq)]
pub struct Message {
    pub id: i64,
    pub account: i64,
    pub conversation: String,
    pub folder: Option<String>,
}

impl Gate for Access {}

fn not_found(what: &str) -> Failure {
    Failure::new(Code::NotFound, format!("There's no such {what}. It may be gone, or in an account agents may not use."))
}

/// `msg:12`'s 12.
fn number(id: &str, kind: &str) -> Option<i64> {
    id.strip_prefix(kind)?.strip_prefix(':')?.parse().ok()
}

impl Access {
    /// As the user has it now. None: it's off. Asked for each request, never kept.
    pub fn load(state: &AppState) -> Result<Option<Self>> {
        // Debug builds have no setting for it yet: "mail:1,teams:1", or "all".
        let given = crate::testenv::get("PEETMAIL_AGENTS");
        let (on, ticked, accounts) = state.db.with(|c| {
            let ticked = [MAIL, CHAT].map(|p| db::settings_with_prefix(c, p));
            let [mail, chats] = ticked;
            Ok((db::get_setting(c, KEY_AGENT_ACCESS)?.as_deref() == Some("1"), (mail?, chats?), db::list_accounts(c)?))
        })?;
        if !on && given.is_none() {
            return Ok(None);
        }
        let given: Option<Vec<&str>> = given.as_deref().map(|g| g.split(',').map(str::trim).collect());
        let named = |name: &str| given.as_ref().map(|g| g.iter().any(|g| *g == "all" || *g == name));

        let mail = accounts.iter().map(|a| a.id).filter(|id| named(&format!("mail:{id}")).unwrap_or_else(|| ticked.0.iter().any(|(k, v)| *k == id.to_string() && v == "1"))).collect();
        let teams = accounts.iter().filter(|a| a.provider == "microsoft" && a.shared_via.is_none()).map(|a| AccountId::teams(a.id));
        let chats = teams
            .chain(crate::chat::linked(state)?)
            .filter_map(|id| Some(ChatAccount { id, acct: id.key(state).ok()? }))
            .filter(|a| named(&a.id.to_string()).unwrap_or_else(|| ticked.1.iter().any(|(k, v)| *k == a.id.to_string() && *v == a.acct)))
            .collect();
        Ok(Some(Self { mail, chats }))
    }

    pub fn is_empty(&self) -> bool {
        self.mail.is_empty() && self.chats.is_empty()
    }

    pub fn allows_mail(&self, account: i64) -> bool {
        self.mail.contains(&account)
    }

    /// Every mail account, or the one that's named.
    pub fn mail(&self, one: Option<&ids::Mail>) -> Opened<Vec<i64>> {
        let Some(one) = one else { return Ok(self.mail.clone()) };
        number(one.open(self), "mail").filter(|id| self.allows_mail(*id)).map(|id| vec![id]).ok_or_else(|| not_found("mail account"))
    }

    pub fn message(&self, c: &Connection, id: &ids::Message) -> Opened<Message> {
        let found = number(id.open(self), "msg").map(|id| {
            c.query_row("SELECT m.id, m.account_id, m.conversation_id, f.role FROM messages m JOIN folders f ON f.id = m.folder_id WHERE m.id = ?1", [id], |r| {
                Ok(Message { id: r.get(0)?, account: r.get(1)?, conversation: r.get(2)?, folder: r.get(3)? })
            })
            .optional()
        });
        found.transpose().map_err(crate::error::AppError::from)?.flatten().filter(|m| self.allows_mail(m.account)).ok_or_else(|| not_found("message"))
    }

    /// A saved draft. One that's on its way out isn't one any more.
    pub fn draft(&self, c: &Connection, id: &ids::Draft) -> Opened<i64> {
        let found = number(id.open(self), "draft").map(|id| crate::drafts::get(c, id)).transpose()?.flatten();
        found.filter(|d| self.allows_mail(d.account_id) && !d.hidden).map(|d| d.id).ok_or_else(|| not_found("draft"))
    }

    /// Every chat account, or the one that's named.
    pub fn chats(&self, one: Option<&ids::ChatAccount>) -> Opened<Vec<ChatAccount>> {
        let Some(one) = one else { return Ok(self.chats.clone()) };
        self.chat_account(one.open(self)).map(|a| vec![a]).ok_or_else(|| not_found("chat account"))
    }

    fn chat_account(&self, id: &str) -> Option<ChatAccount> {
        self.chats.iter().find(|a| a.id.to_string() == id).cloned()
    }

    /// A chat: its account, and the id it has there now.
    pub fn chat(&self, state: &AppState, id: &ids::Chat) -> Opened<(ChatAccount, String)> {
        let found = id.open(self).split_once('/').and_then(|(account, id)| Some((self.chat_account(account)?, id)));
        let Some((account, id)) = found else { return Err(not_found("chat")) };
        if crate::chat::nothing_here(state) {
            return Err(not_found("chat"));
        }
        let now = account.id.now(state, &account.acct, id)?;
        state.chats.chat(&account.acct, &now)?.map(|c| (account, c.id)).ok_or_else(|| not_found("chat"))
    }

    /// A message of a chat that `chat` opened.
    pub fn in_chat<'a>(&self, id: &'a ids::ChatMessage) -> &'a str {
        id.open(self)
    }

    /// Ticks an account, as Settings will.
    #[cfg(test)]
    pub fn tick(c: &Connection, mail: &[i64], chats: &[(AccountId, &str)]) -> Result<()> {
        db::set_setting(c, KEY_AGENT_ACCESS, "1")?;
        for id in mail {
            db::set_setting(c, &format!("{MAIL}{id}"), "1")?;
        }
        for (id, acct) in chats {
            db::set_setting(c, &format!("{CHAT}{id}"), acct)?;
        }
        Ok(())
    }
}
