//! Outbox: every remote mutation is applied to the local cache first, then queued
//! here and replayed to Graph by a background worker. The UI never waits on the
//! network, and undo is usually just deleting a row that hasn't been sent yet.

use std::collections::HashSet;
use std::time::Duration;

use reqwest::Method;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use crate::context::Core;

use crate::error::{AppError, Result};
use crate::graph::{self, Again, PREFER_IMMUTABLE};
use crate::state::AppState;
use crate::draft_files::DraftFile;
use crate::pictures;
use crate::graph_send::Handoff;
use crate::{mail, sanitize};

/// Triage ops wait this long before going out, so a quick undo never touches the server.
pub const GRACE: Duration = Duration::from_secs(2);
const MAX_ATTEMPTS: i64 = 8;
/// As far as attempts that never reached the server count (offline, signed out): they go on
/// for as long as that lasts, and the backoff stays under a sync tick.
const UNSENT_ATTEMPTS: i64 = 5;
/// The same for a send that may have gone already, where an attempt first asks what became of it.
const MAX_LOOKS: i64 = 40;

pub const EVENT_OUTBOX: &str = "outbox-changed";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Op {
    SetRead { value: bool },
    SetFlag { value: bool },
    /// Puts Gmail labels (by their ids) on a message and takes others off (labels.rs).
    Label { add: Vec<String>, remove: Vec<String> },
    /// `destination` is a Graph well-known folder name (inbox, archive, deleteditems) or folder id.
    /// `snoozed_until`: it's leaving Snoozed, where it was due back then.
    Move {
        destination: String,
        #[serde(default, rename = "snoozedUntil", skip_serializing_if = "Option::is_none")]
        snoozed_until: Option<String>,
        /// Only if it's still in this folder (its server id) by then: PeetMail's own move, of a
        /// blocked sender's mail or a muted conversation's (screen.rs), never goes over yours.
        #[serde(default, rename = "onlyFrom", skip_serializing_if = "Option::is_none")]
        only_from: Option<String>,
        /// It goes with a label put on just before it. If that's turned down it doesn't happen,
        /// and the message is back here (`drop_move_with_label`).
        #[serde(default, rename = "backTo", skip_serializing_if = "Option::is_none")]
        back_to: Option<String>,
    },
    Send(Draft),
    /// RSVP to a meeting; the outbox row's remote_id is the event's id.
    Respond { response: Rsvp },
    /// Create an event; the outbox row's remote_id is the local placeholder ("local:...")
    /// that's swapped for the real event once Graph returns it.
    CreateEvent(NewEvent),
    /// Edit an event (remote_id: the occurrence, or the series master).
    UpdateEvent { changes: crate::event_edit::EventChanges },
    /// Delete an event. `cancel`: you organise it and it has guests, so tell them
    /// (Graph's cancel with an optional message; Google sendUpdates=all).
    DeleteEvent { cancel: bool, comment: Option<String> },
    /// Puts a draft's latest content on the server (`draft`: its local id). Read when the op
    /// runs, so one queued push covers every edit made while it waits.
    PushDraft { draft: i64 },
    /// Deletes a draft on the server (remote_id: its server id).
    DeleteDraft,
}

/// How long a draft's push waits, so a burst of typing goes up as one.
pub const PUSH_DRAFT_DELAY: Duration = Duration::from_secs(3);

/// Queues a push of a draft unless one is already waiting (it will read the latest content).
pub fn enqueue_push_draft(conn: &Connection, account_id: i64, draft: i64) -> Result<()> {
    let waiting: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM outbox WHERE status = 'pending' AND json_extract(op, '$.type') = 'pushDraft'
           AND json_extract(op, '$.draft') = ?1)",
        [draft],
        |r| r.get(0),
    )?;
    if !waiting {
        enqueue(conn, account_id, None, &Op::PushDraft { draft }, PUSH_DRAFT_DELAY)?;
    }
    Ok(())
}

/// A draft back in Drafts (its send taken back, or failed for good): if it has changes the
/// server doesn't (its push was skipped while it was being sent), they go up.
pub fn restore_draft(conn: &Connection, id: i64) -> Result<()> {
    crate::drafts::set_hidden(conn, id, false)?;
    if let Some(row) = crate::drafts::get(conn, id)?
        && row.dirty {
        enqueue_push_draft(conn, row.account_id, id)?;
    }
    Ok(())
}

