//! What agents changed, and undoing it. Each thing they do is a step with a number, kept in the
//! database with what undoes it, in the transaction that made the change. So nothing an agent
//! did can't be undone because PeetMail was restarted meanwhile. Your own steps are in
//! `AppState::undo`, and `z` takes back only those.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::drafts::{self, Before};
use crate::actions::{self, UndoEntry};
use crate::chat::store::Away;
use crate::chat::AccountId;
use crate::context::Core;
use crate::drafts::DraftDoc;
use crate::error::Result;
use crate::state::AppState;

/// Told to the window: a step an agent made (`Made`), or null when one was undone.
const EVENT: &str = "agent-step";
/// How many are kept, and for how many days.
const MOST: i64 = 500;
const DAYS: i64 = 30;
/// How many Settings shows, and how many subjects of each.
const SHOWN: i64 = 50;
const SUBJECTS: usize = 3;

/// One thing a step did, and what undoes it.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Part {
    Mail { conversation: String, undo: Box<UndoEntry> },
    /// `before`: none, it was new. `after`: none, it was discarded.
    Draft { id: i64, before: Option<Box<Before>>, after: Option<Box<DraftDoc>> },
    /// `acct`: the account's key in the chat store.
    Chat { acct: String, chat: String, before: Away, after: Away },
}

/// The account a part was in: agents have to be allowed in there to undo it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Whose {
    Mail(i64),
    Chat(AccountId),
}

/// What a part was done to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Thing {
    Conversation(i64, String),
    Draft(i64),
    /// Its account, that one's key in the store, and the chat.
    Chat(AccountId, String, String),
}

