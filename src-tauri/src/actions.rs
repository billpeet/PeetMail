//! Conversation-level triage (archive, delete, back to the inbox, read state, flag) with undo.
//! Each action updates SQLite immediately and queues the matching outbox ops.

use std::collections::HashSet;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::db::{self, MessageState, JUNK_ROLE};
use crate::error::{AppError, Result};
use crate::followups;
use crate::outbox::{self, Op, GRACE};
use crate::screen;

/// What an action does to one message in SQLite.
type LocalChange = Box<dyn Fn(&Connection, &MessageState) -> Result<()>>;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    /// Inbox (and snoozed) mail to Archive (Done), and filed mail when taken in its folder.
    Archive,
    /// Archive, taken in the Snoozed view: a reminder still waiting for a reply goes too.
    ArchiveSnoozed,
    /// Inbox, snoozed, archived, filed and junk mail to Deleted Items.
    Trash,
    /// Archived and deleted mail back to the inbox ("not done", restore from Trash).
    MoveToInbox,
    /// Inbox, snoozed, archived, filed and deleted mail to Junk (Gmail: reported as spam).
    Spam,
    /// Junk back to the inbox.
    NotSpam,
    MarkRead,
    MarkUnread,
    Flag,
    Unflag,
}

impl Action {
    fn label(self) -> &'static str {
        match self {
            Action::Archive | Action::ArchiveSnoozed => "Archived",
            Action::Trash => "Deleted",
            Action::MoveToInbox => "Moved to Inbox",
            Action::Spam => "Marked as spam",
            Action::NotSpam => "Not spam: moved to Inbox",
            Action::MarkRead => "Marked as read",
            Action::MarkUnread => "Marked as unread",
            Action::Flag => "Flagged",
            Action::Unflag => "Unflagged",
        }
    }
}

/// What it takes to reverse one applied action.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UndoEntry {
    pub label: String,
    pub account_id: i64,
    /// Local state of each touched message before the action.
    pub before: Vec<MessageState>,
    /// (outbox id, target remote id, op that reverses it on the server)
    pub ops: Vec<(i64, String, Op)>,
    /// A snooze this action set: (conversation id, the snooze it replaced, if any).
    pub snooze: Option<(String, Option<String>)>,
    /// A "no reply" reminder this action changed.
    pub followup: Option<followups::Change>,
    /// How it left things (`note_after`).
    pub after: Option<After>,
    /// Rules that start later now, as mail they had moved came back to the inbox.
    #[serde(default)]
    pub rules: Vec<screen::Change>,
    /// The conversation it was done to (`note_after`).
    #[serde(default)]
    pub conversation: Option<String>,
}

/// How an action left the messages it touched, in the order of `UndoEntry::before`, and the
/// snooze it set. What isn't so any more has been changed since.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct After {
    messages: Vec<MessageState>,
    snoozed_until: Option<String>,
}

impl UndoEntry {
    /// Nothing needed doing.
    pub fn is_empty(&self) -> bool {
        self.before.is_empty() && self.ops.is_empty() && self.snooze.is_none() && self.followup.is_none()
    }
}

/// One undo step: a single action, or one taken on several conversations at once
/// (one `z` reverses all of it).
#[derive(Debug, Clone)]
pub struct UndoGroup {
    pub label: String,
    pub entries: Vec<UndoEntry>,
    /// Senders blocked and conversations muted with it (screen.rs).
    pub rules: Vec<screen::Change>,
}

/// Toast and undo label for an action on `n` conversations: "Archived", "Archived 3 conversations".
pub fn batch_label(label: &str, n: usize) -> String {
    if n == 1 { label.to_string() } else { format!("{label} {n} conversations") }
}

/// Notes how these actions left things, in the transaction they were done in.
pub fn note_after(tx: &Connection, entries: &mut [UndoEntry]) -> Result<()> {
    for e in entries {
        let mut messages = Vec::with_capacity(e.before.len());
        for m in &e.before {
            messages.push(db::message_state(tx, e.account_id, &m.remote_id)?.unwrap_or_else(|| m.clone()));
        }
        let snoozed_until = match &e.snooze {
            Some((conversation_id, _)) => snoozed_until(tx, e.account_id, conversation_id)?,
            None => None,
        };
        e.after = Some(After { messages, snoozed_until });
        e.conversation = match (e.before.first().map(|m| &m.remote_id).or(e.ops.first().map(|o| &o.1)), &e.snooze, &e.followup) {
            (Some(remote_id), ..) => tx.query_row("SELECT conversation_id FROM messages WHERE account_id = ?1 AND remote_id = ?2", params![e.account_id, remote_id], |r| r.get(0)).optional()?,
            (None, Some((conversation, _)), _) => Some(conversation.clone()),
            (None, None, change) => change.as_ref().map(|c| c.conversation_id.clone()),
        };
    }
    Ok(())
}

fn snoozed_until(conn: &Connection, account_id: i64, conversation_id: &str) -> Result<Option<String>> {
    Ok(conn.query_row("SELECT until FROM snoozes WHERE account_id = ?1 AND conversation_id = ?2", params![account_id, conversation_id], |r| r.get(0)).optional()?)
}

/// Outbox destination for snoozed mail; resolved to the hidden server folder when sent.
pub const SNOOZE_DEST: &str = "peetmail:snoozed";
pub const SNOOZED_ROLE: &str = "snoozed";

fn now_iso() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// Snoozes a conversation until `until`: its inbox messages (and those in the custom folder
/// it was snoozed from, `view`) move to the Snoozed folder now and come back to the inbox
/// (unread, on top) when it's due. Snoozing an already snoozed conversation just changes the time.
#[cfg(test)]
pub fn snooze(conn: &mut Connection, account_id: i64, conversation_id: &str, until: chrono::DateTime<chrono::Utc>, view: Option<i64>) -> Result<UndoEntry> {
    let tx = conn.transaction()?;
    let entry = snooze_in(&tx, account_id, conversation_id, until, view)?;
    tx.commit()?;
    Ok(entry)
}

/// Where messages can be taken from: folder row id -> the outbox destination that puts one back.
type Origins = std::collections::HashMap<i64, String>;

/// An account's folders with these roles.
fn origins(tx: &Connection, account_id: i64, roles: &[&str]) -> Result<Origins> {
    let mut out = Origins::new();
    for role in roles {
        if let Some(f) = db::folder_by_role(tx, account_id, role)? {
            // Snoozed mail goes back to the snooze folder, which the outbox resolves.
            out.insert(f.id, if *role == SNOOZED_ROLE { SNOOZE_DEST.into() } else { role.to_string() });
        }
    }
    Ok(out)
}

/// The custom folder an action was taken in, if it's this account's.
fn viewed_folder(tx: &Connection, account_id: i64, view: Option<i64>) -> Result<Option<(i64, String)>> {
    let folder = view.map(|id| db::folder_by_id(tx, account_id, id)).transpose()?.flatten();
    Ok(folder.filter(|f| f.role.is_none()).map(|f| (f.id, f.remote_id)))
}

/// Moves a conversation's messages out of the `origin` folders into `target` (row id, outbox
/// destination), and gives what undoes it.
fn move_messages(tx: &Connection, account_id: i64, all: &[MessageState], origin: &Origins, target: (i64, &str), label: String) -> Result<UndoEntry> {
    let targets: Vec<MessageState> = all.iter().filter(|m| m.folder_id != target.0 && origin.contains_key(&m.folder_id)).cloned().collect();
    let (mut ops, mut rules) = (Vec::with_capacity(targets.len()), Vec::new());
    for m in &targets {
        // If this can't be done, it has to come back to Snoozed.
        let snoozed_until: Option<String> = if origin[&m.folder_id] == SNOOZE_DEST {
            tx.query_row(
                "SELECT until FROM snoozes s JOIN messages m USING (account_id, conversation_id) WHERE m.id = ?1",
                [m.id],
                |r| r.get(0),
            )
            .optional()?
        } else {
            None
        };
        let remote = Op::Move { destination: target.1.into(), snoozed_until, only_from: None, back_to: None };
        db::set_folder(tx, m.id, target.0)?;
        if target.1 == "inbox" {
            rules.extend(screen::let_back(tx, m.id)?);
        }
        let id = outbox::enqueue(tx, account_id, Some(&m.remote_id), &remote, GRACE)?;
        ops.push((id, m.remote_id.clone(), Op::move_to(&origin[&m.folder_id])));
    }
    Ok(UndoEntry { label, account_id, before: targets, ops, rules, ..UndoEntry::default() })
}

