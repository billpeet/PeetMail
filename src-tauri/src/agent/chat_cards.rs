//! What agents ask you to do in Teams, WhatsApp and Signal (requests.rs): send a message, put a
//! reaction on one or take it off, and mark a chat as read, which the people in it can see.
//! Everything on the card is on this PC, so it's made anew when you approve, and has to be the same.

use peetmail_cli::ids;
use peetmail_cli::{ChatMarkRead, ChatReact, ChatSend, Code, Failure};
use serde::Serialize;
use serde_json::json;

use super::access::{Access, ChatAccount};
use super::requests::Waiting;
use super::{chats, text};
use crate::chat::live::{hand, Handed};
use crate::chat::{self, AccountId, Chat, Message, Outgoing, Quote};
use crate::context::Core;
use crate::error::Result;
use crate::notify::Toast;
use crate::state::AppState;

type Opened<T> = std::result::Result<T, Failure>;

/// A message is waiting to go that wasn't typed in the chat window: `{accountId, pending}`.
const EVENT_QUEUED: &str = "chat-queued";

/// Messages of the chat on a card: enough to see what it's about, with the newest in view without
/// scrolling. A chat to mark as read has more, and more still when more is new.
const RECENT: usize = 4;
const READING: usize = 8;
const UNREAD: usize = 40;
/// People that are named. The card says how many there are.
const PEOPLE: usize = 50;
/// The most characters a reaction has. Families and flags are made of several.
const EMOJI: usize = 12;

#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    Send { text: String, answers: Option<String> },
    React { message: String, emoji: String, on: bool },
    Read,
}

/// Something to do in a chat.
#[derive(Debug, Clone)]
pub struct Ask {
    pub account: ChatAccount,
    chat: String,
    pub act: Act,
    /// The chat's `last` as the agent saw it.
    seen: Option<String>,
}

impl Ask {
    /// Whether it's the same again, whatever was written in the meantime.
    pub fn same(&self, other: &Self) -> bool {
        (&self.account, &self.chat, &self.act) == (&other.account, &other.chat, &other.act)
    }

    /// As agents name it.
    pub fn chat_id(&self) -> String {
        chats::chat_id(&self.account, &self.chat)
    }

    /// The id it has now, and the chat, if it's still here.
    fn now(&self, state: &AppState) -> Result<Option<(String, Chat)>> {
        let id = self.account.id.now(state, &self.account.acct, &self.chat)?;
        Ok(state.chats.chat(&self.account.acct, &id)?.map(|c| (id, c)))
    }

    /// Why there's nothing left to ask, if so.
    pub fn settled(&self, state: &AppState) -> Result<Option<&'static str>> {
        let Some((id, chat)) = self.now(state)? else { return Ok(Some("That chat isn't here any more.")) };
        Ok(match &self.act {
            Act::Send { .. } => None,
            Act::React { message, emoji, on } => {
                let there = state.chats.message(&self.account.acct, &id, message)?;
                there.filter(|m| reacted(m, emoji) == *on).map(|_| if *on { "That reaction is on the message already." } else { "That reaction isn't on the message any more." })
            }
            Act::Read => (!chat.unread).then_some("That chat is marked as read already."),
        })
    }

    /// The message an answer or a reaction is about.
    fn about(&self, state: &AppState, chat: &str) -> Result<Option<std::result::Result<Message, &'static str>>> {
        let id = match &self.act {
            Act::Send { answers: Some(id), .. } | Act::React { message: id, .. } => id,
            _ => return Ok(None),
        };
        let found = state.chats.message(&self.account.acct, chat, id)?.filter(|m| !m.deleted && m.event.is_none());
        Ok(Some(found.ok_or("The message it's about isn't there any more.")))
    }

    fn outgoing(&self, about: Option<&Message>) -> Option<Outgoing> {
        let Act::Send { text, .. } = &self.act else { return None };
        // As the chat window makes it.
        let quote = about.map(|m| Quote { message_id: m.id.clone(), from: who(m), preview: crate::sanitize::html_to_text(&chat::concealed(&m.html)).split_whitespace().collect::<Vec<_>>().join(" ") });
        Some(Outgoing { text: text.clone(), mentions: vec![], images: vec![], quote })
    }

    pub fn toast(&self, state: &AppState) -> Toast {
        let title = self.now(state).ok().flatten().map(|(_, c)| c.title).unwrap_or_default();
        let place = format!("{title} on {}", service(self.account.id));
        let (what, body) = match &self.act {
            Act::Send { text, .. } => ("send a message", format!("To {place}\n{}", super::start_of(text, 120))),
            Act::React { emoji, on: true, .. } => ("react to a message", format!("{emoji} in {place}")),
            Act::React { emoji, .. } => ("take a reaction off", format!("{emoji} in {place}")),
            Act::Read => ("mark a chat as read", place),
        };
        Toast { title: format!("An agent asks you to {what}"), body, open: None, join: false, always: false }
    }

    /// For the bar that says it waits.
    pub fn in_bar(&self, state: &AppState, id: &str) -> Result<Option<Waiting>> {
        let (act, text) = match &self.act {
            Act::Send { text, .. } => ("send", super::start_of(text, 120).into()),
            Act::React { emoji, .. } => ("react", emoji.clone()),
            Act::Read => ("read", String::new()),
        };
        Ok(self.now(state)?.map(|(_, c)| Waiting::Chat { id: id.into(), chat: c.title, act, text }))
    }

    /// It was approved, and didn't get there. The chat window may be closed.
    pub fn failed(&self, state: &AppState, why: &str) -> Toast {
        let title = self.now(state).ok().flatten().map(|(_, c)| c.title).unwrap_or_default();
        Toast { always: true, ..Toast::chat(format!("Your message to {title} wasn't sent"), why.into(), Some(self.account.id)) }
    }
}

