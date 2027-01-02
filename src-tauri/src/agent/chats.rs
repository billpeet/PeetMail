//! Teams, WhatsApp and Signal for agents, from what's on this PC (`chat.db`) only. Microsoft
//! allows an app to check Teams for changes once a day (chat/teams/mod.rs), and an agent in a
//! loop would break that. WhatsApp and Signal hear nothing of it, as nothing is marked read.

use std::cmp::Reverse;

use peetmail_cli::ids::{self, ChatMessage};
use peetmail_cli::{at_most, ChatRead, ChatSearch, Chats, Code, Failure};
use serde_json::{json, Map, Value};

use super::access::{Access, ChatAccount};
use super::steps::{self, Part, Whose};
use super::{mail, text, Answered};
use crate::chat::live::{status, Phase};
use crate::chat::store::{Before, PAGE};
use crate::chat::{self, AccountId, Chat, Message};
use crate::context::Core;
use crate::error::Result;
use crate::state::AppState;

/// Messages shown before the one that's asked about.
const CONTEXT: usize = 15;
/// People of a chat that are listed. A meeting can have hundreds.
const PEOPLE: usize = 10;

fn chat_id(account: &ChatAccount, id: &str) -> String {
    format!("{}/{id}", account.id)
}

pub fn accounts(state: &AppState, access: &Access) -> Result<Vec<Value>> {
    let phones = chat::phone_accounts(state)?;
    let ticked = access.chats(None).unwrap_or_default();
    let one = |a: ChatAccount| {
        // Teams' are known by their address. Asking about those takes their saved sign-in.
        let (name, unread) = match phones.iter().find(|p| p.id == a.id) {
            Some(p) => (p.name.clone(), p.unread),
            None => (a.acct.clone(), if chat::nothing_here(state) { 0 } else { state.chats.unread(&a.acct)? }),
        };
        let mut out = recency(state, &a)?;
        out.insert("name".into(), name.into());
        out.insert("unread".into(), unread.into());
        Ok(Value::Object(out))
    };
    ticked.into_iter().map(one).collect()
}

/// An account, and how recent what's known of it is.
fn recency(state: &AppState, account: &ChatAccount) -> Result<Map<String, Value>> {
    let newest = if chat::nothing_here(state) { None } else { state.chats.newest_message(&account.acct)? };
    let mut out = Map::new();
    out.insert("account".into(), account.id.to_string().into());
    out.insert("live".into(), (status(state, account.id).state == Phase::Live).into());
    out.insert("newestMessageAt".into(), newest.and_then(chrono::DateTime::from_timestamp_millis).map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)).into());
    Ok(out)
}

/// Where something is in a list: its time, the latest first, then its chat and its own id. So each
/// has a place of its own, and a list can go on from one.
type Place = (Reverse<i64>, String, String);

fn place(cursor: &str) -> std::result::Result<Place, Failure> {
    let mut parts = cursor.splitn(3, '|');
    let at = parts.next().and_then(|at| at.parse().ok());
    match (at, parts.next(), parts.next()) {
        (Some(at), Some(chat), Some(id)) => Ok((Reverse(at), chat.into(), id.into())),
        _ => Err(Failure::new(Code::Usage, "That cursor isn't one from an earlier answer's `next`.")),
    }
}

/// As many as fit in an answer, in order, and where the next ones are.
fn page(mut found: Vec<(Place, Value)>, limit: usize) -> (Vec<Value>, Option<String>) {
    found.sort_by(|(a, _), (b, _)| a.cmp(b));
    let more = found.len() > limit;
    found.truncate(limit);
    let (places, mut shown): (Vec<Place>, Vec<Value>) = found.into_iter().unzip();
    let more = super::fit(&mut shown) || more;
    let next = places.get(shown.len().saturating_sub(1)).filter(|_| more).map(|(Reverse(at), chat, id)| format!("{at}|{chat}|{id}"));
    (shown, next)
}

