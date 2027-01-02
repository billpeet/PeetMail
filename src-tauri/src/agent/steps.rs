//! What agents changed, and undoing it. Each thing they do is a step with a number, kept in the
//! database with what undoes it, in the transaction that made the change. So nothing an agent
//! did can't be undone because PeetMail was restarted meanwhile. Your own steps are in
//! `AppState::undo`, and `z` takes back only those.

use std::collections::HashSet;
use std::sync::atomic::Ordering;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::access::ChatAccount;
use super::drafts::{self, Before};
use crate::actions::{self, UndoEntry};
use crate::chat::store::Away;
use crate::chat::AccountId;
use crate::context::Core;
use crate::draft_files;
use crate::drafts::DraftDoc;
use crate::error::{AppError, Result};
use crate::state::AppState;

/// Told to the window: a step an agent made (`Made`), or null when one was undone.
const EVENT: &str = "agent-step";
/// Whether a step is from the last 30 days, which is how long they're kept, as SQL.
const RECENT: &str = "at >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-30 days')";
/// How many subjects of each Settings shows.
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
    Chat(ChatAccount),
}

/// What a part was done to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Thing {
    Conversation(i64, String),
    Draft(i64),
    Chat(ChatAccount, String),
}

impl Part {
    fn thing(&self, whose: &Whose) -> Option<Thing> {
        Some(match (self, whose) {
            (Self::Mail { conversation, .. }, Whose::Mail(account)) => Thing::Conversation(*account, conversation.clone()),
            (Self::Draft { id, .. }, _) => Thing::Draft(*id),
            (Self::Chat { chat, .. }, Whose::Chat(account)) => Thing::Chat(account.clone(), chat.clone()),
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
            Whose::Chat(ChatAccount { id: a, .. }) => ((*a == AccountId::teams(a.id)).then_some(a.id), Some(a.to_string())),
        };
        add.execute(params![id, account, chat, serde_json::to_string(part)?])?;
    }
    forget_old(tx)?;
    Ok(Made { id, label: label.into() })
}

/// Tells the window of a step, once it's in the database.
pub fn tell(core: &Core, made: Option<&Made>) {
    let _ = core.emit(EVENT, made);
}

/// Chats an agent's request changed so far, each as it was and as it is now.
#[derive(Default)]
pub struct Moved(Vec<(String, String, Away, Away)>);

impl Moved {
    pub fn note(&mut self, acct: &str, chat: &str, was: &Away, is: &Away) {
        self.0.push((acct.into(), chat.into(), was.clone(), is.clone()));
    }
}

/// Runs `f` in a transaction that only counts if it goes well: whatever agents change, and taking
/// that back. Chats are in another database, so those are put back by hand when it doesn't.
pub fn together<T, E: From<AppError>>(state: &AppState, f: impl FnOnce(&Connection, &mut Moved) -> std::result::Result<T, E>) -> std::result::Result<T, E> {
    let mut moved = Moved::default();
    let got = state.db.with(|c| {
        // `z` has to look at what has changed from now on (`ops::triage::undo`).
        state.agent_changes.fetch_add(1, Ordering::SeqCst);
        let tx = c.transaction()?;
        let got = f(&tx, &mut moved);
        if got.is_ok() {
            tx.commit()?;
        }
        Ok(got)
    });
    let got = got.map_err(E::from).and_then(|got| got);
    if got.is_err() {
        for (acct, chat, was, is) in moved.0.iter().rev() {
            if let Err(e) = state.chats.set_away(acct, chat, is, was) {
                log::error!("agents: a chat couldn't be put back after a change that failed: {e}");
            }
        }
    }
    got
}

/// Forgets what was too long ago to undo, and the files it kept.
pub fn forget_old(c: &Connection) -> Result<()> {
    let files: Vec<i64> = {
        let mut stmt = c.prepare(&format!(
            "SELECT json_extract(f.value, '$.id') FROM agent_steps s JOIN agent_step_parts p ON p.step_id = s.id, json_each(p.part, '$.draft.before.doc.attachments') f WHERE NOT {RECENT}"
        ))?;
        let ids = stmt.query_map([], |r| r.get(0))?;
        ids.collect::<rusqlite::Result<_>>()?
    };
    c.execute(&format!("DELETE FROM agent_steps WHERE NOT {RECENT}"), [])?;
    draft_files::purge_these(c, &files)?;
    Ok(())
}

/// The parts of a step in the order they were done, each with its row.
fn parts_of(c: &Connection, step: i64) -> Result<Vec<(Whose, Part, i64)>> {
    let mut stmt = c.prepare_cached("SELECT id, account_id, chat, part FROM agent_step_parts WHERE step_id = ?1 ORDER BY id")?;
    let rows = stmt.query_map([step], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, String>(3)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter().map(|(id, account, chat, part)| {
        let part = serde_json::from_str(&part)?;
        Ok((whose(account, chat, &part)?, part, id))
    }).collect()
}

/// The accounts a step was in. Empty: there's no such step (any more).
pub fn accounts_of(c: &Connection, step: i64) -> Result<HashSet<Whose>> {
    let there: bool = c.query_row(&format!("SELECT EXISTS (SELECT 1 FROM agent_steps WHERE id = ?1 AND {RECENT})"), [step], |r| r.get(0))?;
    Ok(if there { parts_of(c, step)?.into_iter().map(|p| p.0).collect() } else { HashSet::new() })
}

fn whose(account: Option<i64>, chat: Option<String>, part: &Part) -> Result<Whose> {
    match (account, chat, part) {
        (_, Some(id), Part::Chat { acct, .. }) => Ok(Whose::Chat(ChatAccount { id: id.parse()?, acct: acct.clone() })),
        (Some(account), None, _) => Ok(Whose::Mail(account)),
        _ => Err(AppError::Other("a step without an account".into())),
    }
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
    pub chats: Vec<(ChatAccount, String)>,
    pub kept: usize,
    /// It was undone before.
    pub already: bool,
}

/// Undoes a step, but for what has been changed since. None: there's no such step.
pub fn undo_in(state: &AppState, tx: &Connection, moved: &mut Moved, step: i64) -> Result<Option<Undone>> {
    let found: Option<(String, bool)> = tx.query_row(&format!("SELECT label, undone_at IS NOT NULL FROM agent_steps WHERE id = ?1 AND {RECENT}"), [step], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let Some((label, already)) = found else { return Ok(None) };
    let parts = parts_of(tx, step)?;
    let mail_of = |w: &Whose| if let Whose::Mail(a) = w { Some(*a) } else { None };
    let mut out = Undone { label, undone: 0, kept_ones: vec![], accounts: parts.iter().filter_map(|(w, ..)| mail_of(w)).collect(), chats: vec![], kept: 0, already };
    if already {
        return Ok(Some(out));
    }
    // All of a conversation goes back or nothing of it, so each part is looked at before any is undone.
    for (whose, part, _) in &parts {
        let as_left = match (part, whose) {
            (Part::Mail { undo, .. }, _) => actions::as_left(tx, undo)?.is_some(),
            (Part::Draft { id, before, after }, Whose::Mail(account)) => drafts::as_left(state, tx, *account, *id, before.as_deref(), after.as_deref())?,
            (Part::Chat { acct, chat, after, .. }, _) => state.chats.away(acct, chat)?.as_ref() == Some(after),
            _ => false,
        };
        if let Some(one) = part.thing(whose).filter(|one| !as_left && !out.kept_ones.contains(one)) {
            out.kept_ones.push(one);
        }
    }
    let mut all = HashSet::new();
    for (whose, part, _) in parts.iter().rev() {
        let Some(one) = part.thing(whose) else { continue };
        all.insert(one.clone());
        if out.kept_ones.contains(&one) {
            continue;
        }
        match (part, whose) {
            (Part::Mail { undo, .. }, _) => {
                if !actions::undo_unless_changed(tx, undo)? {
                    out.kept_ones.push(one);
                }
            }
            (Part::Draft { id, before, .. }, Whose::Mail(account)) => drafts::undo(tx, *account, *id, before.as_deref())?,
            (Part::Chat { acct, chat, before, after }, Whose::Chat(account)) => {
                if state.chats.set_away(acct, chat, after, before)? {
                    moved.note(acct, chat, after, before);
                    out.chats.push((account.clone(), chat.clone()));
                } else {
                    out.kept_ones.push(one);
                }
            }
            _ => {}
        }
    }
    for (whose, part, id) in &parts {
        let kept = part.thing(whose).is_some_and(|one| out.kept_ones.contains(&one));
        tx.execute("UPDATE agent_step_parts SET kept = ?2 WHERE id = ?1", params![id, kept])?;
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

/// The latest of them first, up to `most`, and whether there are more.
#[derive(Debug, Serialize)]
pub struct Listed {
    steps: Vec<Shown>,
    more: bool,
}

pub fn list(state: &AppState, most: u32) -> Result<Listed> {
    let (mut out, more, chats) = state.db.with(|c| {
        let mut steps = c.prepare(&format!(
            "SELECT id, at, label, undone_at IS NOT NULL FROM agent_steps s
             WHERE EXISTS (SELECT 1 FROM agent_step_parts p WHERE p.step_id = s.id) AND {RECENT} ORDER BY id DESC LIMIT ?1"
        ))?;
        let mut kept_rows = c.prepare("SELECT id FROM agent_step_parts WHERE step_id = ?1 AND kept")?;
        let mut subject = c.prepare("SELECT COALESCE(subject, '') FROM messages WHERE account_id = ?1 AND conversation_id = ?2 ORDER BY received_at LIMIT 1")?;
        let rows = steps.query_map([i64::from(most) + 1], |r| Ok(Shown { id: r.get(0)?, at: r.get(1)?, label: r.get(2)?, undone: r.get(3)?, subjects: vec![], things: 0, kept: 0 }))?;
        let mut out = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        let more = out.len() > most as usize;
        out.truncate(most as usize);
        let mut chats = Vec::new();
        for (i, step) in out.iter_mut().enumerate() {
            let kept_rows: HashSet<i64> = kept_rows.query_map([step.id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            // In the order they were done, each once: whether it was left alone, and a draft's subject.
            let mut all: Vec<(Thing, bool, Option<String>)> = Vec::new();
            for (whose, part, row) in parts_of(c, step.id)? {
                let (Some(thing), kept) = (part.thing(&whose), kept_rows.contains(&row)) else { continue };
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
                    Thing::Chat(account, chat) => chats.push((i, account.acct, chat)),
                }
            }
        }
        Ok((out, more, chats))
    })?;
    for (i, acct, chat) in chats {
        out[i].subjects.extend(state.chats.chat(&acct, &chat)?.map(|c| c.title));
    }
    Ok(Listed { steps: out, more })
}