fn reacted(m: &Message, emoji: &str) -> bool {
    m.reactions.iter().any(|r| r.mine && r.emoji == emoji)
}

fn who(m: &Message) -> String {
    if m.mine { "You".into() } else { m.from_name.clone() }
}

fn service(id: AccountId) -> &'static str {
    match id.to_string().split(':').next() {
        Some("whatsapp") => "WhatsApp",
        Some("signal") => "Signal",
        _ => "Teams",
    }
}

// ---------- asking ----------

/// A chat, if nothing was written in it since `last`.
fn opened(state: &AppState, access: &Access, chat: &ids::Chat, last: &str) -> Opened<(ChatAccount, String)> {
    let (account, id) = access.chat(state, chat)?;
    let now = state.chats.last(&account.acct, &id)?;
    if now.as_deref() != Some(last) {
        return Err(Failure::new(Code::Changed, "Something has been written in that chat since. The user wasn't asked. Read it, then give its new `last`."));
    }
    Ok((account, id))
}

pub fn send(state: &AppState, access: &Access, r: &ChatSend) -> Opened<Ask> {
    let (account, chat) = opened(state, access, &r.chat, &r.last)?;
    let text = r.text.replace("\r\n", "\n").trim().to_string();
    if text.is_empty() {
        return Err(Failure::new(Code::Usage, "There's nothing in that message."));
    }
    let answers = r.answer.as_ref().map(|m| access.in_chat(m).to_string());
    checked(state, Ask { account, chat, act: Act::Send { text, answers }, seen: Some(r.last.clone()) })
}

pub fn react(state: &AppState, access: &Access, r: &ChatReact) -> Opened<Ask> {
    let (account, chat) = access.chat(state, &r.chat)?;
    let emoji = r.emoji.trim();
    // Not ":)", and no words: Teams would take those.
    if emoji.is_ascii() || emoji.chars().count() > EMOJI || emoji.chars().any(|c| c.is_alphabetic() || c.is_whitespace() || c.is_control()) {
        return Err(Failure::new(Code::Usage, "A reaction is one emoji, like 👍."));
    }
    let message = access.in_chat(&r.message).to_string();
    let seen = state.chats.last(&account.acct, &chat)?;
    checked(state, Ask { account, chat, act: Act::React { message, emoji: emoji.into(), on: !r.off }, seen })
}

pub fn read(state: &AppState, access: &Access, r: &ChatMarkRead) -> Opened<Ask> {
    let (account, chat) = opened(state, access, &r.chat, &r.last)?;
    checked(state, Ask { account, chat, act: Act::Read, seen: Some(r.last.clone()) })
}