/// Server drafts with a delete still to go out: a pull mustn't bring them back meanwhile.
pub fn drafts_being_deleted(conn: &Connection, account_id: i64) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare(
        "SELECT remote_id FROM outbox WHERE account_id = ?1 AND status IN ('pending', 'inflight')
           AND json_extract(op, '$.type') = 'deleteDraft' AND remote_id IS NOT NULL",
    )?;
    let ids = stmt.query_map([account_id], |r| r.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NewEvent {
    pub subject: String,
    /// Timed: UTC ISO instants. All-day: YYYY-MM-DD (end exclusive).
    pub start: String,
    pub end: String,
    pub all_day: bool,
    pub location: Option<String>,
    /// IANA zone for all-day events (their dates are local to it).
    pub time_zone: String,
    /// Another of a Google account's calendars than its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar: Option<String>,
    /// The rest of a full event (description, guests, show-as, reminder, privacy, repeat).
    #[serde(default, skip_serializing_if = "crate::event_edit::EventChanges::is_empty")]
    pub details: crate::event_edit::EventChanges,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Rsvp {
    Accept,
    Tentative,
    Decline,
}

impl Rsvp {
    /// Graph action segment: /me/events/{id}/{action}.
    fn action(self) -> &'static str {
        match self {
            Rsvp::Accept => "accept",
            Rsvp::Tentative => "tentativelyAccept",
            Rsvp::Decline => "decline",
        }
    }

    /// The event's `responseStatus.response` once this reply lands.
    pub fn status(self) -> &'static str {
        match self {
            Rsvp::Accept => "accepted",
            Rsvp::Tentative => "tentativelyAccepted",
            Rsvp::Decline => "declined",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum DraftKind {
    #[default]
    New,
    Reply,
    ReplyAll,
    Forward,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    pub kind: DraftKind,
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub cc: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bcc: Vec<String>,
    #[serde(default)]
    pub subject: String,
    /// The text as plain text (the text/plain part, and the whole message when there's no
    /// `html`, as in drafts queued before the rich-text composer).
    pub body: String,
    /// The composer's rich text (sanitized when sent).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub html: String,
    /// When the user scheduled it (UTC RFC 3339). None: sent after the undo delay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_at: Option<String>,
    /// Local id of the message replied to or forwarded, so a cancelled send can reopen
    /// the composer as it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_message_id: Option<i64>,
    /// Files attached in the composer; their bytes are in `draft_files`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<DraftFile>,
    /// Forwards: names of the original's attachments to leave out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped_attachments: Vec<String>,
    /// The saved draft this was (hidden while it's sent; removed, with its server copy,
    /// once it has gone).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_id: Option<i64>,
    /// Remind me then (UTC RFC 3339) if nobody has replied (followups.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remind_at: Option<String>,
    /// An agent asked for it and the user approved it as it is here (agent/requests.rs), so
    /// nothing may be filled in or added as it goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<Approved>,
}

/// What the user saw on the card that isn't in the draft itself.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Approved {
    /// Names of the original's attachments that go along with a forward.
    pub forwarded: Vec<String>,
}

/// It isn't what the user approved after all. For good: back in Drafts, where they can look.
pub fn not_as_approved(what: &str) -> AppError {
    AppError::Graph { status: 409, message: format!("it wasn't sent, as {what} isn't what you approved. It's back in Drafts") }
}

impl Draft {
    /// Whether these, the names of everything that would go with it, are what was approved. One
    /// nobody had to approve can have anything.
    pub fn files_as_approved<'a>(&self, going: impl Iterator<Item = &'a str>) -> Result<()> {
        let Some(approved) = &self.approved else { return Ok(()) };
        let content = pictures::content(self);
        let mut meant: Vec<&str> = approved.forwarded.iter().map(String::as_str).chain(content.files.iter().map(|f| f.name.as_str())).collect();
        let mut going: Vec<&str> = going.collect();
        meant.sort_unstable();
        going.sort_unstable();
        if meant == going { Ok(()) } else { Err(not_as_approved("what's attached")) }
    }

    /// The message's own HTML (without any quoted original), as it's sent.
    pub fn html_body(&self) -> String {
        pictures::content(self).html
    }

    /// The same with its pictures as they are in the composer.
    pub fn own_html(&self) -> String {
        if self.html.trim().is_empty() { sanitize::compose_html(&self.body) } else { sanitize::compose_rich(&self.html) }
    }
}

/// A send waiting in the outbox (undo window or scheduled).
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct QueuedSend {
    pub id: i64,
    pub account_id: i64,
    /// When it goes out (UTC).
    pub send_at: String,
    pub draft: Draft,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboxStatus {
    pub pending: i64,
    pub failed: i64,
    /// Most recent permanent failure, for a toast.
    pub last_error: Option<String>,
}

#[derive(Debug)]
struct Row {
    id: i64,
    account_id: i64,
    remote_id: Option<String>,
    op: Op,
    attempts: i64,
    created_at: String,
    /// What an earlier attempt of this send left on the server.
    handoff: Option<Handoff>,
}

// ---------- storage ----------

pub fn enqueue(conn: &Connection, account_id: i64, remote_id: Option<&str>, op: &Op, delay: Duration) -> Result<i64> {
    // Use SQLite's clock, the same one `take_due` compares against. Rust's clock can run
    // ~15ms ahead of it on Windows, which made zero-delay ops look not-yet-due.
    let offset = format!("+{:.3} seconds", delay.as_secs_f64());
    Ok(conn.query_row(
        &format!(
            "INSERT INTO outbox (account_id, remote_id, op, not_before, series_id)
             VALUES (?1, ?2, ?3, strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?4), {SERIES_OF_TARGET}) RETURNING id"
        ),
        params![account_id, remote_id, serde_json::to_string(op)?, offset, op.is_event_change()],
        |r| r.get(0),
    )?)
}

/// Has a queued move depend on the label put on the message just before it.
pub fn move_only_if_labelled(conn: &Connection, id: i64, back_to: &str) -> Result<()> {
    conn.execute("UPDATE outbox SET op = json_set(op, '$.backTo', ?2) WHERE id = ?1", params![id, back_to])?;
    Ok(())
}

/// The label op `label` was turned down: takes the move that came with it, if one did, out of the
/// queue and gives where the message was.
pub fn drop_move_with_label(conn: &Connection, account_id: i64, remote_id: &str, label: i64) -> Result<Option<String>> {
    let next: Option<(i64, Option<String>)> = conn
        .query_row(
            "SELECT id, json_extract(op, '$.backTo') FROM outbox WHERE account_id = ?1 AND remote_id = ?2 AND id > ?3 AND status = 'pending' ORDER BY id LIMIT 1",
            params![account_id, remote_id, label],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((id, Some(back_to))) = next else { return Ok(None) };
    Ok(cancel(conn, id)?.then_some(back_to))
}

/// Whether an op was given up on.
pub fn was_refused(conn: &Connection, id: i64) -> Result<bool> {
    Ok(conn.query_row("SELECT EXISTS (SELECT 1 FROM outbox WHERE id = ?1 AND status = 'failed')", [id], |r| r.get(0))?)
}

/// Why an op was given up on, if it was.
#[cfg(desktop)]
fn refused_because(conn: &Connection, id: i64) -> Result<Option<String>> {
    Ok(conn.query_row("SELECT last_error FROM outbox WHERE id = ?1 AND status = 'failed'", [id], |r| r.get(0)).optional()?)
}

/// SQL for an event op's `series_id` (params: ?1 account, ?2 target, ?5 whether it's one):
/// the series an occurrence belongs to, or the target itself (a series master, a single
/// event). Queue it before deleting the event locally, while the occurrence is still known.
const SERIES_OF_TARGET: &str =
    "CASE WHEN ?5 THEN COALESCE((SELECT series_master_id FROM events WHERE account_id = ?1 AND remote_id = ?2), ?2) END";

impl Op {
    /// A 404 then means it's gone, so there's nothing left to do. For what makes something new it's
    /// the place for it that's gone, like a calendar that isn't shared with you any more.
    fn is_about_something_there(&self) -> bool {
        !matches!(self, Op::Send(_) | Op::CreateEvent(_))
    }

    pub fn move_to(destination: &str) -> Self {
        Op::Move { destination: destination.into(), snoozed_until: None, only_from: None, back_to: None }
    }

    /// A move that only happens if the message is still in `folder` (a server id).
    pub fn move_from(folder: &str, destination: &str) -> Self {
        Op::Move { destination: destination.into(), snoozed_until: None, only_from: Some(folder.into()), back_to: None }
    }

    /// A move to a folder known by its id: one of the user's own, which can be deleted.
    fn moves_to_custom_folder(&self) -> bool {
        matches!(self, Op::Move { destination, .. } if !matches!(destination.as_str(), "inbox" | "archive" | "deleteditems" | crate::db::JUNK_ROLE | crate::actions::SNOOZE_DEST))
    }

    /// Changes to an existing event, kept in order across its whole series.
    fn is_event_change(&self) -> bool {
        matches!(self, Op::Respond { .. } | Op::UpdateEvent { .. } | Op::DeleteEvent { .. })
    }
}

/// Queues an op to run at an absolute time (UTC RFC 3339).
pub fn enqueue_at(conn: &Connection, account_id: i64, remote_id: Option<&str>, op: &Op, at: chrono::DateTime<chrono::Utc>) -> Result<i64> {
    // Same text format as strftime('%Y-%m-%dT%H:%M:%fZ'), since `take_due` compares strings.
    let at = at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
    Ok(conn.query_row(
        &format!("INSERT INTO outbox (account_id, remote_id, op, not_before, series_id) VALUES (?1, ?2, ?3, ?4, {SERIES_OF_TARGET}) RETURNING id"),
        params![account_id, remote_id, serde_json::to_string(op)?, at, op.is_event_change()],
        |r| r.get(0),
    )?)
}

/// Sends that haven't gone out yet, soonest first. `scheduled_only` skips ones that are
/// just waiting out the undo delay.
pub fn queued_sends(conn: &Connection, scheduled_only: bool) -> Result<Vec<QueuedSend>> {
    let mut stmt = conn.prepare(
        "SELECT id, account_id, not_before, op FROM outbox
         WHERE status = 'pending' AND json_extract(op, '$.type') = 'send' ORDER BY not_before, id",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (id, account_id, send_at, op) = row?;
        if let Op::Send(draft) = serde_json::from_str(&op)?
            && (!scheduled_only || draft.send_at.is_some()) {
            out.push(QueuedSend { id, account_id, send_at, draft });
        }
    }
    Ok(out)
}

/// Takes a send back out of the queue before it goes. None if it has already started
/// (or doesn't exist). Waiting for another attempt is still in time, unless the server was
/// asked to send it: then it may have gone.
pub fn take_send(conn: &Connection, id: i64) -> Result<Option<QueuedSend>> {
    let Some(q) = queued_sends(conn, false)?.into_iter().find(|q| q.id == id) else { return Ok(None) };
    let handoff = crate::graph_send::handoff(conn, id)?;
    if handoff.as_ref().is_some_and(|h| h.asked_at.is_some()) || !cancel(conn, id)? {
        return Ok(None);
    }
    delete_leftover(conn, q.account_id, handoff.as_ref())?;
    Ok(Some(q))
}

/// Queues the removal of the draft a send had made on the server. Not once Graph was asked to
/// send it, or someone changed it.
fn delete_leftover(conn: &Connection, account_id: i64, handoff: Option<&Handoff>) -> Result<()> {
    if let Some(h) = handoff.filter(|h| h.is_ours()) {
        enqueue(conn, account_id, Some(&h.draft), &Op::DeleteDraft, Duration::ZERO)?;
    }
    Ok(())
}

/// Deletes a queued op if it hasn't started. Returns true if it was cancelled.
pub fn cancel(conn: &Connection, id: i64) -> Result<bool> {
    Ok(conn.execute("DELETE FROM outbox WHERE id = ?1 AND status = 'pending'", [id])? == 1)
}

/// Remote ids with queued or in-flight ops. Sync leaves these alone so a stale delta
/// can't undo a local change that hasn't reached the server yet. Not a message with only a
/// reply or forward waiting: that doesn't change it, and one can be scheduled days ahead.
pub fn busy_remote_ids(conn: &Connection, account_id: i64) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT remote_id FROM outbox WHERE account_id = ?1 AND remote_id IS NOT NULL AND status IN ('pending', 'inflight')
           AND json_extract(op, '$.type') <> 'send'",
    )?;
    let ids = stmt.query_map([account_id], |r| r.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

/// Messages whose change reached the server lately. An answer the server gave before a
/// change can arrive after it: by then the change is no longer busy (`busy_remote_ids`), but
/// what the answer says about the message is out of date. Read and written with the database
/// lock held, so a change is always in one of the two.
pub struct Settled(std::sync::Mutex<Vec<(std::time::Instant, i64, String)>>);

/// Longer than any request takes.
const SETTLED_KEPT: Duration = Duration::from_secs(600);

impl Settled {
    pub const fn new() -> Self {
        Self(std::sync::Mutex::new(Vec::new()))
    }

    /// A change reached the server.
    fn change_landed(&self, conn: &Connection, account_id: i64, remote_id: &str, op: &Op) -> Result<()> {
        self.note(account_id, remote_id);
        // What sync noted as gone from a folder may have been put back in it.
        if matches!(op, Op::Move { .. }) {
            crate::db::forget_removed(conn, account_id, remote_id)?;
        }
        Ok(())
    }

    pub fn note(&self, account_id: i64, remote_id: &str) {
        let mut list = self.0.lock().unwrap_or_else(|e| e.into_inner());
        list.retain(|(at, ..)| at.elapsed() < SETTLED_KEPT);
        list.push((std::time::Instant::now(), account_id, remote_id.to_string()));
    }

    /// The ones that settled after a request went out at `asked`.
    pub fn since(&self, account_id: i64, asked: std::time::Instant) -> HashSet<String> {
        let list = self.0.lock().unwrap_or_else(|e| e.into_inner());
        list.iter().filter(|(at, a, _)| *a == account_id && *at >= asked).map(|(.., id)| id.clone()).collect()
    }
}

/// Sends inside their undo window or going out right now. Scheduled sends don't count:
/// they wait for their time whether or not PeetMail restarts.
#[cfg(any(desktop, test))]
pub fn sends_in_progress(conn: &Connection) -> Result<usize> {
    let inflight: i64 = conn.query_row(
        "SELECT COUNT(*) FROM outbox WHERE status = 'inflight' AND json_extract(op, '$.type') = 'send'",
        [],
        |r| r.get(0),
    )?;
    let waiting = queued_sends(conn, false)?.iter().filter(|q| q.draft.send_at.is_none()).count();
    Ok(inflight as usize + waiting)
}

/// Ops interrupted by a crash or quit go back in the queue.
pub fn reset_inflight(conn: &Connection) -> Result<()> {
    conn.execute("UPDATE outbox SET status = 'pending' WHERE status = 'inflight'", [])?;
    Ok(())
}

pub fn status(conn: &Connection) -> Result<OutboxStatus> {
    Ok(conn.query_row(
        // Sends still waiting for their time (undo delay, scheduled) aren't "changes
        // waiting to sync"; they have their own UI.
        "SELECT COUNT(*) FILTER (WHERE status = 'inflight' OR (status = 'pending' AND NOT (
                    json_extract(op, '$.type') IN ('send', 'pushDraft') AND attempts = 0
                    AND not_before > strftime('%Y-%m-%dT%H:%M:%fZ', 'now')))),
                COUNT(*) FILTER (WHERE status = 'failed'),
                (SELECT last_error FROM outbox WHERE status = 'failed' ORDER BY id DESC LIMIT 1)
         FROM outbox",
        [],
        |r| Ok(OutboxStatus { pending: r.get(0)?, failed: r.get(1)?, last_error: r.get(2)? }),
    )?)
}