impl Part {
    fn thing(&self, whose: &Whose) -> Option<Thing> {
        Some(match (self, whose) {
            (Self::Mail { conversation, .. }, Whose::Mail(account)) => Thing::Conversation(*account, conversation.clone()),
            (Self::Draft { id, .. }, _) => Thing::Draft(*id),
            (Self::Chat { acct, chat, .. }, Whose::Chat(account)) => Thing::Chat(*account, acct.clone(), chat.clone()),
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Made {
    pub id: i64,
    pub label: String,
}

/// Keeps a step, in the caller's transaction.
pub fn record(tx: &Connection, label: &str, parts: &[(Whose, Part)]) -> Result<Made> {
    let id: i64 = tx.query_row("INSERT INTO agent_steps (label) VALUES (?1) RETURNING id", [label], |r| r.get(0))?;
    let mut add = tx.prepare_cached("INSERT INTO agent_step_parts (step_id, account_id, chat, part) VALUES (?1, ?2, ?3, ?4)")?;
    for (whose, part) in parts {
        let (account, chat) = match whose {
            Whose::Mail(account) => (Some(*account), None),
            // Teams' is the mail account's.
            Whose::Chat(a) => ((*a == AccountId::teams(a.id)).then_some(a.id), Some(a.to_string())),
        };
        add.execute(params![id, account, chat, serde_json::to_string(part)?])?;
    }
    tx.execute("DELETE FROM agent_steps WHERE id <= ?1 OR at < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?2)", params![id - MOST, format!("-{DAYS} days")])?;
    Ok(Made { id, label: label.into() })
}

/// Tells the window of a step, once it's in the database.
pub fn tell(core: &Core, made: Option<&Made>) {
    let _ = core.emit(EVENT, made);
}

/// The accounts a step was in. Empty: there's no such step (any more).
pub fn accounts_of(c: &Connection, step: i64) -> Result<Vec<Whose>> {
    let mut stmt = c.prepare_cached("SELECT DISTINCT account_id, chat FROM agent_step_parts WHERE step_id = ?1")?;
    let rows = stmt.query_map([step], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter().map(|(account, chat)| whose(account, chat)).collect()
}

fn whose(account: Option<i64>, chat: Option<String>) -> Result<Whose> {
    match (account, chat) {
        (_, Some(chat)) => Ok(Whose::Chat(chat.parse()?)),
        (Some(account), None) => Ok(Whose::Mail(account)),
        (None, None) => Err(crate::error::AppError::Other("a step without an account".into())),
    }
}

fn mail_of(all: &[Whose]) -> Vec<i64> {
    all.iter().filter_map(|w| if let Whose::Mail(a) = w { Some(*a) } else { None }).collect()
}

/// What came of undoing one.
#[derive(Debug, PartialEq, Serialize)]
pub struct Undone {
    pub label: String,
    /// Conversations, drafts and chats that are as they were before it.
    pub undone: usize,
    /// Those that have been changed since, and were left alone.
    #[serde(skip)]
    pub kept_ones: Vec<Thing>,
    /// The mail accounts it was in.
    #[serde(skip)]
    pub accounts: Vec<i64>,
    /// Chats that are as they were.
    #[serde(skip)]
    pub chats: Vec<(AccountId, String, String)>,
    pub kept: usize,
    /// It was undone before.
    pub already: bool,
}

/// Undoes a step, but for what has been changed since. None: there's no such step.
pub fn undo_in(state: &AppState, tx: &Connection, step: i64) -> Result<Option<Undone>> {
    let found: Option<(String, bool)> = tx.query_row("SELECT label, undone_at IS NOT NULL FROM agent_steps WHERE id = ?1", [step], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let Some((label, already)) = found else { return Ok(None) };
    let mut out = Undone { label, undone: 0, kept_ones: vec![], accounts: mail_of(&accounts_of(tx, step)?), chats: vec![], kept: 0, already };
    if already {
        return Ok(Some(out));
    }
    let parts: Vec<(i64, Option<i64>, Option<String>, String)> = {
        let mut stmt = tx.prepare_cached("SELECT id, account_id, chat, part FROM agent_step_parts WHERE step_id = ?1 ORDER BY id DESC")?;
        let rows = stmt.query_map([step], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut all = std::collections::HashSet::new();
    for (id, account, chat, part) in parts {
        let (whose, part) = (whose(account, chat)?, serde_json::from_str::<Part>(&part)?);
        let Some(one) = part.thing(&whose) else { continue };
        let undone = match (&part, &whose) {
            (Part::Mail { undo, .. }, _) => actions::undo_unless_changed(tx, undo)?,
            (Part::Draft { id, before, after }, Whose::Mail(account)) => drafts::undo(state, tx, *account, *id, before.as_deref(), after.as_deref())?,
            (Part::Chat { acct, chat, before, after }, Whose::Chat(account)) => {
                let as_left = state.chats.away(acct, chat)?.as_ref() == Some(after);
                if as_left {
                    state.chats.set_away(acct, chat, before)?;
                    out.chats.push((*account, acct.clone(), chat.clone()));
                }
                as_left
            }
            _ => false,
        };
        if !undone {
            tx.execute("UPDATE agent_step_parts SET kept = 1 WHERE id = ?1", [id])?;
            if !out.kept_ones.contains(&one) {
                out.kept_ones.push(one.clone());
            }
        }
        all.insert(one);
    }
    out.kept = out.kept_ones.len();
    out.undone = all.len() - out.kept;
    // If all of it was left alone, it hasn't been undone. Nor can it be, until that's put back.
    if out.undone > 0 {
        tx.execute("UPDATE agent_steps SET undone_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?1", [step])?;
    }
    Ok(Some(out))
}

/// A step, for Settings → Agents.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    id: i64,
    at: String,
    label: String,
    /// The subjects of the first few conversations or drafts, or a chat's title, and how many
    /// there are in all.
    subjects: Vec<String>,
    things: usize,
    undone: bool,
    /// Those that were left alone when it was undone.
    kept: usize,
}

/// The latest first.
pub fn list(state: &AppState) -> Result<Vec<Shown>> {
    let (mut out, chats) = state.db.with(|c| {
        let mut steps = c.prepare(
            "SELECT id, at, label, undone_at IS NOT NULL FROM agent_steps s
             WHERE EXISTS (SELECT 1 FROM agent_step_parts p WHERE p.step_id = s.id) ORDER BY id DESC LIMIT ?1",
        )?;
        let mut parts = c.prepare("SELECT account_id, chat, part, kept FROM agent_step_parts WHERE step_id = ?1 ORDER BY id")?;
        let mut subject = c.prepare("SELECT COALESCE(subject, '') FROM messages WHERE account_id = ?1 AND conversation_id = ?2 ORDER BY received_at LIMIT 1")?;
        let rows = steps.query_map([SHOWN], |r| Ok(Shown { id: r.get(0)?, at: r.get(1)?, label: r.get(2)?, undone: r.get(3)?, subjects: vec![], things: 0, kept: 0 }))?;
        let mut out = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut chats = Vec::new();
        for (i, step) in out.iter_mut().enumerate() {
            let rows = parts.query_map([step.id], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?, r.get::<_, bool>(3)?)))?;
            // In the order they were done, each once: whether it was left alone, and a draft's subject.
            let mut all: Vec<(Thing, bool, Option<String>)> = Vec::new();
            for row in rows {
                let (account, chat, part, kept) = row?;
                let part: Part = serde_json::from_str(&part)?;
                let Some(thing) = part.thing(&whose(account, chat)?) else { continue };
                if let Some((_, was, _)) = all.iter_mut().find(|(one, ..)| *one == thing) {
                    *was |= kept;
                    continue;
                }
                let of_draft = if let Part::Draft { before, after, .. } = part { after.map(|d| d.subject).or(before.map(|b| b.doc().subject)) } else { None };
                all.push((thing, kept, of_draft));
            }
            step.things = all.len();
            step.kept = all.iter().filter(|(_, kept, _)| *kept).count();
            for (thing, _, of_draft) in all.into_iter().take(SUBJECTS) {
                match thing {
                    Thing::Conversation(account, conversation) => step.subjects.extend(subject.query_row(params![account, conversation], |r| r.get::<_, String>(0)).optional()?),
                    Thing::Draft(_) => step.subjects.extend(of_draft),
                    Thing::Chat(_, acct, chat) => chats.push((i, acct, chat)),
                }
            }
        }
        Ok((out, chats))
    })?;
    for (i, acct, chat) in chats {
        out[i].subjects.extend(state.chats.chat(&acct, &chat)?.map(|c| c.title));
    }
    Ok(out)
}