/// Said to the agent now, and not to the user later.
fn checked(state: &AppState, ask: Ask) -> Opened<Ask> {
    let about = match ask.about(state, &ask.chat)? {
        Some(Err(_)) => return Err(Failure::new(Code::NotFound, "There's no such message in that chat on this PC.")),
        Some(Ok(m)) => Some(m),
        None => None,
    };
    if let Some(why) = ask.settled(state)? {
        return Err(Failure::new(Code::Usage, why));
    }
    if let Some(out) = ask.outgoing(about.as_ref()) {
        ask.account.id.check(&out).map_err(|e| Failure::new(Code::Usage, e.to_string()))?;
    }
    Ok(ask)
}

// ---------- the card ----------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    id: String,
    asked_at: String,
    /// "send", "react" or "read".
    act: &'static str,
    account_id: AccountId,
    /// What the user knows the account by.
    account: String,
    chat: String,
    group: bool,
    /// Everybody else in it, or the first of them.
    people: Vec<Member>,
    people_count: usize,
    /// Nothing of yours is in it, as far as this PC has it.
    never_written: bool,
    text: Option<String>,
    emoji: Option<String>,
    /// Put on, and not taken off.
    on: bool,
    /// The reaction of yours it replaces.
    instead_of: Option<String>,
    /// The message that's answered or reacted to.
    about: Option<Line>,
    /// How the chat ends, oldest first.
    recent: Vec<Line>,
    /// There's more that's new before those.
    more_unread: bool,
    /// Somebody wrote in it since the agent read it.
    written_since: bool,
    /// Why it can't be approved.
    pub problem: Option<String>,
    /// Stands for what would be done and where, and to mark a chat as read, for what's in it.
    pub token: String,
}