/// SQL condition on outbox row `o`: no earlier op on the same message is still waiting.
/// Changes to one message go out in the order they were made, so one waiting out a retry
/// backoff holds back later ones (flag then unflag must not land reversed). For events,
/// "the same" is the whole series: accepting a series, then declining one occurrence, must
/// not land as the decline overwritten by the accept. Sends are out of
/// it both ways: their order against a flag or read change doesn't matter, and a reply
/// scheduled for tomorrow carries its original's id and mustn't stall archiving it until then.
const NOT_HELD_BACK: &str = "(json_extract(o.op, '$.type') = 'send' OR NOT EXISTS (
    SELECT 1 FROM outbox e
    WHERE e.account_id = o.account_id AND (e.remote_id = o.remote_id OR e.series_id = o.series_id) AND e.id < o.id
      AND e.status IN ('pending', 'inflight') AND json_extract(e.op, '$.type') != 'send'))";

/// A move screening queued (screen.rs) that hasn't been made yet.
const SCREENED: &str = "status IN ('pending', 'inflight') AND json_extract(op, '$.onlyFrom') IS NOT NULL";

pub fn screened(conn: &Connection, account_id: i64, remote_id: &str) -> Result<bool> {
    Ok(conn.query_row(
        &format!("SELECT EXISTS (SELECT 1 FROM outbox WHERE account_id = ?1 AND remote_id = ?2 AND {SCREENED})"),
        params![account_id, remote_id],
        |r| r.get(0),
    )?)
}

/// Screening has just queued moves. Not ones that were tried: they wait for their next turn,
/// as every try counts.
pub fn newly_screened(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(&format!("SELECT EXISTS (SELECT 1 FROM outbox WHERE {SCREENED} AND attempts = 0)"), [], |r| r.get(0))?)
}

/// The next op to do: in the order they were made, but a message you've sent doesn't wait
/// for a mailbox full of read marks and moves.
fn take_due(conn: &Connection) -> Result<Option<Row>> {
    let next = |only: &str| {
        conn.query_row(
            &format!(
                "SELECT id, account_id, remote_id, op, attempts, server_draft, created_at FROM outbox o
                 WHERE status = 'pending' AND not_before <= strftime('%Y-%m-%dT%H:%M:%fZ', 'now') {only}
                   AND {NOT_HELD_BACK}
                 ORDER BY id LIMIT 1"
            ),
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get(1)?, r.get(2)?, r.get::<_, String>(3)?, r.get(4)?, r.get::<_, Option<String>>(5)?, r.get(6)?)),
        )
        .optional()
    };
    let row = match next("AND json_extract(op, '$.type') NOT IN ('setRead', 'setFlag', 'move', 'label')")? {
        Some(row) => Some(row),
        None => next("")?,
    };
    let Some((id, account_id, remote_id, op, attempts, handoff, created_at)) = row else { return Ok(None) };
    conn.execute("UPDATE outbox SET status = 'inflight' WHERE id = ?1", [id])?;
    Ok(Some(Row { id, account_id, remote_id, op: serde_json::from_str(&op)?, attempts, created_at, handoff: handoff.map(|h| serde_json::from_str(&h)).transpose()? }))
}

/// How long until `take_due` has something. Held-back ops don't count (their own time may be
/// long past); the op holding them back is pending too, and its time is the one to wake for.
fn next_due_in(conn: &Connection) -> Result<Option<Duration>> {
    let next: Option<String> = conn
        .query_row(&format!("SELECT MIN(not_before) FROM outbox o WHERE status = 'pending' AND {NOT_HELD_BACK}"), [], |r| r.get(0))
        .optional()?
        .flatten();
    Ok(next.and_then(|t| chrono::DateTime::parse_from_rfc3339(&t).ok()).map(|t| {
        let ms = (t.with_timezone(&chrono::Utc) - chrono::Utc::now()).num_milliseconds().max(0);
        Duration::from_millis(ms as u64)
    }))
}

// ---------- worker ----------

/// Whether mail of this account still has to be moved or marked on the server.
pub fn triage_waiting(conn: &Connection, account_id: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM outbox WHERE account_id = ?1 AND status IN ('pending', 'inflight') AND json_extract(op, '$.type') IN ('move', 'setRead', 'setFlag', 'label'))",
        [account_id],
        |r| r.get(0),
    )?)
}

/// Starts draining the queue unless a drain is already running. In unit tests nothing drains by
/// itself, only noted (`Core::told`): it would be another test's turn that's taken, as the lock is
/// the process's.
pub fn kick(app: impl Into<Core>) {
    let app = app.into();
    #[cfg(test)]
    app.note("kick", serde_json::Value::Null);
    #[cfg(not(test))]
    tauri::async_runtime::spawn(async move { drain_now(&app).await });
}

/// Drains the queue unless a drain is already running, and returns when it's done. A
/// background run stops once nothing is due within a few seconds, instead of watching.
pub async fn drain_now(app: &Core) {
    let state = app.state();
    let Ok(_guard) = state.outbox_lock.try_lock() else { return };
    if let Err(e) = drain(app, state).await {
        log::error!("outbox drain: {e}");
    }
}

/// How far ahead a background run waits for an op (a send's undo delay), rather than
/// leave it to the next run.
const BACKGROUND_WAIT: Duration = Duration::from_secs(15);