pub fn list(state: &AppState, access: &Access, r: &Chats) -> Answered {
    let accounts = access.chats(r.account.as_ref())?;
    let limit = at_most(r.limit, 30, 200);
    let wanted = r.name.as_deref().unwrap_or_default().trim().to_lowercase();
    let named = |c: &Chat| {
        let people = c.members.iter().flat_map(|p| [Some(&p.name), p.email.as_ref()]).flatten();
        std::iter::once(&c.title).chain(people).any(|n| n.to_lowercase().contains(&wanted))
    };
    let mut found = Vec::new();
    if !chat::nothing_here(state) {
        for a in &accounts {
            let chats = state.chats.chats(&a.acct)?.into_iter();
            found.extend(chats.filter(|c| (!r.inbox || !c.done) && (!r.unread || c.unread) && named(c)).map(|c| (a, c)));
        }
    }
    let after = r.cursor.as_deref().map(place).transpose()?;
    let mut found: Vec<(Place, _)> = found.into_iter().map(|(a, c)| ((Reverse(chat::millis(&c.last_at).unwrap_or(0)), chat_id(a, &c.id), String::new()), (a, c))).collect();
    found.retain(|(place, _)| after.as_ref().is_none_or(|after| place > after));
    found.sort_by(|(a, _), (b, _)| a.cmp(b));
    // One more, to see whether there is.
    found.truncate(limit + 1);
    let found = found.into_iter().map(|(place, (a, c))| Ok((place, row(state, a, c)?))).collect::<Result<Vec<_>>>()?;
    let (chats, next) = page(found, limit);
    let accounts = accounts.iter().map(|a| recency(state, a)).collect::<Result<Vec<_>>>()?;
    Ok(json!({ "chats": chats, "next": next, "accounts": accounts }))
}

// ---------- putting them away ----------

/// What to do with a chat. In Done until somebody writes, or only until then, or back.
pub enum Put {
    Done,
    Until(chrono::DateTime<chrono::Utc>),
    Inbox,
}

/// Only PeetMail knows of this: no service has such a thing, and nobody is told. `last`: when its
/// last message came, as the agent saw it.
pub fn put(core: &Core, access: &Access, chat: &ids::Chat, last: Option<&str>, put: Put) -> Answered {
    let state = core.state();
    let (account, id) = access.chat(state, chat)?;
    let (made, acct) = super::triage::in_one(state, access, |tx| {
        let acct = account.acct.as_str();
        let now = state.chats.last_seen(acct, &id)?;
        if let Some(last) = last {
            let seen = chat::millis(last).ok_or_else(|| Failure::new(Code::Usage, "--last has to be a chat's `last`, as `chats` or `chat` gave it."))?;
            if now.is_some_and(|now| now > seen) {
                return Err(Failure::new(Code::Changed, "Something has been written in that chat since. Nothing was changed. Read it, then give its new `last`."));
            }
        }
        let gone = || super::access::not_found("chat");
        let before = state.chats.away(acct, &id)?.ok_or_else(gone)?;
        let label = match put {
            Put::Done => "Put a chat in Done",
            Put::Until(_) => "Snoozed a chat",
            Put::Inbox => "Put a chat back in the inbox",
        };
        match put {
            Put::Done => state.chats.set_done(acct, &id, true)?,
            Put::Until(at) => state.chats.snooze(acct, &id, at.timestamp_millis())?,
            Put::Inbox => state.chats.set_done(acct, &id, false)?,
        }
        let after = state.chats.away(acct, &id)?.ok_or_else(gone)?;
        if before == after {
            return Ok((None, acct.to_string()));
        }
        let part = Part::Chat { acct: acct.into(), chat: id.clone(), before: before.clone(), after };
        let made = steps::record(tx, label, &[(Whose::Chat(account.id), part)]).inspect_err(|_| {
            // That's in another database, and this didn't happen.
            let _ = state.chats.set_away(acct, &id, &before);
        })?;
        Ok((Some(made), acct.to_string()))
    })?;
    if let Some(made) = &made {
        tell(core, account.id, &acct, &id);
        steps::tell(core, Some(made));
    }
    Ok(json!({ "step": made.as_ref().map(|m| format!("step:{}", m.id)), "changed": usize::from(made.is_some()), "did": made.map(|m| m.label) }))
}

