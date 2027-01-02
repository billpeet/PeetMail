//! What agents changed, and undoing it. Each thing they do is a step with a number, kept in the
//! database with what undoes it, in the transaction that made the change. So nothing an agent
//! did can't be undone because PeetMail was restarted meanwhile. Your own steps are in
//! `AppState::undo`, and `z` takes back only those.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::actions::{self, UndoEntry};
use crate::context::Core;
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
    Mail { conversation: String, undo: UndoEntry },
}

#[derive(Debug, Clone, Serialize)]
pub struct Made {
    pub id: i64,
    pub label: String,
}

/// Keeps a step, in the caller's transaction.
pub fn record(tx: &Connection, label: &str, parts: &[(i64, Part)]) -> Result<Made> {
    let id: i64 = tx.query_row("INSERT INTO agent_steps (label) VALUES (?1) RETURNING id", [label], |r| r.get(0))?;
    let mut add = tx.prepare_cached("INSERT INTO agent_step_parts (step_id, account_id, part) VALUES (?1, ?2, ?3)")?;
    for (account, part) in parts {
        add.execute(params![id, account, serde_json::to_string(part)?])?;
    }
    tx.execute("DELETE FROM agent_steps WHERE id <= ?1 OR at < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?2)", params![id - MOST, format!("-{DAYS} days")])?;
    Ok(Made { id, label: label.into() })
}

/// Tells the window of a step, once it's in the database.
pub fn tell(core: &Core, made: Option<&Made>) {
    let _ = core.emit(EVENT, made);
}

/// The accounts a step was in. Empty: there's no such step (any more).
pub fn accounts_of(c: &Connection, step: i64) -> Result<Vec<i64>> {
    let mut stmt = c.prepare_cached("SELECT DISTINCT account_id FROM agent_step_parts WHERE step_id = ?1")?;
    let ids = stmt.query_map([step], |r| r.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

/// What came of undoing one.
#[derive(Debug, PartialEq, Serialize)]
pub struct Undone {
    pub label: String,
    /// Conversations that are as they were before it.
    pub undone: usize,
    /// Conversations that have been changed since, and were left alone: account and id.
    #[serde(skip)]
    pub kept_ones: Vec<(i64, String)>,
    pub kept: usize,
    /// It was undone before.
    pub already: bool,
}

/// Undoes a step, but for what has been changed since. None: there's no such step.
pub fn undo_in(tx: &Connection, step: i64) -> Result<Option<Undone>> {
    let found: Option<(String, bool)> = tx.query_row("SELECT label, undone_at IS NOT NULL FROM agent_steps WHERE id = ?1", [step], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let Some((label, already)) = found else { return Ok(None) };
    let mut out = Undone { label, undone: 0, kept_ones: vec![], kept: 0, already };
    if already {
        return Ok(Some(out));
    }
    let parts: Vec<(i64, i64, String)> = {
        let mut stmt = tx.prepare_cached("SELECT id, account_id, part FROM agent_step_parts WHERE step_id = ?1 ORDER BY id DESC")?;
        let rows = stmt.query_map([step], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut all = std::collections::HashSet::new();
    for (id, account, part) in parts {
        let Part::Mail { conversation, undo } = serde_json::from_str(&part)?;
        let one = (account, conversation);
        if !actions::undo_unless_changed(tx, &undo)? {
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
    /// The subjects of the first few conversations, and how many there are in all.
    subjects: Vec<String>,
    conversations: usize,
    undone: bool,
    /// Conversations that were left alone when it was undone.
    kept: usize,
}

/// The latest first.
pub fn list(state: &AppState) -> Result<Vec<Shown>> {
    state.db.with(|c| {
        let mut steps = c.prepare(
            "SELECT id, at, label, undone_at IS NOT NULL FROM agent_steps s
             WHERE EXISTS (SELECT 1 FROM agent_step_parts p WHERE p.step_id = s.id) ORDER BY id DESC LIMIT ?1",
        )?;
        let mut parts = c.prepare("SELECT account_id, part, kept FROM agent_step_parts WHERE step_id = ?1 ORDER BY id")?;
        let mut subject = c.prepare("SELECT COALESCE(subject, '') FROM messages WHERE account_id = ?1 AND conversation_id = ?2 ORDER BY received_at LIMIT 1")?;
        let rows = steps.query_map([SHOWN], |r| Ok(Shown { id: r.get(0)?, at: r.get(1)?, label: r.get(2)?, undone: r.get(3)?, subjects: vec![], conversations: 0, kept: 0 }))?;
        let mut out = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        for step in &mut out {
            let rows = parts.query_map([step.id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?)))?;
            // In the order they were done, each once: whether it was left alone.
            let mut all: Vec<((i64, String), bool)> = Vec::new();
            for row in rows {
                let (account, part, kept) = row?;
                let Part::Mail { conversation, .. } = serde_json::from_str(&part)?;
                match all.iter_mut().find(|(one, _)| one.0 == account && one.1 == conversation) {
                    Some((_, was)) => *was |= kept,
                    None => all.push(((account, conversation), kept)),
                }
            }
            step.conversations = all.len();
            step.kept = all.iter().filter(|(_, kept)| *kept).count();
            for ((account, conversation), _) in all.iter().take(SUBJECTS) {
                step.subjects.extend(subject.query_row(params![account, conversation], |r| r.get::<_, String>(0)).optional()?);
            }
        }
        Ok(out)
    })
}