async fn drain(app: &Core, state: &AppState) -> Result<()> {
    let mut sent_any = false;
    loop {
        let Some(row) = state.db.with(|c| take_due(c))? else {
            // Nothing due now. While anything is waiting (grace period, undo delay, a
            // scheduled send, a retry backoff), keep watching in short naps, so an op queued
            // meanwhile (a 2s triage op during a send's undo delay) doesn't wait for the
            // longer one, and scheduled sends go out on time.
            if std::mem::take(&mut sent_any) {
                sync_soon(app); // don't hold it back while a later op waits
            }
            match state.db.with(|c| next_due_in(c))? {
                Some(wait) if app.is_background() && wait > BACKGROUND_WAIT => break,
                Some(wait) => {
                    tokio::time::sleep(wait.min(Duration::from_secs(1)) + Duration::from_millis(20)).await;
                    continue;
                }
                None => break,
            }
        };

        let began = chrono::Utc::now();
        let result = execute(state, &row).await;
        // Either way a creation changes the calendar: the real event, or the placeholder removed.
        let calendar_op = matches!(row.op, Op::CreateEvent(_) | Op::UpdateEvent { .. } | Op::DeleteEvent { .. });
        let calendar_touched = calendar_op && (result.is_ok() || result.as_ref().is_err_and(is_permanent));
        let mut lost_move = false;
        let mut label_refused = false;
        let mut drafts_touched = false;
        let mut reminders_touched = false;
        state.db.with(|conn| {
            // All or nothing: a draft handed back mustn't still have its send waiting.
            let tx = conn.transaction()?;
            let c = &tx;
            if let (Ok(_), Some(id)) = (&result, row.remote_id.as_deref()) {
                state.settled.change_landed(c, row.account_id, id, &row.op)?;
            }
            // A send that may have gone is asked about for longer: giving up leaves it to the
            // user to find out.
            let handoff = crate::graph_send::handoff(c, row.id)?;
            let uncertain = handoff.as_ref().is_some_and(|h| h.asked_at.is_some());
            let given_up = result.as_ref().is_err_and(|e| is_permanent(e) || !never_arrived(e) && row.attempts + 1 >= if uncertain { MAX_LOOKS } else { MAX_ATTEMPTS });
            let finished = result.is_ok() || given_up;
            if given_up {
                delete_leftover(c, row.account_id, handoff.as_ref().filter(|h| !h.hands_off()))?;
            }
            // A send's files, once it has gone.
            let mut done_with: Vec<i64> = Vec::new();
            if let (Op::Send(d), true) = (&row.op, finished) {
                // Failed for good: back in Drafts, files and all, to fix and send again.
                let back_to_drafts = result.is_err() && d.draft_id.map(|id| crate::drafts::get(c, id)).transpose()?.flatten().is_some();
                if back_to_drafts {
                    // Outlook's copy stays as it is: saving this one mustn't go over it.
                    if let Some(h) = handoff.as_ref().filter(|h| h.hands_off()) {
                        crate::drafts::detach(c, d.draft_id.unwrap_or_default(), &h.draft)?;
                    }
                    restore_draft(c, d.draft_id.unwrap_or_default())?;
                    drafts_touched = true;
                } else {
                    done_with = d.attachments.iter().map(|f| f.id).collect();
                    if let Some(id) = d.draft_id {
                        crate::drafts::delete(c, id, true)?;
                    }
                }
            }
            // The folder it was moved to is gone (deleted elsewhere meanwhile), so on the server
            // the message is still where it was; only a fresh sync shows it there again.
            // Or it was moved elsewhere first, and only a fresh sync says where.
            let overtaken = result.as_ref().is_ok_and(|r| r[OVERTAKEN] == true);
            lost_move = overtaken || result.is_err() && finished && row.op.moves_to_custom_folder();
            if lost_move {
                if let (Op::Move { destination, snoozed_until: Some(until), .. }, Some(id)) = (&row.op, row.remote_id.as_deref()) {
                    crate::db::return_to_snoozed(c, row.account_id, id, destination, until)?;
                }
                crate::db::resync_account(c, row.account_id)?;
            }
            match &result {
                Ok(response) => {
                    if let Op::Send(d) = &row.op {
                        // It has gone: trouble here mustn't send it again.
                        reminders_touched = crate::followups::sent(c, row.account_id, d, response, send_times(&row, d, response, began)).unwrap_or_else(|e| {
                            log::error!("couldn't set the reminder of a sent message: {e}");
                            false
                        });
                    }
                    if let (Op::CreateEvent(_), Some(local)) = (&row.op, row.remote_id.as_deref()) {
                        crate::calendar::finish_create(c, row.account_id, local, response)?;
                        // A list of events asked for before it was there doesn't have it.
                        if let Some(id) = response["id"].as_str() {
                            state.settled.note(row.account_id, id);
                        }
                    }
                    c.execute("DELETE FROM outbox WHERE id = ?1", [row.id])?;
                }
                // The message is gone on the server; nothing left to do.
                Err(AppError::Graph { status: 404, .. }) if row.op.is_about_something_there() => {
                    log::warn!("outbox op {} target vanished, dropping", row.id);
                    c.execute("DELETE FROM outbox WHERE id = ?1", [row.id])?;
                }
                Err(e) if given_up => {
                    log::error!("outbox op {} failed permanently: {}", row.id, crate::people::for_log(e));
                    // A rejected creation mustn't leave its placeholder in the calendar.
                    if let (Op::CreateEvent(_), Some(local)) = (&row.op, row.remote_id.as_deref()) {
                        crate::calendar::delete_event(c, row.account_id, local)?;
                    }
                    // A rejected edit or delete already shows locally: a full calendar resync
                    // puts the server's version back.
                    if matches!(row.op, Op::UpdateEvent { .. } | Op::DeleteEvent { .. }) {
                        c.execute("UPDATE calendar_sync SET delta_link = NULL WHERE account_id = ?1", [row.account_id])?;
                        c.execute("UPDATE calendars SET delta_link = NULL WHERE account_id = ?1", [row.account_id])?;
                    }
                    if let Some(id) = row.remote_id.as_deref() {
                        label_refused = crate::labels::take_back(c, row.account_id, id, row.id, &row.op)?;
                    }
                    c.execute(
                        "UPDATE outbox SET status = 'failed', attempts = attempts + 1, last_error = ?2 WHERE id = ?1",
                        params![row.id, if uncertain { format!("a message may have been sent: look in Sent before you send it again ({e})") } else { e.to_string() }],
                    )?;
                }
                Err(e) => {
                    let backoff = 2i64.pow(row.attempts.min(8) as u32).min(300);
                    let attempts = if never_arrived(e) { row.attempts.max((row.attempts + 1).min(UNSENT_ATTEMPTS)) } else { row.attempts + 1 };
                    log::warn!("outbox op {} failed ({}), retrying in {backoff}s", row.id, crate::people::for_log(e));
                    c.execute(
                        "UPDATE outbox SET status = 'pending', attempts = ?4, last_error = ?2,
                           not_before = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?3) WHERE id = ?1",
                        params![row.id, e.to_string(), format!("+{backoff} seconds"), attempts],
                    )?;
                }
            }
            crate::draft_files::purge_these(c, &done_with)?;
            tx.commit()?;
            Ok(())
        })?;
        #[cfg(desktop)]
        if let Op::Send(Draft { approved: Some(_), .. }) = &row.op {
            use crate::agent::requests::Went;
            match &result {
                Ok(_) => state.requests.went(app, row.id, Went::Sent),
                Err(_) => {
                    if let Some(why) = state.db.with(|c| refused_because(c, row.id))? {
                        state.requests.went(app, row.id, Went::Failed(why));
                    }
                }
            }
        }
        // A sync says which labels there are now.
        sent_any |= result.is_ok() || lost_move || label_refused;
        if drafts_touched {
            let _ = app.emit(crate::draft_sync::EVENT_DRAFTS_CHANGED, ());
        }
        if reminders_touched || label_refused {
            let _ = app.emit(mail::EVENT_MAIL_CHANGED, json!({ "accountId": row.account_id, "folderId": null }));
        }
        if calendar_touched {
            let _ = app.emit(crate::calendar::EVENT_CALENDAR_CHANGED, json!({ "accountId": row.account_id }));
        }
        if result.as_ref().is_ok_and(|r| r[crate::gcal::WITHOUT_MEET] == true) {
            let _ = app.emit(crate::gcal::EVENT_WITHOUT_MEET, ());
        }
        emit_status(app, state);
        if result.as_ref().is_err_and(|e| !is_permanent(e)) {
            // A first failure is often a blip (a dropped or stale connection): stay and retry
            // once its short backoff is up, rather than leaving a send waiting for the next sync.
            // Anything that keeps failing is likely an outage; the next kick or sync tick
            // retries it, which keeps the attempts spread out while offline.
            if row.attempts == 0 {
                continue;
            }
            break;
        }
    }
    if sent_any {
        sync_soon(app);
    }
    Ok(())
}