/// Shows the chat window how a chat is now.
pub fn tell(core: &Core, account: AccountId, acct: &str, id: &str) {
    if let Ok(Some(chat)) = core.state().chats.chat(acct, id) {
        let _ = core.emit(chat::live::EVENT_LIVE, json!({ "accountId": account, "chats": [chat], "changed": [] }));
    }
}

/// When a chat's last message came, to give back with a change (`put`).
fn last(state: &AppState, account: &ChatAccount, id: &str) -> Result<Value> {
    let at = state.chats.last_seen(&account.acct, id)?.and_then(chrono::DateTime::from_timestamp_millis);
    Ok(at.map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)).into())
}

fn row(state: &AppState, account: &ChatAccount, c: Chat) -> Result<Value> {
    let mut out = json!({
        "chat": chat_id(account, &c.id), "account": account.id.to_string(), "kind": c.kind, "title": c.title, "at": c.last_at, "unread": c.unread, "done": c.done, "last": last(state, account, &c.id)?,
        "preview": c.preview, "previewFrom": if c.preview_mine { Some("You".into()) } else { c.preview_from },
        "people": c.members.iter().take(PEOPLE).map(|p| json!({ "name": p.name, "address": p.email })).collect::<Vec<_>>(),
    });
    if c.members.len() > PEOPLE {
        out["peopleCount"] = c.members.len().into();
    }
    if let Some(at) = c.wake_at.filter(|_| c.done).and_then(chrono::DateTime::from_timestamp_millis) {
        out["snoozedUntil"] = at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true).into();
    }
    Ok(out)
}

/// A message of a chat, by the id an agent gave.
fn message_of(state: &AppState, access: &Access, account: &ChatAccount, chat: &str, id: &ChatMessage) -> std::result::Result<Message, Failure> {
    let found = state.chats.message(&account.acct, chat, access.in_chat(id))?;
    found.ok_or_else(|| Failure::new(Code::NotFound, "There's no such message in that chat on this PC."))
}

pub fn read(state: &AppState, access: &Access, r: &ChatRead) -> Answered {
    let (account, id) = access.chat(state, &r.chat)?;
    let (store, acct) = (&state.chats, account.acct.as_str());
    let older = |m: &Message| Ok::<_, Failure>(store.older(acct, &id, &Before { at: m.created_at.clone(), id: m.id.clone() })?.messages);
    let title = store.chat(acct, &id)?.map(|c| c.title);
    // The one that's asked about, which stays whatever fits with it. And whether the answer goes on
    // from somewhere, or is the newest there is.
    let (mut kept, onwards) = (None, r.around.is_some() || r.after.is_some());
    let (mut messages, mut later) = if let Some(m) = &r.only {
        (vec![message_of(state, access, &account, &id, m)?], false)
    } else if let Some(m) = &r.before {
        (older(&message_of(state, access, &account, &id, m)?)?, true)
    } else if let Some(m) = &r.around {
        let m = message_of(state, access, &account, &id, m)?;
        let mut all = older(&m)?;
        all.drain(..all.len().saturating_sub(CONTEXT));
        // One more, to see whether there is.
        let room = PAGE - all.len();
        all.extend(store.from(acct, &id, &m, room + 1)?.messages);
        let later = all.len() > PAGE;
        all.truncate(PAGE);
        kept = Some(m.id);
        (all, later)
    } else if let Some(m) = &r.after {
        let m = message_of(state, access, &account, &id, m)?;
        // That one itself, and one more.
        let mut all = store.from(acct, &id, &m, PAGE + 2)?.messages;
        // Unless it went just now.
        if all.first().is_some_and(|first| first.id == m.id) {
            all.remove(0);
        }
        let later = all.len() > PAGE;
        all.truncate(PAGE);
        (all, later)
    } else {
        (store.window(acct, &id, None)?.messages, false)
    };

    // As many as fit: the newest, or what's around the one that's asked about.
    let most = if r.only.is_some() { mail::TEXT_ALONE } else { mail::TEXT };
    let mut shown: Vec<Value> = messages.iter().map(|m| message(m, r.offset, most)).collect();
    let mut length = shown.iter().map(super::length).sum::<usize>();
    while length > super::ROOM && shown.len() > 1 {
        let gone = if onwards && messages.last().map(|m| &m.id) != kept.as_ref() {
            later = true;
            messages.pop();
            shown.pop()
        } else {
            messages.remove(0);
            Some(shown.remove(0))
        };
        length -= gone.as_ref().map_or(0, super::length);
    }
    // Further back on this PC, or only at the service.
    let (earlier, elsewhere) = match messages.first() {
        _ if r.only.is_some() => (false, false),
        Some(first) => {
            let before = store.older(acct, &id, &Before { at: first.created_at.clone(), id: first.id.clone() })?;
            (!before.messages.is_empty(), before.messages.is_empty() && before.more)
        }
        None => (false, !onwards && store.window(acct, &id, None)?.more),
    };
    let mut out = recency(state, &account)?;
    for (key, value) in [("chat", chat_id(&account, &id).into()), ("title", title.into()), ("earlier", earlier.into()), ("later", later.into()), ("messages", shown.into())] {
        out.insert(key.into(), value);
    }
    // Only to somebody who has read up to there.
    if !later && r.only.is_none() && r.before.is_none() {
        out.insert("last".into(), last(state, &account, &id)?);
    }
    if elsewhere {
        out.insert("note".into(), "There may be older messages that aren't on this PC. Opening the chat in PeetMail can fetch them.".into());
    }
    Ok(out.into())
}