/// Moves conversations to one of their account's folders (a custom one, Inbox or Archive), in
/// one transaction. All of each conversation goes but what you sent, and what's in Trash or
/// Junk unless that's where it was opened (`from`). Returns the folder's name as shown and an
/// entry for each conversation that changed.
pub fn move_many(conn: &mut Connection, targets: &[(i64, String)], folder_id: i64, from: Option<db::Mailbox>) -> Result<(String, Vec<UndoEntry>)> {
    let tx = conn.transaction()?;
    let mut name = String::new();
    let mut out = Vec::new();
    for (account_id, conversation_id) in targets {
        let (folder, entry) = move_in(&tx, *account_id, conversation_id, folder_id, from)?;
        name = folder;
        out.extend(entry);
    }
    note_after(&tx, &mut out)?;
    tx.commit()?;
    Ok((name, out))
}

/// `move_many` for one conversation, inside the caller's transaction.
pub fn move_in(tx: &Connection, account_id: i64, conversation_id: &str, folder_id: i64, from: Option<db::Mailbox>) -> Result<(String, Option<UndoEntry>)> {
    let folder = db::folder_by_id(tx, account_id, folder_id)?.ok_or_else(|| AppError::Other("that folder isn't in this conversation's account".into()))?;
    let (name, dest): (String, String) = match folder.role.as_deref() {
        None => (folder.name, folder.remote_id),
        Some("inbox") => ("Inbox".into(), "inbox".into()),
        Some("archive") => ("Done".into(), "archive".into()),
        Some(_) => return Err(AppError::Other("mail can't be moved to that folder".into())),
    };
    let mut origin = origins(tx, account_id, &["inbox", SNOOZED_ROLE, "archive"])?;
    origin.extend(from.and_then(db::Mailbox::hidden_role).map(|r| origins(tx, account_id, &[r])).transpose()?.unwrap_or_default());
    origin.extend(db::custom_folders(tx, account_id)?.into_iter().map(|f| (f.id, f.remote_id)));
    let all = db::conversation_states(tx, account_id, conversation_id, None)?;
    let mut entry = move_messages(tx, account_id, &all, &origin, (folder.id, &dest), format!("Moved to {name}"))?;
    if entry.before.is_empty() {
        return Ok((name, None));
    }
    entry.followup = settle(tx, account_id, conversation_id, false)?;
    Ok((name, Some(entry)))
}

/// Snoozes several conversations in one transaction. Returns an entry for each one that changed.
pub fn snooze_many(conn: &mut Connection, targets: &[(i64, String)], until: chrono::DateTime<chrono::Utc>, view: Option<i64>) -> Result<Vec<UndoEntry>> {
    let tx = conn.transaction()?;
    let mut out = Vec::new();
    for (account_id, conversation_id) in targets {
        let entry = snooze_in(&tx, *account_id, conversation_id, until, view)?;
        if !entry.is_empty() {
            out.push(entry);
        }
    }
    note_after(&tx, &mut out)?;
    tx.commit()?;
    Ok(out)
}

/// Snoozes conversations picked in the Snoozed view. One that's there because it waits for a
/// reply keeps doing that until the new time; its mail stays where it is.
pub fn snooze_again(conn: &mut Connection, targets: &[(i64, String)], until: chrono::DateTime<chrono::Utc>) -> Result<Vec<UndoEntry>> {
    let tx = conn.transaction()?;
    let mut out = Vec::new();
    for (account_id, conversation_id) in targets {
        let entry = match followups::get(&tx, *account_id, conversation_id)? {
            Some(f) if !is_snoozed(&tx, *account_id, conversation_id)? => {
                let followup = Some(followups::put_off(&tx, *account_id, conversation_id, f, until)?);
                UndoEntry { label: "Snoozed".into(), account_id: *account_id, before: vec![], ops: vec![], snooze: None, followup, ..UndoEntry::default() }
            }
            _ if is_snoozed(&tx, *account_id, conversation_id)? => snooze_in(&tx, *account_id, conversation_id, until, None)?,
            // Not there any more: an answer came while the time was being picked.
            _ => continue,
        };
        if !entry.is_empty() {
            out.push(entry);
        }
    }
    note_after(&tx, &mut out)?;
    tx.commit()?;
    Ok(out)
}

fn is_snoozed(conn: &Connection, account_id: i64, conversation_id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM snoozes WHERE account_id = ?1 AND conversation_id = ?2)",
        params![account_id, conversation_id],
        |r| r.get(0),
    )?)
}

/// `snooze` inside the caller's transaction.
pub fn snooze_in(tx: &Connection, account_id: i64, conversation_id: &str, until: chrono::DateTime<chrono::Utc>, view: Option<i64>) -> Result<UndoEntry> {
    let mut origin = origins(tx, account_id, &["inbox"])?;
    origin.extend(viewed_folder(tx, account_id, view)?);
    let snoozed = db::ensure_local_folder(tx, account_id, SNOOZED_ROLE, "Snoozed")?.id;
    let all = db::conversation_states(tx, account_id, conversation_id, None)?;
    let targets: Vec<MessageState> = all.iter().filter(|m| origin.contains_key(&m.folder_id)).cloned().collect();
    let previous = snoozed_until(tx, account_id, conversation_id)?;
    if targets.is_empty() && previous.is_none() {
        // Here because nobody replied: the reminder is all there is to put off.
        if let Some(f) = followups::get(tx, account_id, conversation_id)? {
            let followup = Some(followups::put_off(tx, account_id, conversation_id, f, until)?);
            return Ok(UndoEntry { label: "Snoozed".into(), account_id, before: vec![], ops: vec![], snooze: None, followup, ..UndoEntry::default() });
        }
        return Ok(UndoEntry { label: "Snoozed".into(), account_id, before: vec![], ops: vec![], snooze: None, followup: None, ..UndoEntry::default() });
    }
    let mut ops = Vec::with_capacity(targets.len());
    for m in &targets {
        db::set_folder(tx, m.id, snoozed)?;
        let id = outbox::enqueue(tx, account_id, Some(&m.remote_id), &Op::move_to(SNOOZE_DEST), GRACE)?;
        ops.push((id, m.remote_id.clone(), Op::move_to(&origin[&m.folder_id])));
    }
    tx.execute(
        "INSERT INTO snoozes (account_id, conversation_id, until) VALUES (?1, ?2, ?3)
         ON CONFLICT (account_id, conversation_id) DO UPDATE SET until = excluded.until",
        params![account_id, conversation_id, until.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()],
    )?;
    // The snooze brings it back anyway.
    let followup = settle(tx, account_id, conversation_id, false)?;
    // `before` holds the moved messages; a re-time with nothing moved still needs an entry
    // so undo can restore the old time, so count it as one change.
    Ok(UndoEntry { label: "Snoozed".into(), account_id, before: targets, ops, snooze: Some((conversation_id.into(), previous)), followup, ..UndoEntry::default() })
}