/// When a send was meant to go, and when it did. `began`: this attempt.
fn send_times(row: &Row, d: &Draft, response: &Value, began: chrono::DateTime<chrono::Utc>) -> crate::followups::Times {
    let time = |s: &str| chrono::DateTime::parse_from_rfc3339(s).ok().map(|t| t.with_timezone(&chrono::Utc));
    // An earlier attempt may have been the one that got it out (graph_send.rs).
    let went = response["sentAt"].as_str().and_then(time).unwrap_or(began);
    let planned = d.send_at.as_deref().and_then(time).or_else(|| time(&row.created_at)).unwrap_or(went);
    crate::followups::Times { planned, went }
}

/// Pulls the server's view (sent copies, moved folders) promptly after ops went out.
fn sync_soon(app: &Core) {
    // A background run syncs once the outbox is done anyway.
    if app.is_background() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = mail::sync_all(&app).await;
    });
}

fn is_permanent(e: &AppError) -> bool {
    matches!(e, AppError::Graph { status, .. } if (400..500).contains(status) && *status != 408 && *status != 429)
}

/// The server was never asked: there's no connection, or the account has to sign in again.
/// Nothing is wrong with the change itself, so it waits.
fn never_arrived(e: &AppError) -> bool {
    match e {
        AppError::Auth(_) => true,
        AppError::Http(e) => e.is_connect(),
        _ => false,
    }
}

pub fn emit_status(app: impl Into<Core>, state: &AppState) {
    let app = app.into();
    if let Ok(s) = state.db.with(|c| status(c)) {
        let _ = app.emit(EVENT_OUTBOX, s);
    }
}

impl Op {
    /// The op's kind, for telemetry (never its content).
    pub fn kind(&self) -> &'static str {
        match self {
            Op::SetRead { .. } => "set_read",
            Op::SetFlag { .. } => "set_flag",
            Op::Label { .. } => "label",
            Op::Move { .. } => "move",
            Op::Send(_) => "send",
            Op::Respond { .. } => "respond",
            Op::CreateEvent(_) => "create_event",
            Op::UpdateEvent { .. } => "update_event",
            Op::DeleteEvent { .. } => "delete_event",
            Op::PushDraft { .. } => "push_draft",
            Op::DeleteDraft => "delete_draft",
        }
    }
}

/// Sends one op. Returns Graph's response body (the created event for CreateEvent).
async fn execute(state: &AppState, row: &Row) -> Result<Value> {
    use crate::telemetry::{attr, traced, Key};
    let attrs = vec![attr(Key::Op, row.op.kind()), attr(Key::Attempts, row.attempts + 1)];
    traced("outbox.op", attrs, execute_op(state, row)).await
}

async fn execute_op(state: &AppState, row: &Row) -> Result<Value> {
    match &row.op {
        Op::PushDraft { draft } => return crate::draft_sync::push(state, *draft).await.map(|_| Value::Null),
        Op::DeleteDraft => {
            let rid = row.remote_id.as_deref().ok_or_else(|| AppError::Other("op has no draft".into()))?;
            return crate::draft_sync::delete_remote(state, row.account_id, rid).await.map(|_| Value::Null);
        }
        // An earlier attempt may have sent it: that comes first.
        Op::Send(_) if row.handoff.as_ref().is_some_and(|h| h.finished() && !h.own) => {
            let _lock = state.drafts_lock.lock().await;
            return crate::graph_send::resume(state, row.id, row.account_id, row.handoff.clone().unwrap_or_default()).await;
        }
        // A draft started elsewhere goes through the server's copy, keeping its threading.
        Op::Send(d) if crate::draft_sync::server_copy_to_send(state, d)?.is_some() => {
            return crate::draft_sync::send_server_copy(state, row.id, row.account_id, d).await;
        }
        _ => {}
    }
    let sent = execute_mail_op(state, row).await?;
    // A draft that was sent the usual way leaves the server's Drafts too.
    if let Op::Send(d) = &row.op
        && let Some(rid) = crate::draft_sync::remote_of(state, d)?
        && let Err(e) = crate::draft_sync::delete_remote(state, row.account_id, &rid).await {
        // Tried again later; meanwhile a pull leaves it alone rather than bringing it back.
        log::warn!("sent, but couldn't delete the server's draft yet: {e}");
        state.db.with(|c| enqueue(c, row.account_id, Some(&rid), &Op::DeleteDraft, Duration::from_secs(30)))?;
    }
    Ok(sent)
}

/// In the answer to a move that wasn't made, as the message is somewhere else by now.
pub const OVERTAKEN: &str = "peetmailOvertaken";

/// Whether a move that's only for mail still in `from` should go ahead: `at` is the folder
/// it's in now. If not, gives what to answer: there already, or overtaken.
pub fn still_there(from: &str, at: &str, destination: Option<&str>) -> std::result::Result<(), Value> {
    if at == from {
        Ok(())
    } else {
        // Another of your PCs screens it too, so being there already is common.
        Err(if destination == Some(at) { Value::Null } else { json!({ OVERTAKEN: true }) })
    }
}

/// A move that's only for mail still in the folder it was in. It looks again before every try:
/// while a busy server is waited out, you may delete or move the message yourself.
async fn move_if_there(state: &AppState, row: &Row, from: &str, destination: &str) -> Result<Value> {
    let id = row.remote_id.as_deref().ok_or_else(|| AppError::Other("op has no target message".into()))?;
    let google = state.db.with(|c| crate::db::account_provider(c, row.account_id))? == "google";
    let mut attempt = 0;
    loop {
        let again = Again::LookFirst(attempt);
        let tried = if google {
            crate::gmail::move_if_there(state, row.account_id, id, from, destination, again).await
        } else {
            try_move_if_there(state, row.account_id, id, from, destination, again).await
        };
        match tried {
            Err(AppError::Graph { status: 429 | 503, .. }) if attempt < graph::MAX_RETRIES => attempt += 1,
            other => return other,
        }
    }
}

async fn try_move_if_there(state: &AppState, account_id: i64, id: &str, from: &str, destination: &str, again: Again) -> Result<Value> {
    let url = format!("{}/me/messages/{id}", graph::base());
    let m = mail::graph_call_again(state, account_id, Method::GET, &format!("{url}?$select=parentFolderId"), None, &[PREFER_IMMUTABLE], again).await?;
    let to = state.db.with(|c| crate::db::folder_by_role(c, account_id, destination))?.map(|f| f.remote_id);
    if let Err(answer) = still_there(from, m["parentFolderId"].as_str().unwrap_or_default(), to.as_deref()) {
        return Ok(answer);
    }
    let body = json!({ "destinationId": destination });
    mail::graph_call_again(state, account_id, Method::POST, &format!("{url}/move"), Some(&body), &[PREFER_IMMUTABLE], again).await
}

