//! A Gmail account's own labels: which there are, which mail has them, and putting them on and
//! taking them off. Unlike a folder a message can have several, so nothing moves; what makes
//! mail leave the inbox is archiving it, which `label_many` does as well when asked to.
//!
//! Every message Gmail gives comes with its label ids (`gmail::parse_message`), so syncing keeps
//! them current. Mail cached before PeetMail kept them gets its labels once (`backfill`).

use std::collections::HashSet;

use reqwest::Method;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::actions::{self, UndoEntry};
use crate::db::{self, MailFolder, Mailbox};
use crate::error::{AppError, Result};
use crate::gmail;
use crate::outbox::{self, Op, GRACE};
use crate::state::AppState;

/// Gmail's own labels, which say where a message is or how it's marked. The colours of stars
/// are some too.
fn is_system(id: &str) -> bool {
    matches!(id, "INBOX" | "SENT" | "DRAFT" | "TRASH" | "SPAM" | "UNREAD" | "STARRED" | "IMPORTANT" | "CHAT") || id.starts_with("CATEGORY_") || id.ends_with("_STAR")
}

/// The user's labels among a message's.
pub fn own(ids: &[&str]) -> Vec<String> {
    ids.iter().filter(|l| !is_system(l)).map(|l| l.to_string()).collect()
}

/// Gives a message exactly these labels, as the server has them.
pub fn set(conn: &Connection, account_id: i64, remote_id: &str, labels: &[String]) -> Result<()> {
    let Some(id) = message(conn, account_id, remote_id)? else { return Ok(()) };
    let all = serde_json::to_string(labels)?;
    conn.execute("DELETE FROM message_labels WHERE message_id = ?1 AND label NOT IN (SELECT value FROM json_each(?2))", params![id, all])?;
    conn.execute("INSERT OR IGNORE INTO message_labels (message_id, label) SELECT ?1, value FROM json_each(?2)", params![id, all])?;
    Ok(())
}

/// What an `Op::Label` does, here.
pub fn change(conn: &Connection, account_id: i64, remote_id: &str, add: &[String], remove: &[String]) -> Result<()> {
    let Some(id) = message(conn, account_id, remote_id)? else { return Ok(()) };
    for l in remove {
        conn.execute("DELETE FROM message_labels WHERE message_id = ?1 AND label = ?2", params![id, l])?;
    }
    for l in add {
        conn.execute("INSERT OR IGNORE INTO message_labels (message_id, label) VALUES (?1, ?2)", params![id, l])?;
    }
    Ok(())
}

fn message(conn: &Connection, account_id: i64, remote_id: &str) -> Result<Option<i64>> {
    Ok(conn.query_row("SELECT id FROM messages WHERE account_id = ?1 AND remote_id = ?2", params![account_id, remote_id], |r| r.get(0)).optional()?)
}

// ---------- which there are ----------