#[derive(Debug, Serialize, PartialEq)]
struct Member {
    name: String,
    address: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Line {
    from: String,
    mine: bool,
    at: String,
    text: String,
    /// Something that happened, and nobody said.
    event: bool,
    unread: bool,
}

fn line(m: &Message, read_at: Option<i64>) -> Line {
    let files = m.attachments.iter().map(|a| format!("[{}]", a.name));
    let text = match &m.event {
        Some(event) => event.clone(),
        None if m.deleted => "(deleted)".into(),
        None => std::iter::once(text::whole(&chat::concealed(&m.html), true).text).filter(|t| !t.trim().is_empty()).chain(files).collect::<Vec<_>>().join("\n"),
    };
    let unread = !m.mine && m.event.is_none() && read_at.is_none_or(|read| chat::millis(&m.created_at).is_some_and(|at| at > read));
    Line { from: who(m), mine: m.mine, at: m.created_at.clone(), text, event: m.event.is_some(), unread }
}

/// What an agent asks, as it is now. None: the chat has gone.
pub fn card(state: &AppState, id: &str, asked_at: &str, ask: &Ask) -> Result<Option<Card>> {
    let Some((chat_id, chat)) = ask.now(state)? else { return Ok(None) };
    let acct = &ask.account.acct;
    let (about, problem) = match ask.about(state, &chat_id)? {
        Some(Ok(m)) => (Some(m), None),
        Some(Err(why)) => (None, Some(why.to_string())),
        None => (None, None),
    };
    let last = state.chats.last(acct, &chat_id)?;
    let reading = ask.act == Act::Read;
    let read_at = if chat.unread { chat.read_at } else { Some(i64::MAX) };
    let mut recent: Vec<Line> = state.chats.window(acct, &chat_id, None)?.messages.iter().map(|m| line(m, read_at)).collect();
    // The list can be ahead of the messages.
    let newest = recent.last().and_then(|l| chat::millis(&l.at));
    if newest < chat::millis(&chat.last_at) && !chat.preview.is_empty() {
        let from = if chat.preview_mine { "You".into() } else { chat.preview_from.clone().unwrap_or_else(|| chat.title.clone()) };
        recent.push(Line { from, mine: chat.preview_mine, at: chat.last_at.clone(), text: chat.preview.clone(), event: chat.preview_event, unread: chat.unread && !chat.preview_mine });
    }
    let wanted = if reading { recent.iter().position(|l| l.unread).map_or(0, |first| recent.len() - first).clamp(READING, UNREAD) } else { RECENT };
    let earlier = recent.len().saturating_sub(wanted);
    let more_unread = reading && recent[..earlier].iter().any(|l| l.unread);
    recent.drain(..earlier);

    let (act, text, emoji, on) = match &ask.act {
        Act::Send { text, .. } => ("send", Some(text.clone()), None, true),
        Act::React { emoji, on, .. } => ("react", None, Some(emoji.clone()), *on),
        Act::Read => ("read", None, None, true),
    };
    let one_each = service(ask.account.id) != "Teams";
    let instead_of = about.as_ref().filter(|_| act == "react" && on && one_each).and_then(|m| m.reactions.iter().find(|r| r.mine)).map(|r| r.emoji.clone());
    let name = chat::phone_accounts(state)?.into_iter().find(|a| a.id == ask.account.id).map_or_else(|| acct.clone(), |a| a.name);
    let mut card = Card {
        id: id.into(),
        asked_at: asked_at.into(),
        act,
        account_id: ask.account.id,
        account: name,
        group: chat.kind != "oneOnOne",
        people: chat.members.iter().take(PEOPLE).map(|p| Member { name: p.name.clone(), address: p.email.clone() }).collect(),
        people_count: chat.members.len(),
        never_written: !state.chats.wrote_in(acct, &chat_id)?,
        text,
        emoji,
        on,
        instead_of,
        about: about.as_ref().map(|m| line(m, Some(i64::MAX))),
        recent,
        more_unread,
        // What you wrote yourself is no news to you.
        written_since: last != ask.seen && !chat.preview_mine,
        problem,
        token: String::new(),
        chat: chat.title,
    };
    let everybody: Vec<_> = chat.members.iter().map(|p| (&p.name, &p.email)).collect();
    let mut stands = json!([acct, chat_id, card.chat, everybody, card.act, card.text, card.emoji, card.on, card.instead_of, card.about]);
    if reading {
        stands = json!([stands, last, card.recent]);
    }
    card.token = super::requests::digest(&stands);
    Ok(Some(card))
}

// ---------- once it's approved ----------

/// Puts an approved message in the outbox, and gives its id there. Only for `requests::approve_chat`.
pub fn queue(core: &Core, ask: &Ask) -> Result<Option<String>> {
    let state = core.state();
    let Some((chat, _)) = ask.now(state)? else { return Ok(None) };
    let about = ask.about(state, &chat)?.and_then(std::result::Result::ok);
    let Some(out) = ask.outgoing(about.as_ref()) else { return Ok(None) };
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS RNG unavailable");
    let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let now = chrono::Utc::now().timestamp_millis();
    state.chats.queue_beside(&ask.account.acct, &chat, &id, &out, now)?;
    let pending = json!({ "id": id, "chatId": chat, "at": now, "state": "queued", "error": null, "out": out });
    let _ = core.emit(EVENT_QUEUED, json!({ "accountId": ask.account.id, "pending": pending }));
    Ok(Some(id))
}

/// Reacts, or marks the chat as read.
pub async fn act(core: &Core, ask: &Ask) -> Result<()> {
    let state = core.state();
    let Some((chat, _)) = ask.now(state)? else { return Ok(()) };
    match &ask.act {
        Act::Send { .. } => return Ok(()),
        Act::React { message, emoji, on } => chat::react(state, ask.account.id, &chat, message, emoji, *on).await?,
        Act::Read => chat::mark(state, ask.account.id, &chat, false).await?,
    }
    chats::tell(core, &ask.account, &chat, matches!(ask.act, Act::React { .. }));
    Ok(())
}

/// Puts the message in the chat window's text box, for the user to finish. False: there's none.
pub fn hand_over(core: &Core, ask: &Ask) -> Result<bool> {
    let state = core.state();
    let Some((chat, _)) = ask.now(state)? else { return Ok(false) };
    let about = ask.about(state, &chat)?.and_then(std::result::Result::ok);
    let Some(out) = ask.outgoing(about.as_ref()) else { return Ok(false) };
    hand(core, Handed { account_id: ask.account.id, chat_id: chat, text: out.text, quote: out.quote });
    Ok(true)
}

/// For an operation that names a request in an account that isn't ticked.
#[cfg(test)]
pub fn in_test(account: ChatAccount, chat: &str) -> Ask {
    Ask { account, chat: chat.into(), act: Act::Send { text: "Hi".into(), answers: None }, seen: None }
}