async fn execute_mail_op(state: &AppState, row: &Row) -> Result<Value> {
    if let Op::Move { destination, only_from: Some(from), .. } = &row.op {
        return move_if_there(state, row, from, destination).await;
    }
    if state.db.with(|c| crate::db::account_provider(c, row.account_id))? == "google" {
        return crate::gmail::execute(state, row.account_id, row.remote_id.as_deref(), &row.op).await;
    }
    let base = graph::base();
    let msg_url = |rid: &str| format!("{base}/me/messages/{rid}");
    let rid = || row.remote_id.as_deref().ok_or_else(|| AppError::Other("op has no target message".into()));
    let (method, url, body) = match &row.op {
        Op::SetRead { value } => (Method::PATCH, msg_url(rid()?), json!({ "isRead": value })),
        Op::SetFlag { value } => (
            Method::PATCH,
            msg_url(rid()?),
            json!({ "flag": { "flagStatus": if *value { "flagged" } else { "notFlagged" } } }),
        ),
        Op::Move { destination, .. } => {
            let destination = if destination == crate::actions::SNOOZE_DEST {
                snooze_folder(state, row.account_id).await?
            } else {
                destination.clone()
            };
            (Method::POST, format!("{}/move", msg_url(rid()?)), json!({ "destinationId": destination }))
        }
        // Never the one-call send: if its answer is lost there's no telling whether it went.
        Op::Send(d) => return crate::graph_send::send(state, row.id, row.account_id, row.remote_id.as_deref(), d, row.handoff.clone()).await,
        Op::Respond { response } => (
            Method::POST,
            format!("{base}/me/events/{}/{}", rid()?, response.action()),
            json!({ "sendResponse": true }),
        ),
        Op::CreateEvent(e) => (Method::POST, format!("{base}/me/events"), create_body(e)),
        Op::UpdateEvent { changes } => (Method::PATCH, format!("{base}/me/events/{}", rid()?), crate::event_edit::graph_body(changes, "UTC")),
        Op::DeleteEvent { cancel: true, comment } => (
            Method::POST,
            format!("{base}/me/events/{}/cancel", rid()?),
            json!({ "Comment": comment.clone().unwrap_or_default() }),
        ),
        Op::DeleteEvent { cancel: false, .. } => (Method::DELETE, format!("{base}/me/events/{}", rid()?), Value::Null),
        Op::PushDraft { .. } | Op::DeleteDraft => return Err(AppError::Other("draft ops are handled by draft_sync".into())),
        Op::Label { .. } => return Err(AppError::Graph { status: 400, message: "only Gmail has labels".into() }),
    };
    let prefer: &[&str] = if matches!(row.op, Op::CreateEvent(_) | Op::UpdateEvent { .. }) {
        &[PREFER_IMMUTABLE, r#"outlook.timezone="UTC""#]
    } else {
        &[PREFER_IMMUTABLE]
    };
    mail::graph_call(state, row.account_id, method, &url, (!body.is_null()).then_some(&body), prefer).await
}

pub const SNOOZE_FOLDER_NAME: &str = "PeetMail Snoozed";

/// The server folder snoozed mail waits in: found by name, or created hidden (so other
/// mail apps don't list it). Its id is cached in settings.
async fn snooze_folder(state: &AppState, account_id: i64) -> Result<String> {
    let key = format!("snooze_folder:{account_id}");
    if let Some(id) = state.db.with(|c| crate::db::get_setting(c, &key))? {
        return Ok(id);
    }
    let base = graph::base();
    let list = mail::graph_call(state, account_id, Method::GET, &format!("{base}/me/mailFolders?includeHiddenFolders=true&$top=250"), None, &[PREFER_IMMUTABLE]).await?;
    let found = list["value"]
        .as_array()
        .and_then(|v| v.iter().find(|f| f["displayName"] == SNOOZE_FOLDER_NAME))
        .and_then(|f| f["id"].as_str())
        .map(String::from);
    let id = match found {
        Some(id) => id,
        None => {
            let url = format!("{base}/me/mailFolders");
            let hidden = json!({ "displayName": SNOOZE_FOLDER_NAME, "isHidden": true });
            let created = match mail::graph_call(state, account_id, Method::POST, &url, Some(&hidden), &[PREFER_IMMUTABLE]).await {
                Ok(v) => v,
                // Not every mailbox accepts hidden folders; a visible one still works.
                Err(AppError::Graph { status: 400, .. }) => {
                    mail::graph_call(state, account_id, Method::POST, &url, Some(&json!({ "displayName": SNOOZE_FOLDER_NAME })), &[PREFER_IMMUTABLE]).await?
                }
                Err(e) => return Err(e),
            };
            created["id"].as_str().map(String::from).ok_or_else(|| AppError::Other("created folder has no id".into()))?
        }
    };
    state.db.with(|c| crate::db::set_setting(c, &key, &id))?;
    Ok(id)
}

/// POST /me/events body. Timed events go in UTC; all-day events are midnights in the
/// user's own zone, which is how Graph defines them.
fn create_body(e: &NewEvent) -> Value {
    let (start, end) = if e.all_day {
        (
            json!({ "dateTime": format!("{}T00:00:00", e.start), "timeZone": e.time_zone }),
            json!({ "dateTime": format!("{}T00:00:00", e.end), "timeZone": e.time_zone }),
        )
    } else {
        let bare = |s: &str| s.trim_end_matches('Z').to_string();
        (json!({ "dateTime": bare(&e.start), "timeZone": "UTC" }), json!({ "dateTime": bare(&e.end), "timeZone": "UTC" }))
    };
    let mut body = json!({ "subject": e.subject, "start": start, "end": end, "isAllDay": e.all_day, "showAs": if e.all_day { "free" } else { "busy" } });
    if let Some(l) = &e.location {
        body["location"] = match e.details.location_email.as_deref().filter(|m| !m.is_empty()) {
            Some(email) => json!({ "displayName": l, "locationEmailAddress": email, "locationType": "conferenceRoom" }),
            None => json!({ "displayName": l }),
        };
    }
    // A full event's extra fields (the editor), in Graph's terms.
    if let Value::Object(extra) = crate::event_edit::graph_body(&e.details, &e.time_zone) {
        for (k, v) in extra {
            body[k] = v;
        }
    }
    body
}

pub fn recipients(list: &[String]) -> Value {
    Value::Array(list.iter().map(|a| json!({ "emailAddress": { "address": a } })).collect())
}

/// What Graph's one-call send would be for a draft (`graph_send::draft_request` makes the same
/// message as a draft). Replies and forwards use the dedicated actions so Graph threads them
/// and quotes the original.
pub fn send_request(base: &str, reply_to: Option<&str>, d: &Draft) -> Result<(Method, String, Value)> {
    let html = d.html_body();
    let target = || reply_to.ok_or_else(|| AppError::Other("reply has no original message".into()));
    Ok(match d.kind {
        DraftKind::New => (
            Method::POST,
            format!("{base}/me/sendMail"),
            json!({
                "message": {
                    "subject": d.subject,
                    "body": { "contentType": "HTML", "content": html },
                    "toRecipients": recipients(&d.to),
                    "ccRecipients": recipients(&d.cc),
                    "bccRecipients": recipients(&d.bcc),
                },
                "saveToSentItems": true,
            }),
        ),
        DraftKind::Reply | DraftKind::ReplyAll => {
            let action = if d.kind == DraftKind::Reply { "reply" } else { "replyAll" };
            let mut body = json!({ "comment": html });
            if !d.to.is_empty() || !d.cc.is_empty() || !d.bcc.is_empty() {
                body["message"] = json!({ "toRecipients": recipients(&d.to), "ccRecipients": recipients(&d.cc), "bccRecipients": recipients(&d.bcc) });
            }
            (Method::POST, format!("{base}/me/messages/{}/{action}", target()?), body)
        }
        DraftKind::Forward => (
            Method::POST,
            format!("{base}/me/messages/{}/forward", target()?),
            json!({
                "comment": html,
                "message": { "toRecipients": recipients(&d.to), "ccRecipients": recipients(&d.cc), "bccRecipients": recipients(&d.bcc) },
            }),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{self, Db};

    #[test]
    fn a_new_event_whose_calendar_is_gone_is_a_failure_not_done() {
        let new = NewEvent { subject: "Picnic".into(), start: "2027-01-26".into(), end: "2027-01-27".into(), all_day: true, location: None, time_zone: "UTC".into(), calendar: Some("fam@g".into()), details: Default::default() };
        assert!(!Op::CreateEvent(new).is_about_something_there());
        assert!(Op::DeleteEvent { cancel: false, comment: None }.is_about_something_there());
        assert!(is_permanent(&AppError::Graph { status: 404, message: String::new() }), "so its placeholder goes and you hear of it");
    }

    #[test]
    fn op_json_round_trips() {
        let op = Op::Send(Draft { kind: DraftKind::ReplyAll, to: vec![], cc: vec!["a@b.c".into()], subject: String::new(), body: "hi".into(), send_at: None, reference_message_id: Some(7), ..Default::default() });
        let s = serde_json::to_string(&op).unwrap();
        assert!(s.contains(r#""type":"send""#));
        assert!(s.contains(r#""kind":"replyAll""#));
        assert_eq!(serde_json::from_str::<Op>(&s).unwrap(), op);
    }

    #[test]
    fn only_moves_to_the_users_own_folders_can_lose_their_destination() {
        assert_eq!(still_there("INBOX", "INBOX", Some("ARCHIVE")), Ok(()));
        assert_eq!(still_there("INBOX", "ARCHIVE", Some("ARCHIVE")), Err(Value::Null), "another PC moved it there");
        assert_eq!(still_there("INBOX", "TRASH", Some("ARCHIVE")), Err(json!({ OVERTAKEN: true })), "you deleted it meanwhile");
        // Queued by a version before this one.
        assert_eq!(serde_json::from_str::<Op>(r#"{"type":"move","destination":"inbox"}"#).unwrap(), Op::move_to("inbox"));
        let moves = |d: &str| Op::move_to(d).moves_to_custom_folder();
        for known in ["inbox", "archive", "deleteditems", "junkemail", crate::actions::SNOOZE_DEST] {
            assert!(!moves(known), "{known}");
        }
        assert!(moves("AAMkAGI2-clients"));
        assert!(!Op::SetRead { value: true }.moves_to_custom_folder());
    }

    #[test]
    fn a_message_put_back_on_the_server_isnt_taken_for_removed_by_the_sync_that_was_running() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let inbox = db::insert_folder(c, a, "INBOX", "inbox", "Inbox")?.id;
            for (op, kept) in [(Op::move_to("inbox"), 1), (Op::SetRead { value: true }, 0)] {
                db::upsert_message(c, a, inbox, &db::MessageUpsert { remote_id: "m".into(), received_at: Some("2026-10-01T10:00:00Z".into()), ..Default::default() })?;
                db::note_removed(c, inbox, "m")?;
                Settled::new().change_landed(c, a, "m", &op)?;
                db::finish_removals(c, a, &[], &Default::default(), true)?;
                assert_eq!(c.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get::<_, i64>(0))?, kept, "{op:?}");
            }
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn queue_respects_grace_cancel_and_busy_ids() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?;
            let now = enqueue(c, a.id, Some("m1"), &Op::SetRead { value: true }, Duration::ZERO)?;
            let later = enqueue(c, a.id, Some("m2"), &Op::move_to("archive"), Duration::from_secs(60))?;
            assert_eq!(busy_remote_ids(c, a.id)?, HashSet::from(["m1".to_string(), "m2".to_string()]));
            // A reply, maybe days ahead, doesn't change what it answers: sync still does.
            let reply = Draft { kind: DraftKind::Reply, to: vec!["p@x.com".into()], cc: vec![], subject: "Re".into(), body: "b".into(), send_at: None, reference_message_id: None, ..Default::default() };
            let reply = enqueue(c, a.id, Some("m3"), &Op::Send(reply), Duration::from_secs(60))?;
            assert!(!busy_remote_ids(c, a.id)?.contains("m3"));
            cancel(c, reply)?;

            let due = take_due(c)?.expect("first op is due");
            assert_eq!(due.id, now);
            assert!(take_due(c)?.is_none(), "second op is still in its grace period");
            assert!(!cancel(c, now)?, "in-flight ops can't be cancelled");
            assert!(cancel(c, later)?);
            assert_eq!(status(c)?.pending, 1);

            reset_inflight(c)?;
            assert_eq!(take_due(c)?.map(|r| r.id), Some(now));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn an_op_in_backoff_holds_back_later_changes_to_its_message_but_not_sends() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let flag = enqueue(c, a, Some("m1"), &Op::SetFlag { value: true }, Duration::ZERO)?;
            let unflag = enqueue(c, a, Some("m1"), &Op::SetFlag { value: false }, Duration::ZERO)?;
            let other = enqueue(c, a, Some("m2"), &Op::SetRead { value: true }, Duration::ZERO)?;
            // The flag failed and is waiting out its backoff.
            c.execute("UPDATE outbox SET not_before = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '+60 seconds') WHERE id = ?1", [flag])?;
            assert_eq!(take_due(c)?.map(|r| r.id), Some(other), "another message's op isn't held back");
            assert!(take_due(c)?.is_none(), "the unflag waits for the flag");
            let wait = next_due_in(c)?.expect("the flag is still pending");
            assert!(wait > Duration::from_secs(50), "the drain naps until the flag's backoff, not on the held-back unflag: {wait:?}");
            let reply_now = Draft { kind: DraftKind::Reply, to: vec!["p@x.com".into()], cc: vec![], subject: "Re".into(), body: "b".into(), send_at: None, reference_message_id: None, ..Default::default() };
            let reply_now = enqueue(c, a, Some("m1"), &Op::Send(reply_now), Duration::ZERO)?;
            assert_eq!(take_due(c)?.map(|r| r.id), Some(reply_now), "a reply isn't held back by a flag on its message");
            c.execute("DELETE FROM outbox WHERE id = ?1", [reply_now])?;

            c.execute("UPDATE outbox SET not_before = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?1", [flag])?;
            assert_eq!(take_due(c)?.map(|r| r.id), Some(flag));
            c.execute("DELETE FROM outbox WHERE id = ?1", [flag])?;
            assert_eq!(take_due(c)?.map(|r| r.id), Some(unflag));
            c.execute("DELETE FROM outbox WHERE id = ?1", [unflag])?;

            let reply = Draft { kind: DraftKind::Reply, to: vec!["p@x.com".into()], cc: vec![], subject: "Re".into(), body: "b".into(), send_at: None, reference_message_id: None, ..Default::default() };
            enqueue_at(c, a, Some("m3"), &Op::Send(reply), chrono::Utc::now() + chrono::Duration::days(1))?;
            let archive = enqueue(c, a, Some("m3"), &Op::move_to("archive"), Duration::ZERO)?;
            assert_eq!(take_due(c)?.map(|r| r.id), Some(archive), "a reply scheduled for tomorrow doesn't hold up archiving its message");

            // A mailbox full of read marks doesn't hold up a message.
            let read = enqueue(c, a, Some("m4"), &Op::SetRead { value: true }, Duration::ZERO)?;
            let send = Draft { kind: DraftKind::New, to: vec!["p@x.com".into()], cc: vec![], subject: "Hi".into(), body: "b".into(), send_at: None, reference_message_id: None, ..Default::default() };
            let send = enqueue(c, a, None, &Op::Send(send), Duration::ZERO)?;
            assert_eq!([take_due(c)?.map(|r| r.id), take_due(c)?.map(|r| r.id)], [Some(send), Some(read)]);

            // Screening's moves start the outbox once, not after every sync while they fail.
            assert!(!newly_screened(c)?);
            let moved = enqueue(c, a, Some("m5"), &Op::move_from("INBOX", "archive"), Duration::ZERO)?;
            assert!(newly_screened(c)? && screened(c, a, "m5")? && !screened(c, a, "m4")?);
            c.execute("UPDATE outbox SET attempts = 1 WHERE id = ?1", [moved])?;
            assert!(!newly_screened(c)? && screened(c, a, "m5")?);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn event_changes_keep_their_order_across_a_series_and_its_occurrences() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            for id in ["occ1", "occ2"] {
                let v = serde_json::json!({
                    "id": id, "type": "occurrence", "seriesMasterId": "master", "subject": "Standup",
                    "start": { "dateTime": "2026-10-27T22:00:00.0000000", "timeZone": "UTC" },
                    "end": { "dateTime": "2026-10-27T22:15:00.0000000", "timeZone": "UTC" },
                });
                crate::calendar::upsert_event(c, a, &crate::calendar::parse_event(&v).unwrap())?;
            }
            // Accept the series, decline one occurrence, delete another (gone locally at once).
            crate::calendar::respond(c, a, "master", Rsvp::Accept)?;
            crate::calendar::respond(c, a, "occ1", Rsvp::Decline)?;
            crate::calendar::remove(c, a, "occ2", false, None)?;
            let series: Vec<Option<String>> = c.prepare("SELECT series_id FROM outbox ORDER BY id")?
                .query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            assert_eq!(series, vec![Some("master".to_string()); 3], "a deleted occurrence still knows its series");
            let mail = enqueue(c, a, Some("m1"), &Op::SetRead { value: true }, Duration::ZERO)?;

            // The accept waits out a backoff: the occurrence changes wait with it; mail doesn't.
            c.execute("UPDATE outbox SET not_before = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '+60 seconds') WHERE remote_id = 'master'", [])?;
            assert_eq!(take_due(c)?.map(|r| r.id), Some(mail));
            assert!(take_due(c)?.is_none(), "the decline doesn't overtake the series accept");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn sends_wait_in_the_queue_until_due_and_can_be_taken_back() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let draft = |send_at: Option<&str>| Draft {
                kind: DraftKind::New, to: vec!["p@x.com".into()], cc: vec![], subject: "Hi".into(), body: "b".into(),
                send_at: send_at.map(String::from), ..Default::default()
            };
            let later = chrono::Utc::now() + chrono::Duration::hours(20);
            let undo_window = enqueue(c, a, None, &Op::Send(draft(None)), Duration::from_secs(10))?;
            let scheduled = enqueue_at(c, a, None, &Op::Send(draft(Some(&later.to_rfc3339()))), later)?;
            assert!(take_due(c)?.is_none(), "nothing is due yet");
            assert_eq!(status(c)?.pending, 0, "waiting sends aren't unsynced changes");

            let all = queued_sends(c, false)?;
            assert_eq!(all.iter().map(|q| q.id).collect::<Vec<_>>(), vec![undo_window, scheduled]);
            assert_eq!(queued_sends(c, true)?.iter().map(|q| q.id).collect::<Vec<_>>(), vec![scheduled]);
            assert!(all[1].send_at.starts_with(&later.format("%Y-%m-%dT%H:%M").to_string()));
            assert_eq!(sends_in_progress(c)?, 1, "the undo-window send, not the scheduled one");

            let back = take_send(c, undo_window)?.expect("still queued");
            assert_eq!(back.draft.subject, "Hi");
            assert!(take_send(c, undo_window)?.is_none(), "already taken");
            assert_eq!(sends_in_progress(c)?, 0);

            // Once it's in flight it can't be taken back.
            c.execute("UPDATE outbox SET not_before = '2000-01-01T00:00:00.000Z' WHERE id = ?1", [scheduled])?;
            assert_eq!(take_due(c)?.map(|r| r.id), Some(scheduled));
            assert_eq!(sends_in_progress(c)?, 1, "a send going out right now counts");
            assert!(take_send(c, scheduled)?.is_none());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_send_waiting_for_another_attempt_can_be_taken_back_only_if_it_cant_have_gone() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let send = || Op::Send(Draft { to: vec!["p@x.com".into()], subject: "Hi".into(), ..Default::default() });
            let queue = |c: &Connection, server_draft: &str| -> Result<i64> {
                let id = enqueue(c, a, None, &send(), Duration::from_secs(60))?;
                c.execute("UPDATE outbox SET server_draft = ?2, attempts = 1 WHERE id = ?1", params![id, server_draft])?;
                Ok(id)
            };
            let asked = queue(c, r#"{"draft":"D1","own":true,"askedAt":"2026-12-29T01:00:00.000Z"}"#)?;
            let half_built = queue(c, r#"{"draft":"D2","own":true}"#)?;
            let yours = queue(c, r#"{"draft":"D3","own":false}"#)?;
            // A draft sync leaves the ones made for a send alone.
            assert_eq!(crate::graph_send::drafts_on_their_way(c, a)?, HashSet::from(["D1".to_string(), "D2".to_string()]));

            assert!(take_send(c, asked)?.is_none(), "it may have gone");
            assert!(take_send(c, half_built)?.is_some());
            assert!(take_send(c, yours)?.is_some());
            assert_eq!(drafts_being_deleted(c, a)?, HashSet::from(["D2".to_string()]), "the half-built one goes from the server");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn create_event_bodies() {
        let timed = NewEvent {
            subject: "Lunch".into(), start: "2026-10-30T02:00:00Z".into(), end: "2026-10-30T02:30:00Z".into(),
            all_day: false, location: Some("Café".into()), time_zone: "Australia/Sydney".into(), calendar: None, details: Default::default(),
        };
        let b = create_body(&timed);
        assert_eq!(b["start"], json!({ "dateTime": "2026-10-30T02:00:00", "timeZone": "UTC" }));
        assert_eq!(b["location"]["displayName"], "Café");
        let all_day = NewEvent { start: "2026-11-06".into(), end: "2026-11-07".into(), all_day: true, location: None, ..timed };
        let b = create_body(&all_day);
        assert_eq!(b["start"], json!({ "dateTime": "2026-11-06T00:00:00", "timeZone": "Australia/Sydney" }));
        assert_eq!(b["isAllDay"], true);
        assert!(b.get("location").is_none());
    }

    #[test]
    fn rsvp_ops_round_trip() {
        let op = Op::Respond { response: Rsvp::Tentative };
        let s = serde_json::to_string(&op).unwrap();
        assert_eq!(s, r#"{"type":"respond","response":"tentative"}"#);
        assert_eq!(serde_json::from_str::<Op>(&s).unwrap(), op);
        assert_eq!(Rsvp::Tentative.action(), "tentativelyAccept");
        assert_eq!(Rsvp::Decline.status(), "declined");
    }

    #[test]
    fn builds_send_requests() {
        let d = Draft { kind: DraftKind::Forward, to: vec!["sam@x.com".into()], cc: vec![], subject: String::new(), body: "fyi <b>".into(), send_at: None, reference_message_id: None, ..Default::default() };
        let (m, url, body) = send_request("https://g", Some("R1"), &d).unwrap();
        assert_eq!(m, Method::POST);
        assert_eq!(url, "https://g/me/messages/R1/forward");
        assert_eq!(body["message"]["toRecipients"][0]["emailAddress"]["address"], "sam@x.com");
        assert!(body["comment"].as_str().unwrap().contains("fyi &lt;b&gt;"));
        // Cc and Bcc go with every kind of message.
        let d = Draft { cc: vec!["c@x.com".into()], bcc: vec!["hidden@x.com".into()], ..d };
        let (_, _, body) = send_request("https://g", Some("R1"), &d).unwrap();
        assert_eq!(body["message"]["ccRecipients"][0]["emailAddress"]["address"], "c@x.com");
        assert_eq!(body["message"]["bccRecipients"][0]["emailAddress"]["address"], "hidden@x.com");
        let (_, _, body) = send_request("https://g", None, &Draft { kind: DraftKind::New, ..d.clone() }).unwrap();
        assert_eq!(body["message"]["bccRecipients"][0]["emailAddress"]["address"], "hidden@x.com");
        let (_, _, body) = send_request("https://g", Some("R1"), &Draft { kind: DraftKind::Reply, to: vec![], cc: vec![], ..d.clone() }).unwrap();
        assert_eq!(body["message"]["bccRecipients"][0]["emailAddress"]["address"], "hidden@x.com");
        // Rich text is sent as written (sanitized); without it, the plain text is converted.
        let (_, _, body) = send_request("https://g", None, &Draft { kind: DraftKind::New, html: "<p><strong>Hi</strong></p>".into(), ..d.clone() }).unwrap();
        assert!(body["message"]["body"]["content"].as_str().unwrap().contains("<div><strong>Hi</strong></div>"));
        assert!(send_request("https://g", None, &Draft { kind: DraftKind::Reply, ..d }).is_err());
    }

    /// PeetMail with one archive and one send waiting, and nothing to reach the server with.
    fn cut_off(blob: Option<&[u8]>) -> (Core, i64) {
        // A port nothing listens on: refused at once, and nothing leaves this computer.
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let mut state = AppState::new(Db::open_in_memory().unwrap());
        state.http = reqwest::Client::builder().no_proxy().resolve("graph.microsoft.com", closed).build().unwrap();
        let account = state
            .db
            .with(|c| {
                let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
                c.execute("UPDATE accounts SET token_blob = ?2 WHERE id = ?1", params![a, blob])?;
                enqueue(c, a, Some("m1"), &Op::move_to("archive"), Duration::ZERO)?;
                enqueue(c, a, None, &Op::Send(Draft { to: vec!["p@x.com".into()], subject: "Hi".into(), body: "b".into(), ..Default::default() }), Duration::ZERO)?;
                Ok(a)
            })
            .unwrap();
        (Core::headless(state), account)
    }

    /// As many sync ticks as twenty minutes has, each with every backoff over.
    async fn twenty_minutes(core: &Core) -> (i64, i64, i64) {
        let state = core.state();
        for _ in 0..20 {
            state.db.with(|c| Ok(c.execute("UPDATE outbox SET not_before = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')", [])?)).unwrap();
            drain(core, state).await.unwrap();
        }
        state.db.with(|c| Ok(c.query_row("SELECT COUNT(*) FILTER (WHERE status = 'pending'), COUNT(*) FILTER (WHERE status = 'failed'), MAX(attempts) FROM outbox", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?)).unwrap()
    }

    #[tokio::test]
    async fn nothing_waiting_is_given_up_while_offline() {
        let (core, account) = cut_off(Some(b"t"));
        let tokens = crate::auth::TokenSet { access_token: "t".into(), refresh_token: "r".into(), expires_at: chrono::Utc::now().timestamp() + 3600, scopes: None };
        core.state().remember_tokens(account, tokens).await;
        assert_eq!(twenty_minutes(&core).await, (2, 0, UNSENT_ATTEMPTS), "and there are tries left for when it's back");
    }

    #[tokio::test]
    async fn nothing_waiting_is_given_up_while_the_account_needs_signing_in_again() {
        let (core, _) = cut_off(None);
        assert_eq!(twenty_minutes(&core).await, (2, 0, UNSENT_ATTEMPTS));
    }
}