/// Every signed-in account's labels, by name, to open or put on mail. `counted`: with how many
/// conversations in each have unread mail, which takes going through all of it.
pub fn list(conn: &Connection, counted: bool) -> Result<Vec<MailFolder>> {
    let unread = if counted { unread(conn)? } else { Default::default() };
    let mut stmt = conn.prepare_cached(
        "SELECT l.id, l.account_id, l.name, l.color FROM labels l WHERE l.account_id IN (SELECT id FROM signed_in)
         ORDER BY l.account_id, l.name COLLATE NOCASE, l.id",
    )?;
    let rows = stmt.query_map([], |r| {
        let whole: String = r.get(2)?;
        // Gmail nests them by name: "Clients/Acme" shows inside "Clients".
        let (parent, name) = match whole.rsplit_once('/') {
            Some((parent, name)) if !name.is_empty() => (parent.replace('/', " / "), name.to_string()),
            _ => (String::new(), whole.clone()),
        };
        let id = r.get(0)?;
        Ok(MailFolder { id, account_id: r.get(1)?, name, parent_path: parent, role: None, unread: unread.get(&id).copied().unwrap_or(0), label: true, color: r.get(3)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Conversations with unread mail in each label's view (`Scope::Label`).
fn unread(conn: &Connection) -> Result<std::collections::HashMap<i64, i64>> {
    // CROSS JOIN: from the unread mail to its conversations' labels, all in one go.
    let mut stmt = conn.prepare_cached(
        "WITH unread AS MATERIALIZED (
           SELECT DISTINCT m.account_id, m.conversation_id FROM messages m JOIN folders f ON f.id = m.folder_id
           WHERE m.is_read = 0 AND COALESCE(f.role, '') NOT IN ('deleteditems', 'junkemail') AND m.account_id IN (SELECT account_id FROM labels))
         SELECT id, COUNT(*) FROM (
           SELECT DISTINCT l.id, u.account_id, u.conversation_id FROM unread u
           CROSS JOIN messages x ON x.account_id = u.account_id AND x.conversation_id = u.conversation_id
           CROSS JOIN folders f ON f.id = x.folder_id
           CROSS JOIN message_labels ml ON ml.message_id = x.id
           CROSS JOIN labels l ON l.account_id = x.account_id AND l.remote_id = ml.label
           WHERE COALESCE(f.role, '') NOT IN ('deleteditems', 'junkemail'))
         GROUP BY id",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A conversation's labels, by name. Those of mail in Trash and Junk only for a view that
/// shows it (`shown`: that folder's role).
pub fn of_conversation(conn: &Connection, account_id: i64, conversation_id: &str, shown: Option<&str>) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(
        "SELECT DISTINCT l.id FROM messages m JOIN folders f ON f.id = m.folder_id
         JOIN message_labels ml ON ml.message_id = m.id
         JOIN labels l ON l.account_id = m.account_id AND l.remote_id = ml.label
         WHERE m.account_id = ?1 AND m.conversation_id = ?2
           AND (f.role IS ?3 OR COALESCE(f.role, '') NOT IN ('deleteditems', 'junkemail'))
         ORDER BY l.name COLLATE NOCASE",
    )?;
    let ids = stmt.query_map(params![account_id, conversation_id, shown], |r| r.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

/// How many of these conversations have each label that any of them has.
pub fn counts(conn: &Connection, targets: &[(i64, String)], from: Option<Mailbox>) -> Result<Vec<(i64, usize)>> {
    let mut out: std::collections::BTreeMap<i64, usize> = Default::default();
    for (account_id, conversation_id) in targets {
        for id in of_conversation(conn, *account_id, conversation_id, from.and_then(Mailbox::hidden_role))? {
            *out.entry(id).or_default() += 1;
        }
    }
    Ok(out.into_iter().collect())
}

/// An account's labels whose name is `name`, or end with it inside another ("acme" for
/// "Clients/Acme"), whole: how `label:` in a search reads it (query.rs).
pub fn named(conn: &Connection, account_id: i64, name: &str) -> Result<Vec<String>> {
    let (sql, param) = crate::query::path_ends_with("l.name", name);
    let mut stmt = conn.prepare(&format!("SELECT l.name FROM labels l WHERE {sql} AND l.account_id = ?"))?;
    let names = stmt.query_map(params![param, account_id], |r| r.get(0))?;
    Ok(names.collect::<rusqlite::Result<_>>()?)
}

fn by_id(conn: &Connection, account_id: i64, id: i64) -> Result<Option<(String, String)>> {
    Ok(conn.query_row("SELECT remote_id, name FROM labels WHERE id = ?1 AND account_id = ?2", [id, account_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
}

/// Stores an account's labels as Gmail lists them. Says whether anything changed.
fn store_list(conn: &mut Connection, account_id: i64, listed: &Value) -> Result<bool> {
    let all = |c: &Connection| -> Result<Vec<(String, String, Option<String>)>> {
        let mut stmt = c.prepare("SELECT remote_id, name, color FROM labels WHERE account_id = ?1 ORDER BY id")?;
        let rows = stmt.query_map([account_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    };
    let tx = conn.transaction()?;
    let before = all(&tx)?;
    let mut ids = Vec::new();
    for l in listed["labels"].as_array().into_iter().flatten() {
        let (Some(id), Some(name)) = (l["id"].as_str(), l["name"].as_str()) else { continue };
        // PeetMail's own, for snoozed mail, isn't one to look at or put on anything.
        if l["type"] != "user" || name == gmail::SNOOZE_LABEL {
            continue;
        }
        store_one(&tx, account_id, l)?;
        ids.push(id);
    }
    tx.execute("DELETE FROM labels WHERE account_id = ?1 AND remote_id NOT IN (SELECT value FROM json_each(?2))", params![account_id, serde_json::to_string(&ids)?])?;
    let changed = all(&tx)? != before;
    tx.commit()?;
    Ok(changed)
}

fn store_one(conn: &Connection, account_id: i64, l: &Value) -> Result<i64> {
    Ok(conn.query_row(
        "INSERT INTO labels (account_id, remote_id, name) VALUES (?1, ?2, ?3)
         ON CONFLICT (account_id, remote_id) DO UPDATE SET name = excluded.name RETURNING id",
        params![account_id, l["id"].as_str(), l["name"].as_str()],
        |r| r.get(0),
    )?)
}

/// Stores the colour of a label as Gmail has it on its own. Says whether it's another.
fn store_color(conn: &Connection, id: i64, l: &Value) -> Result<bool> {
    // It ends up in a style, so nothing but a colour.
    let color = l.pointer("/color/backgroundColor").and_then(Value::as_str).filter(|c| c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit()));
    conn.execute("UPDATE labels SET looked_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now') WHERE id = ?1", [id])?;
    Ok(conn.execute("UPDATE labels SET color = ?2 WHERE id = ?1 AND color IS NOT ?2", params![id, color])? > 0)
}

fn url() -> String {
    format!("{}/labels", gmail::base())
}

/// Held while labels are listed or one is made: a list from before one was made would take it
/// away again.
static LISTING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Brings the list of an account's labels up to date. Says whether anything changed.
pub async fn refresh(state: &AppState, account_id: i64) -> Result<bool> {
    let _listing = LISTING.lock().await;
    list_again(state, account_id).await
}

async fn list_again(state: &AppState, account_id: i64) -> Result<bool> {
    let listed = gmail::call(state, account_id, Method::GET, &url(), None).await?;
    state.db.with(|c| store_list(c, account_id, &listed))
}

/// Asks for the colours of labels that are new, and of each again after a day: the list leaves
/// them out. Says whether anything changed.
pub async fn colors(state: &AppState, account_id: i64) -> Result<bool> {
    let due: Vec<(i64, String)> = state.db.with(|c| {
        let mut stmt = c.prepare("SELECT id, remote_id FROM labels WHERE account_id = ?1 AND (looked_at IS NULL OR looked_at < strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-1 day'))")?;
        let rows = stmt.query_map([account_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })?;
    let mut any = false;
    for (id, remote) in due {
        match gmail::call(state, account_id, Method::GET, &format!("{}/{remote}", url()), None).await {
            Ok(l) => any |= state.db.with(|c| store_color(c, id, &l))?,
            // Deleted since it was listed.
            Err(AppError::Graph { status: 400 | 404, .. }) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(any)
}

/// Remembers that an account's mail has its labels.
pub fn backfilled_key(account_id: i64) -> String {
    format!("gmail_labels:{account_id}")
}

/// Gives mail that was cached before PeetMail kept labels the ones it has: one listing a label.
pub async fn backfill(state: &AppState, account_id: i64) -> Result<bool> {
    let key = backfilled_key(account_id);
    let labels: Vec<String> = state.db.with(|c| {
        if db::get_setting(c, &key)?.is_some() {
            return Ok(vec![]);
        }
        let mut stmt = c.prepare("SELECT remote_id FROM labels WHERE account_id = ?1")?;
        let ids = stmt.query_map([account_id], |r| r.get(0))?;
        Ok(ids.collect::<rusqlite::Result<_>>()?)
    })?;
    let (mut any, mut skipped) = (false, false);
    for label in labels {
        let asked = std::time::Instant::now();
        let ids = match gmail::list_window(state, account_id, &format!("includeSpamTrash=true&labelIds={label}")).await {
            // Deleted since it was listed.
            Err(AppError::Graph { status: 400 | 404, .. }) => continue,
            other => other?,
        };
        any |= state.db.with(|c| {
            let mut busy = outbox::busy_remote_ids(c, account_id)?;
            busy.extend(state.settled.since(account_id, asked));
            let tx = c.transaction()?;
            let mut stored = false;
            for id in &ids {
                // What's being changed is left alone, and asked about again next time: if the
                // change is undone, nothing else would say.
                if busy.contains(id) {
                    skipped = true;
                    continue;
                }
                change(&tx, account_id, id, std::slice::from_ref(&label), &[])?;
                stored = true;
            }
            tx.commit()?;
            Ok(stored)
        })?;
    }
    if !skipped {
        state.db.with(|c| db::set_setting(c, &key, "1"))?;
    }
    Ok(any)
}

/// Makes a label in Gmail (or finds the one that has this name) and gives its id here.
pub async fn create(state: &AppState, account_id: i64, name: &str) -> Result<i64> {
    // Around each "/" too: Gmail turns down "Clients / Acme".
    let name = name.split('/').map(str::trim).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("/");
    if name.is_empty() || name.eq_ignore_ascii_case(gmail::SNOOZE_LABEL) {
        return Err(AppError::Other("A label needs another name.".into()));
    }
    if state.db.with(|c| db::account_provider(c, account_id))? != "google" {
        return Err(AppError::Other("Only Gmail accounts have labels.".into()));
    }
    let _listing = LISTING.lock().await;
    let body = json!({ "name": name, "labelListVisibility": "labelShow", "messageListVisibility": "show" });
    match gmail::call(state, account_id, Method::POST, &url(), Some(&body)).await {
        Ok(made) => state.db.with(|c| store_one(c, account_id, &made)),
        // There's one already, in other capitals or made elsewhere meanwhile.
        Err(AppError::Graph { status: 400 | 409, message }) => {
            list_again(state, account_id).await?;
            let found = state.db.with(|c| {
                let id = c.query_row("SELECT id FROM labels WHERE account_id = ?1 AND name = ?2 COLLATE NOCASE", params![account_id, name], |r| r.get(0));
                Ok(id.optional()?)
            })?;
            found.ok_or_else(|| AppError::Other(format!("Gmail didn't make that label: {message}")))
        }
        Err(e) => Err(e),
    }
}

// ---------- putting them on and taking them off ----------

/// What `label_many` did.
#[derive(Debug, Default)]
pub struct Labelled {
    pub name: String,
    pub entries: Vec<UndoEntry>,
    /// Conversations that changed: one that was archived too has two entries.
    pub changed: usize,
}

/// Puts a label on conversations (`on`) or takes it off, in one transaction: on each of their
/// messages, as Gmail does, but for what's in Trash or Junk unless that's where they were picked
/// (`from`). `archive`: they leave the inbox as well, which makes it a move.
pub fn label_many(conn: &mut Connection, targets: &[(i64, String)], label_id: i64, on: bool, archive: bool, from: Option<Mailbox>) -> Result<Labelled> {
    let tx = conn.transaction()?;
    let mut out = Labelled::default();
    for (account_id, conversation_id) in targets {
        let (name, entries) = label_in(&tx, *account_id, conversation_id, label_id, on, archive, from)?;
        out.changed += usize::from(!entries.is_empty());
        out.entries.extend(entries);
        out.name = name;
    }
    actions::note_after(&tx, &mut out.entries)?;
    tx.commit()?;
    Ok(out)
}

/// `label_many` for one conversation, inside the caller's transaction: the label's name, and
/// what undoes it.
pub fn label_in(tx: &Connection, account_id: i64, conversation_id: &str, label_id: i64, on: bool, archive: bool, from: Option<Mailbox>) -> Result<(String, Vec<UndoEntry>)> {
    let (remote, name) = by_id(tx, account_id, label_id)?.ok_or_else(|| AppError::Other("that label isn't in this conversation's account".into()))?;
    let has: HashSet<i64> = {
        let mut stmt = tx.prepare_cached("SELECT message_id FROM message_labels ml JOIN messages m ON m.id = ml.message_id WHERE m.account_id = ?1 AND m.conversation_id = ?2 AND ml.label = ?3")?;
        let ids = stmt.query_map(params![account_id, conversation_id, remote], |r| r.get(0))?;
        ids.collect::<rusqlite::Result<_>>()?
    };
    let hidden: HashSet<i64> = db::list_folders(tx, account_id)?
        .into_iter()
        .filter(|f| matches!(f.role.as_deref(), Some("deleteditems" | db::JUNK_ROLE)) && f.role.as_deref() != from.and_then(Mailbox::hidden_role))
        .map(|f| f.id)
        .collect();
    let op = |on: bool| if on { Op::Label { add: vec![remote.clone()], remove: vec![] } } else { Op::Label { add: vec![], remove: vec![remote.clone()] } };
    let mut entry = UndoEntry { label: format!("{} {name}", if on { "Added" } else { "Removed" }), account_id, before: vec![], ops: vec![], snooze: None, followup: None, ..UndoEntry::default() };
    for m in db::conversation_states(tx, account_id, conversation_id, None)? {
        if hidden.contains(&m.folder_id) || has.contains(&m.id) == on {
            continue;
        }
        apply(tx, account_id, &m.remote_id, &op(on))?;
        let id = outbox::enqueue(tx, account_id, Some(&m.remote_id), &op(on), GRACE)?;
        // Nothing about the message but its labels goes back with an undo (`actions::undo_in`).
        entry.ops.push((id, m.remote_id.clone(), op(!on)));
    }
    let moved = if on && archive {
        let done = db::ensure_local_folder(tx, account_id, "archive", "Archive")?.id;
        let moved = actions::move_in(tx, account_id, conversation_id, done, from)?.1;
        // Turned down with its label, a message stays where it was.
        for (id, remote_id, back) in moved.iter().flat_map(|m| &m.ops) {
            if let Op::Move { destination, .. } = back
                && entry.ops.iter().any(|(_, labelled, _)| labelled == remote_id)
            {
                outbox::move_only_if_labelled(tx, *id, destination)?;
            }
        }
        moved
    } else {
        None
    };
    Ok((name, [Some(entry).filter(|e| !e.is_empty()), moved].into_iter().flatten().collect()))
}

/// Whether a message's labels are as an op that `back` takes back left them.
pub fn is_as_left(conn: &Connection, account_id: i64, remote_id: &str, back: &Op) -> Result<bool> {
    let Op::Label { add, remove } = back else { return Ok(true) };
    let mut has = conn.prepare_cached("SELECT EXISTS (SELECT 1 FROM message_labels ml JOIN messages m ON m.id = ml.message_id WHERE m.account_id = ?1 AND m.remote_id = ?2 AND ml.label = ?3)")?;
    for (labels, there) in [(add, false), (remove, true)] {
        for label in labels {
            if has.query_row(params![account_id, remote_id, label], |r| r.get::<_, bool>(0))? != there {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Makes an op's change to a message's labels here, if that's what it is.
pub fn apply(conn: &Connection, account_id: i64, remote_id: &str, op: &Op) -> Result<()> {
    if let Op::Label { add, remove } = op { change(conn, account_id, remote_id, add, remove) } else { Ok(()) }
}

/// An op Gmail turned down (the label was deleted there meanwhile): it's taken back here, and so
/// is the move that came with it. Says whether it was about labels.
pub fn take_back(conn: &Connection, account_id: i64, remote_id: &str, op_id: i64, op: &Op) -> Result<bool> {
    let Op::Label { add, remove } = op else { return Ok(false) };
    change(conn, account_id, remote_id, remove, add)?;
    if let Some(back_to) = outbox::drop_move_with_label(conn, account_id, remote_id, op_id)? {
        let role = if back_to == actions::SNOOZE_DEST { actions::SNOOZED_ROLE } else { &back_to };
        conn.execute(
            "UPDATE messages SET folder_id = (SELECT id FROM folders WHERE account_id = ?1 AND role = ?3)
             WHERE account_id = ?1 AND remote_id = ?2 AND EXISTS (SELECT 1 FROM folders WHERE account_id = ?1 AND role = ?3)",
            params![account_id, remote_id, role],
        )?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::{undo_group, Action, UndoGroup};
    use crate::db::{Db, MessageUpsert, Scope};
    use crate::query;

    /// A Gmail account with the labels Clients/Acme (L1) and To do (L2): conversation `trip` has
    /// an inbox message, an archived one (L2) and a deleted one; `bill` is in the inbox.
    fn gmail() -> (Db, i64) {
        let db = Db::open_in_memory().unwrap();
        let a = db
            .with(|c| {
                let a = db::upsert_account(c, "google", "b@gmail.com", None, b"t")?.id;
                store_list(c, a, &listed())?;
                for (id, conversation, role, labels) in [("t1", "trip", "archive", vec!["L2"]), ("t2", "trip", "inbox", vec![]), ("t3", "trip", "deleteditems", vec!["L1"]), ("b1", "bill", "inbox", vec![])] {
                    let folder = db::ensure_local_folder(c, a, role, role)?.id;
                    let n = id.as_bytes()[1] - b'0';
                    let m = MessageUpsert {
                        remote_id: id.into(),
                        conversation_id: Some(conversation.into()),
                        received_at: Some(format!("2026-10-0{n}T10:00:00Z")),
                        is_read: Some(false),
                        labels: Some(labels.into_iter().map(String::from).collect()),
                        ..Default::default()
                    };
                    db::upsert_message(c, a, folder, &m)?;
                }
                Ok(a)
            })
            .unwrap();
        (db, a)
    }

    fn listed() -> Value {
        json!({ "labels": [
            { "id": "INBOX", "name": "INBOX", "type": "system" },
            { "id": "L2", "name": "To do", "type": "user" },
            { "id": "L1", "name": "Clients/Acme", "type": "user" },
            { "id": "L9", "name": gmail::SNOOZE_LABEL, "type": "user" },
        ] })
    }

    fn id_of(c: &Connection, name: &str) -> i64 {
        c.query_row("SELECT id FROM labels WHERE name = ?1", [name], |r| r.get(0)).unwrap()
    }

    /// The messages with a label, by Gmail's ids.
    fn with(c: &Connection, label: &str) -> String {
        c.query_row("SELECT COALESCE(group_concat(r, ' '), '') FROM (SELECT m.remote_id AS r FROM message_labels ml JOIN messages m ON m.id = ml.message_id WHERE ml.label = ?1 ORDER BY r)", [label], |r| r.get(0)).unwrap()
    }

    fn queued(c: &Connection) -> Vec<(String, Op)> {
        let mut stmt = c.prepare("SELECT remote_id, op FROM outbox ORDER BY id").unwrap();
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?))).unwrap();
        rows.map(|r| r.unwrap()).map(|(id, op)| (id, serde_json::from_str(&op).unwrap())).collect()
    }

    fn shown(c: &Connection, scope: Scope, q: &str) -> Vec<String> {
        db::list_threads(c, scope, &query::compile(q), None, 50).unwrap().into_iter().map(|t| t.conversation_id).collect()
    }

    fn one(a: i64, conversation: &str) -> Vec<(i64, String)> {
        vec![(a, conversation.to_string())]
    }

    #[test]
    fn the_list_is_gmails_without_its_own_and_ours() {
        let (db, a) = gmail();
        db.with(|c| {
            for (name, color) in [("Clients/Acme", "red; x"), ("To do", "#16a765")] {
                let id = id_of(c, name);
                assert_eq!(store_color(c, id, &json!({ "color": { "backgroundColor": color } }))?, name == "To do");
            }
            let all: Vec<_> = list(c, true)?.into_iter().map(|l| (l.parent_path, l.name, l.color, l.unread)).collect();
            assert_eq!(all, [
                // Its only mail is in Trash, and what isn't a colour stays out of the page.
                ("Clients".to_string(), "Acme".to_string(), None, 0),
                (String::new(), "To do".into(), Some("#16a765".into()), 1),
            ]);
            assert!(!store_list(c, a, &listed())?, "nothing changed, and the colour stays though the list has none");
            assert_eq!(list(c, false)?.iter().map(|l| l.unread).sum::<i64>(), 0);
            let acme = id_of(c, "Clients/Acme");
            let renamed = json!({ "labels": [{ "id": "L1", "name": "Acme", "type": "user" }] });
            assert!(store_list(c, a, &renamed)?);
            assert_eq!(id_of(c, "Acme"), acme, "renamed, it's the same one");
            assert_eq!(list(c, true)?.len(), 1);
            // One deleted and made again isn't the one an open view or an undo knew.
            store_list(c, a, &json!({ "labels": [] }))?;
            store_list(c, a, &renamed)?;
            assert!(id_of(c, "Acme") > acme);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_sync_says_exactly_which_labels_a_message_has() {
        let (db, a) = gmail();
        db.with(|c| {
            set(c, a, "t2", &["L1".into(), "L2".into()])?;
            set(c, a, "t1", &[])?;
            assert_eq!((with(c, "L1"), with(c, "L2")), ("t2 t3".to_string(), "t2".to_string()));
            assert_eq!(own(&["INBOX", "L1", "CATEGORY_UPDATES", "STARRED", "BLUE_STAR", "IMPORTANT"]), ["L1"]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_labels_view_has_whole_conversations_but_not_deleted_mail() {
        let (db, a) = gmail();
        db.with(|c| {
            let (acme, todo) = (id_of(c, "Clients/Acme"), id_of(c, "To do"));
            assert_eq!(shown(c, Scope::Label(acme), ""), Vec::<String>::new());
            let rows = db::list_threads(c, Scope::Label(todo), &query::compile(""), None, 50)?;
            assert_eq!((rows.len(), rows[0].message_count, &rows[0].labels), (1, 2, &vec![todo]));
            assert_eq!(rows[0].received_at, "2026-10-02T10:00:00Z", "its newest mail, labelled or not");
            // In Trash the deleted message's label shows.
            assert_eq!(db::list_threads(c, Scope::Role("deleteditems"), &query::compile(""), None, 50)?[0].labels, [acme, todo]);
            assert_eq!(db::conversation_row(c, a, "trip")?.unwrap().labels, [todo]); // as listed in Snoozed
            let by_message: Vec<_> = db::get_thread(c, a, "trip", None)?.into_iter().map(|m| m.labels).collect();
            assert_eq!(by_message, [vec![todo], vec![]]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn labels_go_on_every_message_that_lacks_them_and_undo_takes_off_only_those() {
        let (db, a) = gmail();
        db.with(|c| {
            let todo = id_of(c, "To do");
            let did = label_many(c, &[(a, "trip".into()), (a, "bill".into())], todo, true, false, None)?;
            assert_eq!((did.changed, did.entries.len(), did.name.as_str()), (2, 2, "To do"));
            assert_eq!(with(c, "L2"), "b1 t1 t2");
            let add = Op::Label { add: vec!["L2".into()], remove: vec![] };
            assert_eq!(queued(c), [("t2".to_string(), add.clone()), ("b1".into(), add)], "t1 had it");
            assert!(label_many(c, &one(a, "trip"), todo, true, false, None)?.entries.is_empty());

            // One of them has been sent, so that's put right on the server.
            c.execute("UPDATE outbox SET status = 'inflight' WHERE remote_id = 't2'", [])?;
            undo_group(c, &UndoGroup { label: String::new(), entries: did.entries, rules: vec![] })?;
            assert_eq!(with(c, "L2"), "t1");
            assert_eq!(queued(c).last().unwrap(), &("t2".to_string(), Op::Label { add: vec![], remove: vec!["L2".into()] }));
            assert_eq!(queued(c).len(), 2);

            let did = label_many(c, &one(a, "trip"), todo, false, false, None)?;
            assert_eq!((with(c, "L2"), did.entries[0].label.as_str()), (String::new(), "Removed To do"));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_move_labels_and_archives_as_one_step() {
        let (db, a) = gmail();
        db.with(|c| {
            let acme = id_of(c, "Clients/Acme");
            let did = label_many(c, &one(a, "trip"), acme, true, true, None)?;
            assert_eq!((did.changed, did.entries.len()), (1, 2));
            assert_eq!(shown(c, Scope::Inbox, ""), ["bill"]);
            assert_eq!(shown(c, Scope::Label(acme), ""), ["trip"]);
            undo_group(c, &UndoGroup { label: String::new(), entries: did.entries, rules: vec![] })?;
            assert_eq!(shown(c, Scope::Inbox, ""), ["trip", "bill"]);
            assert_eq!(with(c, "L1"), "t3");
            assert!(queued(c).is_empty());
            // It has the label already: it's still archived.
            label_many(c, &one(a, "trip"), acme, true, false, None)?;
            assert_eq!(label_many(c, &one(a, "trip"), acme, true, true, None)?.changed, 1);
            assert_eq!(shown(c, Scope::Inbox, ""), ["bill"]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn deleted_mail_is_labelled_only_from_trash() {
        let (db, a) = gmail();
        db.with(|c| {
            let todo = id_of(c, "To do");
            label_many(c, &one(a, "trip"), todo, true, false, Some(Mailbox::Trash))?;
            assert_eq!(with(c, "L2"), "t1 t2 t3");
            assert_eq!(counts(c, &[(a, "trip".into()), (a, "bill".into())], None)?, [(todo, 1)]);
            assert_eq!(counts(c, &one(a, "trip"), Some(Mailbox::Trash))?.len(), 2);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_label_of_another_account_goes_on_nothing() {
        let (db, a) = gmail();
        db.with(|c| {
            let b = db::upsert_account(c, "google", "c@gmail.com", None, b"t")?.id;
            // Gmail numbers each account's from one.
            store_list(c, b, &json!({ "labels": [{ "id": "L2", "name": "Theirs", "type": "user" }] }))?;
            let theirs = id_of(c, "Theirs");
            assert!(label_many(c, &one(a, "bill"), theirs, true, false, None).is_err());
            assert_eq!(shown(c, Scope::Label(theirs), ""), Vec::<String>::new());
            assert!(shown(c, Scope::AllMail, "label:theirs").is_empty());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn what_gmail_turns_down_is_taken_back() {
        let (db, a) = gmail();
        db.with(|c| {
            let op = Op::Label { add: vec!["L1".into()], remove: vec!["L2".into()] };
            apply(c, a, "t1", &op)?;
            assert_eq!((with(c, "L1"), with(c, "L2")), ("t1 t3".to_string(), String::new()));
            assert!(take_back(c, a, "t1", 1, &op)?);
            assert_eq!((with(c, "L1"), with(c, "L2")), ("t3".to_string(), "t1".to_string()));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_move_whose_label_is_turned_down_doesnt_happen() {
        let (db, a) = gmail();
        db.with(|c| {
            let acme = id_of(c, "Clients/Acme");
            let did = label_many(c, &one(a, "trip"), acme, true, true, None)?;
            assert!(shown(c, Scope::Inbox, "").iter().all(|t| t != "trip"));
            let (id, op): (i64, String) = c.query_row("SELECT id, op FROM outbox WHERE remote_id = 't2' ORDER BY id LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
            c.execute("UPDATE outbox SET status = 'failed' WHERE id = ?1", [id])?;
            take_back(c, a, "t2", id, &serde_json::from_str(&op)?)?;
            assert_eq!(shown(c, Scope::Inbox, ""), ["trip", "bill"], "still in the inbox");
            assert_eq!(c.query_row("SELECT COUNT(*) FROM outbox WHERE remote_id = 't2' AND status = 'pending'", [], |r| r.get::<_, i64>(0))?, 0);

            // Undone after that, the label isn't touched again: here or in Gmail.
            undo_group(c, &UndoGroup { label: String::new(), entries: did.entries, rules: vec![] })?;
            assert_eq!(with(c, "L1"), "t3");
            assert!(!queued(c).iter().skip(1).any(|(id, op)| id == "t2" && matches!(op, Op::Label { .. })));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn undoing_a_label_leaves_the_rest_of_the_message_as_it_is_now() {
        let (db, a) = gmail();
        db.with(|c| {
            let did = label_many(c, &one(a, "bill"), id_of(c, "To do"), true, false, None)?;
            c.execute("UPDATE messages SET is_read = 1, is_flagged = 1 WHERE remote_id = 'b1'", [])?;
            undo_group(c, &UndoGroup { label: String::new(), entries: did.entries, rules: vec![] })?;
            assert_eq!(c.query_row("SELECT is_read, is_flagged FROM messages WHERE remote_id = 'b1'", [], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?, (1, 1));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn unread_counts_are_of_what_the_view_shows() {
        let (db, a) = gmail();
        db.with(|c| {
            // The labelled message is read; the reply to it isn't.
            c.execute("UPDATE messages SET is_read = 1 WHERE remote_id = 't1'", [])?;
            let count = |c: &Connection, name: &str| list(c, true).unwrap().into_iter().find(|l| l.name == name).unwrap().unread;
            assert_eq!((count(c, "To do"), count(c, "Acme")), (1, 0));
            c.execute("UPDATE messages SET is_read = 1 WHERE remote_id = 't2' AND account_id = ?1", [a])?;
            assert_eq!(count(c, "To do"), 0, "what's unread is in Trash");
            Ok(())
        })
        .unwrap();
    }

    /// Splits count with this on every refresh, and the Inbox tab with its opposite.
    #[test]
    fn a_label_in_a_split_is_quick_in_a_large_mailbox() {
        let (db, a) = gmail();
        db.with(|c| {
            let inbox = db::ensure_local_folder(c, a, "inbox", "Inbox")?.id;
            c.execute(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000)
                 INSERT INTO messages (id, account_id, folder_id, remote_id, conversation_id, subject, received_at, sort_at, preview, is_read)
                 SELECT 1000 + i, ?1, ?2, 'x' || i, 'y' || i, '', '2026-10-01T10:00:00Z', '2026-10-01T10:00:00Z', '', i % 2 FROM n",
                [a, inbox],
            )?;
            c.execute("INSERT INTO message_labels SELECT id, 'L2' FROM messages WHERE id > 1000 AND id % 2 = 0", [])?;
            let started = std::time::Instant::now();
            let queries = ["label:to-do".to_string()];
            let (own, _) = db::count_threads(c, Scope::Inbox, &query::split_filter(&queries, 1))?;
            let (rest, _) = db::count_threads(c, Scope::Inbox, &query::split_filter(&queries, 0))?;
            assert_eq!((own, rest), (10_001, 10_001));
            // Tens of milliseconds; it was over a second when it went through them all for each.
            assert!(started.elapsed().as_millis() < 1000, "took {:?}", started.elapsed());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn searches_find_labels_and_folders_by_name() {
        let (db, a) = gmail();
        db.with(|c| {
            label_many(c, &one(a, "bill"), id_of(c, "Clients/Acme"), true, false, None)?;
            for q in ["label:acme", "label:Clients/Acme", "folder:acme", "label:\"clients/acme\""] {
                assert_eq!(shown(c, Scope::AllMail, q), ["bill"], "{q}");
            }
            for q in ["label:to-do", "label:\"to do\"", "-label:acme"] {
                assert_eq!(shown(c, Scope::AllMail, q), ["trip"], "{q}");
            }
            // Whole names, nothing read as a pattern.
            for q in ["label:clients", "label:cme", "label:%", "label:to_do"] {
                assert!(shown(c, Scope::AllMail, q).is_empty(), "{q}");
            }
            assert_eq!(named(c, a, "acme")?, ["Clients/Acme"]);

            let m = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            db::store_custom_folders(c, m, &[db::ListedFolder { remote_id: "F".into(), name: "Big Co".into(), parent_path: "Inbox / Clients".into(), total: 1, unread: 0 }])?;
            let folder = db::custom_folders(c, m)?[0].id;
            db::upsert_message(c, m, folder, &MessageUpsert { remote_id: "o1".into(), conversation_id: Some("order".into()), received_at: Some("2026-10-05T10:00:00Z".into()), ..Default::default() })?;
            for q in ["folder:\"big co\"", "label:big-co", "folder:clients/big-co"] {
                assert_eq!(shown(c, Scope::AllMail, q), ["order"], "{q}");
            }
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn archiving_in_a_label_keeps_it() {
        let (db, a) = gmail();
        db.with(|c| {
            let todo = id_of(c, "To do");
            crate::actions::apply(c, a, "trip", Action::Archive)?;
            assert_eq!(shown(c, Scope::Label(todo), ""), ["trip"]);
            Ok(())
        })
        .unwrap();
    }
}