fn message(m: &Message, offset: u32, most: usize) -> Value {
    let mut out = json!({ "id": m.id, "at": m.created_at, "from": if m.mine { "You" } else { &m.from_name }, "mine": m.mine });
    let t = text::read(&m.html, true);
    if let Some(event) = &m.event {
        out["event"] = event.clone().into();
    } else if m.deleted {
        out["deleted"] = true.into();
    } else if let Some(out) = out.as_object_mut() {
        mail::put_text(out, t, offset, most);
    }
    if m.edited {
        out["edited"] = true.into();
    }
    if !m.quotes.is_empty() {
        out["answers"] = m.quotes.iter().take(5).map(|q| json!({ "id": q.message_id, "from": q.from, "text": super::start_of(&q.preview, mail::LINE) })).collect();
    }
    if !m.attachments.is_empty() {
        out["files"] = m.attachments.iter().take(mail::FILES).map(|a| json!({ "name": a.name, "url": a.url })).collect();
    }
    if !m.reactions.is_empty() {
        out["reactions"] = m.reactions.iter().take(mail::FILES).map(|r| json!({ "emoji": r.emoji, "count": r.count, "from": r.names.iter().take(PEOPLE).collect::<Vec<_>>() })).collect();
    }
    out
}

pub fn search(state: &AppState, access: &Access, r: &ChatSearch) -> Answered {
    let accounts = access.chats(r.account.as_ref())?;
    let limit = at_most(r.limit, 20, 100);
    let after = r.cursor.as_deref().map(place).transpose()?;
    let mut found = Vec::new();
    for a in accounts.iter().filter(|_| !chat::nothing_here(state)) {
        // At the same time as the cursor's, accounts come in the order of their ids. For those
        // before its own there's nothing left then, and for those after it, everything.
        let own = format!("{}/", a.id);
        let from = after.as_ref().map(|(Reverse(at), chat, id)| match chat.strip_prefix(&own) {
            Some(chat) => (*at, chat, id.as_str()),
            None if own < *chat => (*at, "\u{10ffff}", ""),
            None => (*at, "", ""),
        });
        for h in state.chats.search(&a.acct, &r.words, limit + 1, from)? {
            let title = state.chats.chat(&a.acct, &h.chat_id)?.map(|c| c.title);
            let place = (Reverse(chat::millis(&h.at).unwrap_or(0)), chat_id(a, &h.chat_id), h.id.clone());
            let from = if h.mine { "You".into() } else { h.from_name };
            found.push((place, json!({ "chat": chat_id(a, &h.chat_id), "title": title, "id": h.id, "at": h.at, "from": from, "text": h.text })));
        }
    }
    let (messages, next) = page(found, limit);
    let accounts = accounts.iter().map(|a| recency(state, a)).collect::<Result<Vec<_>>>()?;
    Ok(json!({ "messages": messages, "next": next, "accounts": accounts }))
}