/// Brings snoozed conversations back to the inbox: those due (`only` None) or one now.
/// Returns the (account, conversation) pairs that came back.
pub fn wake(conn: &mut Connection, only: Option<(i64, &str)>) -> Result<Vec<(i64, String)>> {
    let now = now_iso();
    let tx = conn.transaction()?;
    let due: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT account_id, conversation_id FROM snoozes
             WHERE (?1 IS NULL AND until <= ?3) OR (account_id = ?1 AND conversation_id = ?2)",
        )?;
        let rows = stmt.query_map(params![only.map(|o| o.0), only.map(|o| o.1), now], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut accounts = Vec::new();
    for (account_id, conversation_id) in due {
        tx.execute("DELETE FROM snoozes WHERE account_id = ?1 AND conversation_id = ?2", params![account_id, conversation_id])?;
        let (Some(inbox), Some(snoozed)) = (db::folder_by_role(&tx, account_id, "inbox")?, db::folder_by_role(&tx, account_id, SNOOZED_ROLE)?) else {
            continue;
        };
        // Only what's still in Snoozed: anything moved or deleted meanwhile stays put.
        let msgs = db::conversation_states(&tx, account_id, &conversation_id, Some(snoozed.id))?;
        for m in &msgs {
            db::set_folder(&tx, m.id, inbox.id)?;
            outbox::enqueue(&tx, account_id, Some(&m.remote_id), &Op::move_to("inbox"), std::time::Duration::ZERO)?;
        }
        if let Some(newest) = msgs.last() {
            db::surface(&tx, newest.id, &now)?;
            if newest.is_read {
                db::set_read(&tx, newest.id, false)?;
                outbox::enqueue(&tx, account_id, Some(&newest.remote_id), &Op::SetRead { value: false }, std::time::Duration::ZERO)?;
            }
            accounts.push((account_id, conversation_id.clone()));
        }
    }
    tx.commit()?;
    Ok(accounts)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnoozedThread {
    #[serde(flatten)]
    pub thread: db::ThreadRow,
    /// When it comes back (UTC).
    pub until: String,
    /// Only if nobody has replied by then (followups.rs); it isn't hidden meanwhile.
    pub if_no_reply: bool,
}

/// Snoozed conversations and the ones waiting for a reply, soonest back first.
pub fn list_snoozed(conn: &Connection) -> Result<Vec<SnoozedThread>> {
    let mut out = Vec::new();
    let snoozes: Vec<(i64, String, String)> = {
        let mut stmt = conn.prepare("SELECT account_id, conversation_id, until FROM snoozes ORDER BY until")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut threads: std::collections::HashMap<(i64, String), db::ThreadRow> = Default::default();
    let mut accounts: Vec<i64> = snoozes.iter().map(|s| s.0).collect();
    accounts.dedup();
    for a in accounts {
        if let Some(f) = db::folder_by_role(conn, a, SNOOZED_ROLE)? {
            for t in db::list_threads(conn, db::Scope::Folder(f.id), &crate::query::compile(""), None, 10_000)? {
                threads.insert((t.account_id, t.conversation_id.clone()), t);
            }
        }
    }
    for (a, conv, until) in snoozes {
        if let Some(thread) = threads.remove(&(a, conv)) {
            out.push(SnoozedThread { thread, until, if_no_reply: false });
        }
    }
    for (a, conv, until) in followups::list_waiting(conn)? {
        if let Some(mut thread) = db::conversation_row(conn, a, &conv)? {
            thread.sent_to = followups::waiting_on(conn, a, &conv)?;
            out.push(SnoozedThread { thread, until, if_no_reply: true });
        }
    }
    out.sort_by(|a, b| a.until.cmp(&b.until));
    Ok(out)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionOutcome {
    /// Toast text, e.g. "Archived". `None` when nothing needed changing.
    pub label: Option<String>,
    pub changed: usize,
}

/// `apply_from` from anywhere but a custom folder.
#[cfg(test)]
pub fn apply(conn: &mut Connection, account_id: i64, conversation_id: &str, action: Action) -> Result<UndoEntry> {
    apply_from(conn, account_id, conversation_id, action, None)
}

/// Applies `action` to a conversation inside one transaction. `view`: the custom folder whose
/// list it was taken in, if any. Returns the undo entry (`is_empty` means there was
/// nothing to do).
pub fn apply_from(conn: &mut Connection, account_id: i64, conversation_id: &str, action: Action, view: Option<i64>) -> Result<UndoEntry> {
    let tx = conn.transaction()?;
    let mut entry = apply_in(&tx, account_id, conversation_id, action, view)?;
    note_after(&tx, std::slice::from_mut(&mut entry))?;
    tx.commit()?;
    Ok(entry)
}

/// Applies `action` to several conversations in one transaction. Returns an entry for
/// each one that changed.
pub fn apply_many(conn: &mut Connection, targets: &[(i64, String)], action: Action, view: Option<i64>) -> Result<Vec<UndoEntry>> {
    let tx = conn.transaction()?;
    let mut out = Vec::new();
    for (account_id, conversation_id) in targets {
        let entry = apply_in(&tx, *account_id, conversation_id, action, view)?;
        if !entry.is_empty() {
            out.push(entry);
        }
    }
    note_after(&tx, &mut out)?;
    tx.commit()?;
    Ok(out)
}

/// Marks these unread messages as read, in one transaction. Each conversation's are together;
/// returns an entry for each conversation.
pub fn mark_read(conn: &mut Connection, unread: Vec<(i64, String, MessageState)>) -> Result<Vec<UndoEntry>> {
    let tx = conn.transaction()?;
    let mut out: Vec<UndoEntry> = Vec::new();
    let mut last: Option<(i64, String)> = None;
    for (account_id, conversation_id, m) in unread {
        db::set_read(&tx, m.id, true)?;
        let id = outbox::enqueue(&tx, account_id, Some(&m.remote_id), &Op::SetRead { value: true }, GRACE)?;
        let of = Some((account_id, conversation_id));
        if of != last {
            out.push(UndoEntry { label: Action::MarkRead.label().into(), account_id, before: vec![], ops: vec![], snooze: None, followup: None, ..UndoEntry::default() });
            last = of;
        }
        if let Some(entry) = out.last_mut() {
            entry.ops.push((id, m.remote_id.clone(), Op::SetRead { value: false }));
            entry.before.push(m);
        }
    }
    note_after(&tx, &mut out)?;
    tx.commit()?;
    Ok(out)
}

/// Takes a conversation's "no reply" reminder off if it has come up, or in any case (`all`),
/// and gives what undoes it.
fn settle(tx: &Connection, account_id: i64, conversation_id: &str, all: bool) -> Result<Option<followups::Change>> {
    let Some(f) = followups::get(tx, account_id, conversation_id)?.filter(|f| all || f.fired_at.is_some()) else { return Ok(None) };
    followups::replace(tx, account_id, conversation_id, None)?;
    Ok(Some(followups::Change { conversation_id: conversation_id.into(), before: Some(f), after: None }))
}

/// Moves what `from` (an address, lowercase) sent in a conversation to Junk.
pub fn junk_from(tx: &Connection, account_id: i64, conversation_id: &str, from: &str) -> Result<UndoEntry> {
    let theirs: std::collections::HashSet<i64> = {
        let mut stmt = tx.prepare("SELECT id FROM messages WHERE account_id = ?1 AND conversation_id = ?2 AND lower(from_address) = ?3")?;
        let ids = stmt.query_map(params![account_id, conversation_id, from], |r| r.get(0))?;
        ids.collect::<rusqlite::Result<_>>()?
    };
    let mut all = db::conversation_states(tx, account_id, conversation_id, None)?;
    all.retain(|m| theirs.contains(&m.id));
    let target = db::ensure_local_folder(tx, account_id, JUNK_ROLE, "Junk Email")?.id;
    let mut origin = origins(tx, account_id, &["inbox", SNOOZED_ROLE, "archive"])?;
    origin.extend(db::custom_folders(tx, account_id)?.into_iter().map(|f| (f.id, f.remote_id)));
    move_messages(tx, account_id, &all, &origin, (target, JUNK_ROLE), "Blocked".into())
}

/// `apply` inside the caller's transaction.
pub fn apply_in(tx: &Connection, account_id: i64, conversation_id: &str, action: Action, view: Option<i64>) -> Result<UndoEntry> {
    let all = db::conversation_states(tx, account_id, conversation_id, None)?;
    apply_to(tx, account_id, conversation_id, all, action, view)
}

/// `apply_in` for no more than these messages of the conversation, oldest first.
pub fn apply_to(tx: &Connection, account_id: i64, conversation_id: &str, all: Vec<MessageState>, action: Action, view: Option<i64>) -> Result<UndoEntry> {
    // In the Snoozed view only because it waits for a reply: that's all there is to end. Its
    // mail isn't what's listed there, and may well still be in the inbox.
    if action == Action::ArchiveSnoozed && !is_snoozed(tx, account_id, conversation_id)? {
        // Without one either, an answer has just taken it out of there: that isn't what you archived.
        let followup = settle(tx, account_id, conversation_id, true)?;
        return Ok(UndoEntry { label: followups::REMOVED.into(), account_id, before: vec![], ops: vec![], snooze: None, followup, ..UndoEntry::default() });
    }

    // Moves: which folders the messages come from and go to. Each move's undo sends a message
    // back to the folder it came from (deleting from Done puts it back in Done).
    let moves: Option<(&[&str], (&str, &str))> = match action {
        // Snoozed mail too, so e and # work in the Snoozed view. Its snooze stays: undo puts
        // it back in Snoozed, and waking only moves what's still there.
        Action::Archive | Action::ArchiveSnoozed => Some((&["inbox", SNOOZED_ROLE], ("archive", "Archive"))),
        Action::Trash => Some((&["inbox", SNOOZED_ROLE, "archive", JUNK_ROLE], ("deleteditems", "Deleted Items"))),
        Action::MoveToInbox => Some((&["archive", "deleteditems"], ("inbox", "Inbox"))),
        Action::Spam => Some((&["inbox", SNOOZED_ROLE, "archive", "deleteditems"], (JUNK_ROLE, "Junk Email"))),
        Action::NotSpam => Some((&[JUNK_ROLE], ("inbox", "Inbox"))),
        _ => None,
    };
    if let Some((from, (to, name))) = moves {
        let target = db::ensure_local_folder(tx, account_id, to, name)?.id;
        let mut origin = origins(tx, account_id, from)?;
        match action {
            // The whole conversation goes, filed messages too.
            Action::Trash | Action::Spam => origin.extend(db::custom_folders(tx, account_id)?.into_iter().map(|f| (f.id, f.remote_id))),
            // Filed mail stays filed, unless this is done in its folder.
            Action::Archive | Action::ArchiveSnoozed => origin.extend(viewed_folder(tx, account_id, view)?),
            _ => {}
        }
        let mut entry = move_messages(tx, account_id, &all, &origin, (target, to), action.label().into())?;
        // Archiving leaves a reminder that's still waiting: sent, set and out of the way.
        entry.followup = match action {
            Action::Archive => settle(tx, account_id, conversation_id, false)?,
            Action::ArchiveSnoozed | Action::Trash | Action::Spam => settle(tx, account_id, conversation_id, true)?,
            _ => None,
        };
        if entry.before.is_empty() && entry.followup.is_some() {
            entry.label = followups::REMOVED.into();
        }
        return Ok(entry);
    }

    // Which messages the action touches, and what it does to each.
    let (targets, local, remote, inverse): (Vec<MessageState>, LocalChange, Op, Op) =
        match action {
            Action::Archive | Action::ArchiveSnoozed | Action::Trash | Action::MoveToInbox | Action::Spam | Action::NotSpam => unreachable!("moves are handled above"),
            Action::MarkRead => (
                all.iter().filter(|m| !m.is_read).cloned().collect(),
                Box::new(|c, m| db::set_read(c, m.id, true)),
                Op::SetRead { value: true },
                Op::SetRead { value: false },
            ),
            // Like Superhuman: only the newest message goes back to unread.
            Action::MarkUnread => (
                all.iter().rev().find(|m| m.is_read).cloned().into_iter().collect(),
                Box::new(|c, m| db::set_read(c, m.id, false)),
                Op::SetRead { value: false },
                Op::SetRead { value: true },
            ),
            Action::Flag => (
                all.last().filter(|m| !m.is_flagged).cloned().into_iter().collect(),
                Box::new(|c, m| db::set_flagged(c, m.id, true)),
                Op::SetFlag { value: true },
                Op::SetFlag { value: false },
            ),
            Action::Unflag => (
                all.iter().filter(|m| m.is_flagged).cloned().collect(),
                Box::new(|c, m| db::set_flagged(c, m.id, false)),
                Op::SetFlag { value: false },
                Op::SetFlag { value: true },
            ),
        };

    let mut ops = Vec::with_capacity(targets.len());
    for m in &targets {
        local(tx, m)?;
        let id = outbox::enqueue(tx, account_id, Some(&m.remote_id), &remote, GRACE)?;
        ops.push((id, m.remote_id.clone(), inverse.clone()));
    }
    drop(local);
    Ok(UndoEntry { label: action.label().into(), account_id, before: targets, ops, snooze: None, followup: None, ..UndoEntry::default() })
}

/// Reverses an action: cancels ops still waiting in the queue and queues inverse ops
/// for any that already reached the server. (The app undoes whole steps, `undo_group`.)
#[cfg(test)]
pub fn undo(conn: &mut Connection, entry: &UndoEntry) -> Result<()> {
    let tx = conn.transaction()?;
    undo_in(&tx, entry)?;
    tx.commit()?;
    Ok(())
}

/// Reverses a whole undo step, newest change first, in one transaction.
pub fn undo_group(conn: &mut Connection, group: &UndoGroup) -> Result<()> {
    let tx = conn.transaction()?;
    for entry in group.entries.iter().rev() {
        undo_in(&tx, entry)?;
    }
    for change in &group.rules {
        screen::undo(&tx, change)?;
    }
    tx.commit()?;
    Ok(())
}

/// `undo_group`, but for what has been changed since by somebody else: an agent and you can both
/// have been at it. Returns how many conversations were left alone for that.
pub fn undo_group_unless_changed(conn: &mut Connection, group: &UndoGroup) -> Result<usize> {
    let tx = conn.transaction()?;
    // A label and the move that came with it are two entries, and one conversation.
    let of = |entry: &UndoEntry| (entry.account_id, entry.conversation.clone());
    let mut changed = HashSet::new();
    for entry in &group.entries {
        if as_left(&tx, entry)?.is_none() {
            changed.insert(of(entry));
        }
    }
    for entry in group.entries.iter().rev() {
        // All of a conversation goes back, or nothing of it.
        if !changed.contains(&of(entry)) && !undo_unless_changed(&tx, entry)? {
            changed.insert(of(entry));
        }
    }
    for change in &group.rules {
        screen::undo(&tx, change)?;
    }
    tx.commit()?;
    Ok(changed.len())
}

/// Reverses an action if everything it changed is still as it left it. Anything else about the
/// messages stays as it is now: a flag put on since, say. False: it was left alone.
pub fn undo_unless_changed(tx: &Connection, entry: &UndoEntry) -> Result<bool> {
    let Some(back) = as_left(tx, entry)? else { return Ok(false) };
    // Another of theirs came back to the inbox after this, which is what the rule says now. That
    // has to be undone first, or the rule would end up as neither found it. (Not in `as_left`: one
    // step can have both, and undoes the later one first.)
    for change in &entry.rules {
        if !screen::is_as_left(tx, change)? {
            return Ok(false);
        }
    }
    undo_in(tx, &back)?;
    Ok(true)
}

/// What takes back an action and nothing else, if everything it changed is still as it left it.
pub fn as_left(tx: &Connection, entry: &UndoEntry) -> Result<Option<UndoEntry>> {
    let mut back = entry.clone();
    let Some(after) = &entry.after else { return Ok(Some(back)) };
    for (before, after) in back.before.iter_mut().zip(&after.messages) {
        // Gone from here: somebody deleted it or put it where PeetMail doesn't look.
        let Some(now) = db::message_state(tx, entry.account_id, &before.remote_id)? else { return Ok(None) };
        if (before.folder_id != after.folder_id && now.folder_id != after.folder_id)
            || (before.is_read != after.is_read && now.is_read != after.is_read)
            || (before.is_flagged != after.is_flagged && now.is_flagged != after.is_flagged)
        {
            return Ok(None);
        }
        if before.folder_id == after.folder_id {
            before.folder_id = now.folder_id;
        }
        if before.is_read == after.is_read {
            before.is_read = now.is_read;
        }
        if before.is_flagged == after.is_flagged {
            before.is_flagged = now.is_flagged;
        }
    }
    for (_, remote_id, inverse) in &entry.ops {
        if db::message_state(tx, entry.account_id, remote_id)?.is_none() || !crate::labels::is_as_left(tx, entry.account_id, remote_id, inverse)? {
            return Ok(None);
        }
    }
    if let Some((conversation_id, _)) = &entry.snooze
        && snoozed_until(tx, entry.account_id, conversation_id)? != after.snoozed_until
    {
        return Ok(None);
    }
    if let Some(change) = &entry.followup
        && !followups::is_as_left(tx, entry.account_id, change)?
    {
        return Ok(None);
    }
    Ok(Some(back))
}

fn undo_in(tx: &Connection, entry: &UndoEntry) -> Result<()> {
    // Leaving Snoozed: if it can't go back where it was (that folder's gone too), it's due.
    let snoozed = db::folder_by_role(tx, entry.account_id, SNOOZED_ROLE)?.map(|f| f.id);
    let leaving = |remote_id: &str| -> Result<bool> {
        Ok(tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM messages WHERE account_id = ?1 AND remote_id = ?2 AND folder_id = ?3)",
            params![entry.account_id, remote_id, snoozed],
            |r| r.get(0),
        )?)
    };
    let mut ops = Vec::with_capacity(entry.ops.len());
    for (outbox_id, remote_id, inverse) in &entry.ops {
        // A label the server turned down was taken back then (labels::take_back).
        if matches!(inverse, Op::Label { .. }) && outbox::was_refused(tx, *outbox_id)? {
            continue;
        }
        let mut inverse = inverse.clone();
        if let Op::Move { destination, snoozed_until, .. } = &mut inverse
            && destination != SNOOZE_DEST
            && leaving(remote_id)?
        {
            *snoozed_until = Some(now_iso());
        }
        ops.push((outbox_id, remote_id, inverse));
    }
    for m in &entry.before {
        db::restore_state(tx, entry.account_id, m)?;
    }
    for (_, remote_id, inverse) in &ops {
        crate::labels::apply(tx, entry.account_id, remote_id, inverse)?;
    }
    if let Some((conversation_id, previous)) = &entry.snooze {
        match previous {
            Some(until) => tx.execute(
                "UPDATE snoozes SET until = ?3 WHERE account_id = ?1 AND conversation_id = ?2",
                params![entry.account_id, conversation_id, until],
            )?,
            None => tx.execute("DELETE FROM snoozes WHERE account_id = ?1 AND conversation_id = ?2", params![entry.account_id, conversation_id])?,
        };
    }
    if let Some(change) = &entry.followup {
        followups::undo(tx, entry.account_id, change)?;
    }
    for change in entry.rules.iter().rev() {
        screen::undo(tx, change)?;
    }
    // Back in Snoozed after its snooze ran out (which left it where it had been moved to): it's
    // due, so the next `wake` brings it to the inbox.
    for m in &entry.before {
        tx.execute(
            "INSERT OR IGNORE INTO snoozes (account_id, conversation_id, until)
             SELECT m.account_id, m.conversation_id, ?3 FROM messages m JOIN folders f ON f.id = m.folder_id
             WHERE m.account_id = ?1 AND m.remote_id = ?2 AND f.role = 'snoozed'",
            params![entry.account_id, m.remote_id, now_iso()],
        )?;
    }
    for (outbox_id, remote_id, inverse) in ops {
        if !outbox::cancel(tx, *outbox_id)? {
            outbox::enqueue(tx, entry.account_id, Some(remote_id), &inverse, std::time::Duration::ZERO)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Db, MessageUpsert};

    fn seed() -> (Db, i64, i64) {
        let db = Db::open_in_memory().unwrap();
        let ids = db
            .with(|c| {
                let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?;
                let inbox = db::insert_folder(c, a.id, "INBOX", "inbox", "Inbox")?;
                for (i, read) in [(1, true), (2, false), (3, false)] {
                    db::upsert_message(c, a.id, inbox.id, &MessageUpsert {
                        remote_id: format!("m{i}"),
                        conversation_id: Some("c1".into()),
                        received_at: Some(format!("2026-10-0{i}T10:00:00Z")),
                        is_read: Some(read),
                        ..Default::default()
                    })?;
                }
                Ok((a.id, inbox.id))
            })
            .unwrap();
        (db, ids.0, ids.1)
    }

    #[test]
    fn marking_a_view_read_leaves_the_rest_of_the_conversation_and_one_undo_takes_it_back() {
        let (db, a, _) = seed();
        db.with(|c| {
            let junk = db::insert_folder(c, a, "JUNK", JUNK_ROLE, "Junk")?.id;
            db::upsert_message(c, a, junk, &MessageUpsert { remote_id: "j".into(), conversation_id: Some("c1".into()), received_at: Some("2026-10-04T10:00:00Z".into()), is_read: Some(false), ..Default::default() })?;
            let unread = |c: &Connection| -> Vec<String> {
                let mut stmt = c.prepare("SELECT remote_id FROM messages WHERE is_read = 0 ORDER BY remote_id").unwrap();
                stmt.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
            };
            let shown = db::unread_messages(c, db::Scope::Inbox, &crate::query::compile(""))?;
            let entries = mark_read(c, shown)?;
            assert_eq!((entries.len(), unread(c)), (1, vec!["j".to_string()]), "one conversation");
            undo_group(c, &UndoGroup { label: String::new(), entries, rules: vec![] })?;
            assert_eq!(unread(c), ["j", "m2", "m3"]);
            Ok(())
        })
        .unwrap();
    }

    fn queued(c: &Connection) -> Vec<(String, String)> {
        let mut s = c.prepare("SELECT remote_id, op FROM outbox ORDER BY id").unwrap();
        s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect()
    }

    /// "c1" snoozed until `until`, with the server up to date, and a custom folder "F".
    fn snoozed(c: &mut Connection, a: i64, until: &str) -> (i64, i64) {
        let listed = db::ListedFolder { remote_id: "F".into(), name: "Clients".into(), parent_path: String::new(), total: 1, unread: 0 };
        let folder = db::store_custom_folders(c, a, &[listed]).unwrap().due[0].0.id;
        snooze(c, a, "c1", until.parse().unwrap(), None).unwrap();
        c.execute("DELETE FROM outbox", []).unwrap();
        (folder, db::folder_by_role(c, a, SNOOZED_ROLE).unwrap().unwrap().id)
    }

    fn places(c: &Connection) -> Vec<i64> {
        let mut s = c.prepare("SELECT DISTINCT folder_id FROM messages").unwrap();
        s.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
    }

    #[test]
    fn undoing_a_move_out_of_snoozed_once_the_snooze_ran_out_brings_it_to_the_inbox() {
        let (db, a, inbox) = seed();
        db.with(|c| {
            let (folder, snoozed) = snoozed(c, a, "2026-01-01T00:00:00Z");
            let (_, entries) = move_many(c, &[(a, "c1".into())], folder, None)?;
            c.execute("DELETE FROM outbox", [])?; // it went out
            assert!(wake(c, None)?.is_empty(), "nothing's in Snoozed");
            undo(c, &entries[0])?;
            assert_eq!(places(c), [snoozed]);
            assert_eq!(wake(c, None)?, [(a, "c1".to_string())]);
            assert_eq!(places(c), [inbox]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn undoing_a_move_out_of_snoozed_keeps_the_time_it_was_due() {
        let (db, a, _) = seed();
        db.with(|c| {
            let (folder, snoozed) = snoozed(c, a, "2099-01-01T00:00:00Z");
            let (_, entries) = move_many(c, &[(a, "c1".into())], folder, None)?;
            undo(c, &entries[0])?;
            assert_eq!(places(c), [snoozed]);
            assert!(wake(c, None)?.is_empty());
            assert!(list_snoozed(c)?[0].until.starts_with("2099"));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_move_out_of_snoozed_that_fails_puts_it_back_with_its_time() {
        let (db, a, inbox) = seed();
        db.with(|c| {
            let (folder, snoozed) = snoozed(c, a, "2026-01-01T00:00:00Z");
            move_many(c, &[(a, "c1".into())], folder, None)?;
            wake(c, None)?; // its time comes while the move waits
            let ops: Vec<(String, Op)> = queued(c).into_iter().map(|(id, op)| (id, serde_json::from_str(&op).unwrap())).collect();
            for (id, op) in &ops {
                let Op::Move { destination, snoozed_until: Some(until), .. } = op else { panic!("{op:?}") };
                db::return_to_snoozed(c, a, id, destination, until)?;
            }
            assert_eq!(places(c), [snoozed]);
            assert_eq!(wake(c, None)?.len(), 1);
            assert_eq!(places(c), [inbox]);
            // Moved on since: it stays where it is.
            db::return_to_snoozed(c, a, "m1", "F", "2026-01-01T00:00:00Z")?;
            assert_eq!(places(c), [inbox]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn undoing_a_snooze_whose_folder_has_gone_brings_the_mail_to_the_inbox() {
        for folder_known in [true, false] {
            let (db, a, inbox) = seed();
            db.with(|c| {
                let (folder, _) = snoozed(c, a, "2099-01-01T00:00:00Z");
                c.execute("UPDATE messages SET folder_id = ?1", [folder])?;
                c.execute("DELETE FROM snoozes", [])?;
                let entry = snooze(c, a, "c1", "2099-01-01T00:00:00Z".parse().unwrap(), Some(folder))?;
                c.execute("DELETE FROM outbox", [])?; // it went out
                if !folder_known {
                    c.execute("DELETE FROM folders WHERE id = ?1", [folder])?;
                }
                undo(c, &entry)?;
                // The server doesn't have the folder: each move back fails.
                for (id, op) in queued(c) {
                    let Op::Move { destination, snoozed_until: Some(until), .. } = serde_json::from_str(&op)? else { panic!("{op}") };
                    db::return_to_snoozed(c, a, &id, &destination, &until)?;
                }
                assert_eq!(wake(c, None)?.len(), 1);
                assert_eq!(places(c), [inbox]);
                Ok(())
            })
            .unwrap();
        }
    }

    #[test]
    fn undo_never_puts_mail_in_another_accounts_folder() {
        let (db, a, inbox) = seed();
        db.with(|c| {
            let b = db::upsert_account(c, "microsoft", "c@y.com", None, b"t")?.id;
            let theirs = db::insert_folder(c, b, "INBOX", "inbox", "Inbox")?.id;
            let before = db::conversation_states(c, a, "c1", None)?.into_iter().map(|m| MessageState { folder_id: theirs, ..m }).collect();
            undo(c, &UndoEntry { label: String::new(), account_id: a, before, ops: vec![], snooze: None, followup: None, ..UndoEntry::default() })?;
            assert_eq!(places(c), [inbox]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn archive_moves_locally_queues_moves_and_undo_cancels_them() {
        let (db, a, inbox) = seed();
        db.with(|c| {
            let entry = apply(c, a, "c1", Action::Archive)?;
            assert_eq!(entry.before.len(), 3);
            assert!(db::list_threads(c, db::Scope::Folder(inbox), &crate::query::compile(""), None, 10)?.is_empty());
            assert_eq!(queued(c).len(), 3);
            assert!(queued(c)[0].1.contains("archive"));

            undo(c, &entry)?;
            assert_eq!(db::list_threads(c, db::Scope::Folder(inbox), &crate::query::compile(""), None, 10)?.len(), 1);
            assert!(queued(c).is_empty(), "pending moves are cancelled, nothing sent");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn deleting_from_done_then_restoring_puts_mail_back_where_it_was() {
        let (db, a, inbox) = seed();
        let mailbox = |c: &Connection, m: db::Mailbox| db::list_threads(c, m.scope(), &crate::query::compile(""), None, 10).unwrap().len();
        let undo_ops = |e: &UndoEntry| e.ops.iter().map(|(_, _, op)| serde_json::to_string(op).unwrap()).collect::<Vec<_>>();
        db.with(|c| {
            apply(c, a, "c1", Action::Archive)?;
            c.execute("DELETE FROM outbox", [])?; // reached the server
            assert_eq!((mailbox(c, db::Mailbox::Inbox), mailbox(c, db::Mailbox::Done)), (0, 1));

            // # in Done deletes the archived mail; its undo sends it back to Archive, not the inbox.
            let del = apply(c, a, "c1", Action::Trash)?;
            assert_eq!(del.before.len(), 3);
            assert_eq!((mailbox(c, db::Mailbox::Done), mailbox(c, db::Mailbox::Trash)), (0, 1));
            assert!(undo_ops(&del).iter().all(|op| op.contains("\"archive\"")));
            c.execute("DELETE FROM outbox", [])?;
            undo(c, &del)?;
            assert_eq!((mailbox(c, db::Mailbox::Done), mailbox(c, db::Mailbox::Trash)), (1, 0));
            assert!(queued(c).iter().all(|(_, op)| op.contains("\"archive\"")), "inverse moves queued");
            c.execute("DELETE FROM outbox", [])?;

            // e in Done: back to the inbox, as the conversation it was.
            let back = apply(c, a, "c1", Action::MoveToInbox)?;
            assert_eq!(back.label, "Moved to Inbox");
            assert_eq!((mailbox(c, db::Mailbox::Inbox), mailbox(c, db::Mailbox::Done)), (1, 0));
            assert_eq!(db::list_threads(c, db::Scope::Folder(inbox), &crate::query::compile(""), None, 10)?[0].message_count, 3);
            assert!(queued(c).iter().all(|(_, op)| op.contains("\"inbox\"")));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn archiving_snoozed_mail_and_undoing_puts_it_back_in_snoozed() {
        let (db, a, _) = seed();
        let mailbox = |c: &Connection, m: db::Mailbox| db::list_threads(c, m.scope(), &crate::query::compile(""), None, 10).unwrap().len();
        db.with(|c| {
            snooze(c, a, "c1", chrono::Utc::now() + chrono::Duration::hours(3), None)?;
            c.execute("DELETE FROM outbox", [])?;
            let done = apply(c, a, "c1", Action::Archive)?;
            assert_eq!(done.before.len(), 3);
            assert_eq!((mailbox(c, db::Mailbox::Snoozed), mailbox(c, db::Mailbox::Done)), (0, 1));
            assert!(done.ops.iter().all(|(_, _, op)| serde_json::to_string(op).unwrap().contains(SNOOZE_DEST)));
            undo(c, &done)?;
            assert_eq!((mailbox(c, db::Mailbox::Snoozed), mailbox(c, db::Mailbox::Done)), (1, 0));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn spam_goes_to_junk_and_not_spam_brings_it_back() {
        let (db, a, _) = seed();
        let mailbox = |c: &Connection, m: db::Mailbox| db::list_threads(c, m.scope(), &crate::query::compile(""), None, 10).unwrap().len();
        let undo_ops = |e: &UndoEntry| e.ops.iter().map(|(_, _, op)| serde_json::to_string(op).unwrap()).collect::<Vec<_>>();
        db.with(|c| {
            let spam = apply(c, a, "c1", Action::Spam)?;
            assert_eq!((spam.before.len(), spam.label.as_str()), (3, "Marked as spam"));
            assert_eq!((mailbox(c, db::Mailbox::Inbox), mailbox(c, db::Mailbox::Junk), mailbox(c, db::Mailbox::All)), (0, 1, 0));
            assert!(queued(c).iter().all(|(_, op)| op.contains(r#""destination":"junkemail""#)));
            // Undo while the moves wait: cancelled, back in the inbox.
            undo(c, &spam)?;
            assert_eq!((mailbox(c, db::Mailbox::Inbox), mailbox(c, db::Mailbox::Junk)), (1, 0));
            assert!(queued(c).is_empty());

            apply(c, a, "c1", Action::Spam)?;
            c.execute("DELETE FROM outbox", [])?;
            // Spam has nothing left to move; not spam is the way back.
            assert!(apply(c, a, "c1", Action::Spam)?.before.is_empty());
            let back = apply(c, a, "c1", Action::NotSpam)?;
            assert_eq!(back.before.len(), 3);
            assert_eq!((mailbox(c, db::Mailbox::Inbox), mailbox(c, db::Mailbox::Junk)), (1, 0));
            assert!(undo_ops(&back).iter().all(|op| op.contains("\"junkemail\"")), "undoing not spam returns it to Junk");
            c.execute("DELETE FROM outbox", [])?;

            // Deleting from Junk: to Trash, and its undo goes back to Junk.
            apply(c, a, "c1", Action::Spam)?;
            c.execute("DELETE FROM outbox", [])?;
            let del = apply(c, a, "c1", Action::Trash)?;
            assert_eq!((mailbox(c, db::Mailbox::Junk), mailbox(c, db::Mailbox::Trash)), (0, 1));
            assert!(undo_ops(&del).iter().all(|op| op.contains("\"junkemail\"")));
            c.execute("DELETE FROM outbox", [])?;

            // ! in Trash: to Junk, and its undo goes back to Trash.
            let from_trash = apply(c, a, "c1", Action::Spam)?;
            assert_eq!(from_trash.before.len(), 3);
            assert_eq!((mailbox(c, db::Mailbox::Trash), mailbox(c, db::Mailbox::Junk)), (0, 1));
            assert!(undo_ops(&from_trash).iter().all(|op| op.contains("\"deleteditems\"")));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn restoring_from_trash_moves_to_the_inbox_and_nothing_else() {
        let (db, a, _) = seed();
        db.with(|c| {
            apply(c, a, "c1", Action::Trash)?;
            c.execute("DELETE FROM outbox", [])?;
            let back = apply(c, a, "c1", Action::MoveToInbox)?;
            assert_eq!(back.before.len(), 3);
            assert_eq!(db::list_threads(c, db::Mailbox::Inbox.scope(), &crate::query::compile(""), None, 10)?.len(), 1);
            // Inbox mail has nowhere to go "back to the inbox" from.
            assert!(apply(c, a, "c1", Action::MoveToInbox)?.before.is_empty());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn undoing_into_a_folder_that_has_gone_asks_the_server_where_the_mail_is() {
        let (db, a, inbox) = seed();
        db.with(|c| {
            let listed = db::ListedFolder { remote_id: "clients".into(), name: "Clients".into(), parent_path: String::new(), total: 1, unread: 0 };
            let clients = db::store_custom_folders(c, a, &[listed])?.due[0].0.id;
            c.execute("UPDATE messages SET folder_id = ?1 WHERE remote_id = 'm1'", [clients])?;
            db::set_delta_link(c, inbox, Some("link"))?;
            let link = |c: &Connection| db::folder_by_role(c, a, "inbox").unwrap().unwrap().delta_link;

            let entry = move_many(c, &[(a, "c1".to_string())], inbox, None)?.1.remove(0);
            undo(c, &entry)?;
            assert_eq!(link(c).as_deref(), Some("link"), "the folder's still there: nothing to ask");

            let entry = move_many(c, &[(a, "c1".to_string())], inbox, None)?.1.remove(0);
            db::finish_removals(c, a, &[clients], &Default::default(), true)?;
            undo(c, &entry)?;
            assert!(queued(c).is_empty(), "the move never went out");
            assert_eq!(c.query_row("SELECT folder_id FROM messages WHERE remote_id = 'm1'", [], |r| r.get::<_, i64>(0))?, inbox);
            assert_eq!(link(c), None);
            Ok(())
        })
        .unwrap();
    }

    /// Snoozing is a move, so the inbox reports the mail removed. A sync that hears that can
    /// still be running when the snooze ends (or is undone).
    #[test]
    fn mail_that_wakes_while_a_sync_runs_keeps_its_rows() {
        let (db, a, inbox) = seed();
        let rows = |c: &Connection| -> Vec<i64> {
            let mut s = c.prepare("SELECT id FROM messages WHERE folder_id = ?1 ORDER BY id").unwrap();
            s.query_map([inbox], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
        };
        db.with(|c| {
            let before = rows(c);
            snooze(c, a, "c1", chrono::Utc::now() + chrono::Duration::hours(3), None)?;
            assert!(rows(c).len() < before.len());
            for id in ["m1", "m2", "m3"] {
                db::note_removed(c, inbox, id)?;
            }
            wake(c, Some((a, "c1")))?;
            db::finish_removals(c, a, &[], &Default::default(), true)?;
            assert_eq!(rows(c), before);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn snooze_moves_out_wakes_on_top_unread_and_undo_restores() {
        let (db, a, inbox) = seed();
        let list = |c: &Connection| db::list_threads(c, db::Scope::Folder(inbox), &crate::query::compile(""), None, 10).unwrap();
        db.with(|c| {
            // A newer conversation, so c1 isn't on top by date.
            db::upsert_message(c, a, inbox, &MessageUpsert {
                remote_id: "n1".into(), conversation_id: Some("c2".into()), received_at: Some("2026-10-20T10:00:00Z".into()), is_read: Some(true), ..Default::default()
            })?;
            apply(c, a, "c1", Action::MarkRead)?;
            c.execute("DELETE FROM outbox", [])?;

            let entry = snooze(c, a, "c1", chrono::Utc::now() + chrono::Duration::hours(3), None)?;
            assert_eq!(list(c).iter().map(|t| t.conversation_id.as_str()).collect::<Vec<_>>(), vec!["c2"]);
            assert_eq!(queued(c).len(), 3);
            assert!(queued(c)[0].1.contains(SNOOZE_DEST));
            assert_eq!(list_snoozed(c)?.len(), 1);
            assert!(wake(c, None)?.is_empty(), "not due yet");

            undo(c, &entry)?;
            assert_eq!(list(c).len(), 2);
            assert!(list_snoozed(c)?.is_empty());
            assert!(queued(c).is_empty());

            // Due: back in the inbox, on top despite its older date, newest message unread.
            snooze(c, a, "c1", chrono::Utc::now() + chrono::Duration::hours(3), None)?;
            c.execute("UPDATE snoozes SET until = '2000-01-01T00:00:00.000Z'", [])?;
            c.execute("DELETE FROM outbox", [])?;
            assert_eq!(wake(c, None)?, vec![(a, "c1".to_string())]);
            let threads = list(c);
            assert_eq!(threads[0].conversation_id, "c1");
            assert!(threads[0].reminder);
            assert_eq!(threads[0].unread_count, 1);
            assert!(!threads[1].reminder);
            let q = queued(c);
            assert_eq!(q.iter().filter(|(_, op)| op.contains(r#""destination":"inbox""#)).count(), 3);
            assert!(q.iter().any(|(rid, op)| rid == "m3" && op.contains(r#""value":false"#)));
            assert!(list_snoozed(c)?.is_empty());

            // A resync of the message keeps it on top.
            db::upsert_message(c, a, inbox, &MessageUpsert {
                remote_id: "m3".into(), conversation_id: Some("c1".into()), received_at: Some("2026-10-03T10:00:00Z".into()), ..Default::default()
            })?;
            assert_eq!(list(c)[0].conversation_id, "c1");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn undo_after_send_queues_the_inverse() {
        let (db, a, _) = seed();
        db.with(|c| {
            let entry = apply(c, a, "c1", Action::MarkRead)?;
            assert_eq!(entry.before.len(), 2, "only unread messages are touched");
            // Simulate the worker having already taken both ops.
            c.execute("UPDATE outbox SET status = 'inflight'", [])?;
            undo(c, &entry)?;
            let q = queued(c);
            assert_eq!(q.len(), 4);
            assert!(q[2].1.contains(r#""value":false"#));
            let unread: i64 = c.query_row("SELECT COUNT(*) FROM messages WHERE is_read = 0", [], |r| r.get(0))?;
            assert_eq!(unread, 2);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn mark_unread_touches_only_the_newest_read_message() {
        let (db, a, _) = seed();
        db.with(|c| {
            apply(c, a, "c1", Action::MarkRead)?;
            let entry = apply(c, a, "c1", Action::MarkUnread)?;
            assert_eq!(entry.before.iter().map(|m| m.remote_id.as_str()).collect::<Vec<_>>(), vec!["m3"]);
            Ok(())
        })
        .unwrap();
    }

    /// Seeds a second inbox conversation, c2, with one unread message.
    fn add_c2(c: &Connection, a: i64, inbox: i64) -> Result<()> {
        db::upsert_message(c, a, inbox, &MessageUpsert {
            remote_id: "n1".into(), conversation_id: Some("c2".into()), received_at: Some("2026-10-20T10:00:00Z".into()), is_read: Some(false), ..Default::default()
        })?;
        Ok(())
    }

    #[test]
    fn a_batch_acts_on_every_conversation_and_one_undo_reverses_all_of_it() {
        let (db, a, inbox) = seed();
        let inbox_count = |c: &Connection| db::list_threads(c, db::Scope::Folder(inbox), &crate::query::compile(""), None, 10).unwrap().len();
        db.with(|c| {
            add_c2(c, a, inbox)?;
            assert_eq!(inbox_count(c), 2);
            let targets = vec![(a, "c1".to_string()), (a, "c2".to_string()), (a, "missing".to_string())];
            let entries = apply_many(c, &targets, Action::Archive, None)?;
            assert_eq!(entries.len(), 2, "a conversation with nothing to change gets no entry");
            assert_eq!(inbox_count(c), 0);
            assert_eq!(queued(c).len(), 4);

            let group = UndoGroup { label: batch_label("Archived", entries.len()), entries, rules: vec![] };
            assert_eq!(group.label, "Archived 2 conversations");
            undo_group(c, &group)?;
            assert_eq!(inbox_count(c), 2);
            assert!(queued(c).is_empty(), "pending moves are cancelled, nothing sent");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_batch_snooze_moves_each_conversation_and_undo_clears_every_snooze() {
        let (db, a, inbox) = seed();
        db.with(|c| {
            add_c2(c, a, inbox)?;
            let targets = vec![(a, "c1".to_string()), (a, "c2".to_string())];
            let entries = snooze_many(c, &targets, chrono::Utc::now() + chrono::Duration::hours(3), None)?;
            assert_eq!(entries.len(), 2);
            assert_eq!(list_snoozed(c)?.len(), 2);
            undo_group(c, &UndoGroup { label: "Snoozed 2 conversations".into(), entries, rules: vec![] })?;
            assert!(list_snoozed(c)?.is_empty());
            assert_eq!(db::list_threads(c, db::Scope::Folder(inbox), &crate::query::compile(""), None, 10)?.len(), 2);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn batch_labels_name_the_count() {
        assert_eq!(batch_label("Deleted", 1), "Deleted");
        assert_eq!(batch_label("Marked as read", 5), "Marked as read 5 conversations");
    }

    #[test]
    fn undoing_after_the_ops_went_out_queues_every_inverse_and_cancels_nothing_else() {
        let (db, a, inbox) = seed();
        db.with(|c| {
            add_c2(c, a, inbox)?;
            let entries = apply_many(c, &[(a, "c1".to_string()), (a, "c2".to_string())], Action::Archive, None)?;
            // The worker sent every move, emptying the queue...
            c.execute("DELETE FROM outbox", [])?;
            // ...then something else was queued (opening a conversation marks it read).
            let other = outbox::enqueue(c, a, Some("elsewhere"), &Op::SetRead { value: true }, GRACE)?;

            undo_group(c, &UndoGroup { label: "Archived 2 conversations".into(), entries, rules: vec![] })?;
            let q = queued(c);
            assert!(q.iter().any(|(id, _)| id == "elsewhere"), "an unrelated op must survive the undo");
            let back: Vec<&str> = q.iter().filter(|(_, op)| op.contains("inbox")).map(|(id, _)| id.as_str()).collect();
            assert_eq!(back.len(), 4, "every archived message is moved back: {q:?}");
            assert!(other > 0);
            Ok(())
        })
        .unwrap();
    }

    /// Custom folders "clients" and "old", with a filed message of c1 (m9) in "clients".
    fn file_one(c: &mut Connection, a: i64) -> (i64, i64) {
        let listed = |id: &str| db::ListedFolder { remote_id: id.into(), name: id.into(), parent_path: String::new(), total: 1, unread: 0 };
        let due = db::store_custom_folders(c, a, &[listed("clients"), listed("old")]).unwrap().due;
        let clients = due[0].0.id;
        db::upsert_message(c, a, clients, &MessageUpsert {
            remote_id: "m9".into(), conversation_id: Some("c1".into()), received_at: Some("2026-09-01T10:00:00Z".into()), is_read: Some(true), ..Default::default()
        })
        .unwrap();
        (clients, due[1].0.id)
    }

    fn in_folder(c: &Connection, f: i64) -> Vec<String> {
        let mut s = c.prepare("SELECT remote_id FROM messages WHERE folder_id = ?1 ORDER BY remote_id").unwrap();
        s.query_map([f], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
    }

    fn destinations(c: &Connection) -> Vec<(String, String)> {
        queued(c).into_iter().map(|(id, op)| (id, serde_json::from_str::<serde_json::Value>(&op).unwrap()["destination"].as_str().unwrap_or("").to_string())).collect()
    }

    #[test]
    fn moving_files_the_whole_conversation_and_undo_puts_each_message_back() {
        let (db, a, inbox) = seed();
        db.with(|c| {
            let (clients, old) = file_one(c, a);
            let sent = db::insert_folder(c, a, "SENT", "sentitems", "Sent")?.id;
            db::upsert_message(c, a, sent, &MessageUpsert { remote_id: "s1".into(), conversation_id: Some("c1".into()), received_at: Some("2026-10-05T10:00:00Z".into()), ..Default::default() })?;

            let (name, entries) = move_many(c, &[(a, "c1".into())], old, None)?;
            assert_eq!((name.as_str(), entries[0].label.as_str()), ("old", "Moved to old"));
            assert_eq!(in_folder(c, old), vec!["m1", "m2", "m3", "m9"]);
            assert_eq!(in_folder(c, sent), vec!["s1"], "what you sent stays in Sent");
            assert!(destinations(c).iter().all(|(_, d)| d == "old"), "the server moves by folder id");
            c.execute("DELETE FROM outbox", [])?; // reached the server
            undo(c, &entries[0])?;
            assert_eq!((in_folder(c, inbox).len(), in_folder(c, clients)), (3, vec!["m9".to_string()]));
            assert!(destinations(c).contains(&("m9".into(), "clients".into())) && destinations(c).contains(&("m1".into(), "inbox".into())));
            c.execute("DELETE FROM outbox", [])?;

            // Back to the inbox, by its well-known name; there's nothing left to move after that.
            assert_eq!(move_many(c, &[(a, "c1".into())], inbox, None)?.0, "Inbox");
            assert_eq!(destinations(c), vec![("m9".to_string(), "inbox".to_string())]);
            assert!(move_many(c, &[(a, "c1".into())], inbox, None)?.1.is_empty());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn moving_takes_deleted_mail_only_from_trash_and_only_within_the_account() {
        let (db, a, _) = seed();
        db.with(|c| {
            let (clients, _) = file_one(c, a);
            apply(c, a, "c1", Action::Trash)?;
            assert!(move_many(c, &[(a, "c1".into())], clients, None)?.1.is_empty(), "deleted mail isn't dragged along");
            assert_eq!(move_many(c, &[(a, "c1".into())], clients, Some(db::Mailbox::Trash))?.1[0].before.len(), 4);

            let other = db::upsert_account(c, "microsoft", "o@x.com", None, b"t")?.id;
            assert!(move_many(c, &[(a, "c1".into()), (other, "c1".into())], clients, None).is_err());
            let trash = db::folder_by_role(c, a, "deleteditems")?.unwrap().id;
            assert!(move_many(c, &[(a, "c1".into())], trash, None).is_err());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn filed_mail_stays_filed_unless_archived_or_snoozed_in_its_folder_and_goes_with_a_delete() {
        let (db, a, inbox) = seed();
        db.with(|c| {
            let (clients, old) = file_one(c, a);
            let done = apply(c, a, "c1", Action::Archive)?;
            assert_eq!((done.before.len(), in_folder(c, clients).len()), (3, 1), "e in the inbox leaves filed mail alone");
            undo(c, &done)?;
            assert_eq!(apply_from(c, a, "c1", Action::Archive, Some(old))?.before.len(), 3, "another folder's view isn't its folder");
            c.execute("UPDATE messages SET folder_id = ?1 WHERE remote_id <> 'm9'", [inbox])?;
            let there = apply_from(c, a, "c1", Action::Archive, Some(clients))?;
            assert_eq!((there.before.len(), in_folder(c, clients).len()), (4, 0));
            undo(c, &there)?;
            assert_eq!(in_folder(c, clients), vec!["m9"]);

            let later = chrono::Utc::now() + chrono::Duration::hours(3);
            c.execute("DELETE FROM outbox", [])?;
            let snoozed = snooze(c, a, "c1", later, Some(clients))?;
            assert_eq!(snoozed.before.len(), 4);
            c.execute("DELETE FROM outbox", [])?;
            undo(c, &snoozed)?;
            assert!(destinations(c).contains(&("m9".into(), "clients".into())), "undoing a snooze files it again");

            let del = apply(c, a, "c1", Action::Trash)?;
            assert_eq!(del.before.len(), 4, "# deletes the filed messages too");
            undo(c, &del)?;
            assert_eq!(in_folder(c, clients), vec!["m9"]);
            Ok(())
        })
        .unwrap();
    }
}
