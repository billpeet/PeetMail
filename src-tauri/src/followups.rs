//! "Remind me if nobody replies": a conversation comes back to the inbox at a time you pick,
//! unless someone has answered by then. Set on one you're reading (H) or on a message as you
//! send it (outbox.rs calls `sent` once it has gone).
//!
//! Unlike a snooze, nothing moves, here or on the server: the mail waiting for an answer is
//! mostly in Sent. The inbox lists conversations whose reminder has come up as well as what's
//! in it (`db::Scope::Inbox`), until you archive, delete, snooze or answer them.

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use crate::actions::UndoEntry;
use crate::db;
use crate::error::Result;
use crate::outbox::{Draft, DraftKind};

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Followup {
    pub until: String,
    /// The conversation's newest message when it was set, or when the message it was set on
    /// went out; anything later is a reply.
    pub since: String,
    /// When it came up. None: still waiting.
    pub fired_at: Option<String>,
}

/// What an action did to a conversation's reminder, for undo.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Change {
    pub conversation_id: String,
    pub before: Option<Followup>,
    pub after: Option<Followup>,
}

/// Puts a reminder back as it was before `change`, unless it has been changed again since
/// (by a message you sent, say). That it came up meanwhile doesn't count.
pub fn undo(conn: &Connection, account_id: i64, change: &Change) -> Result<()> {
    if is_as_left(conn, account_id, change)? {
        replace(conn, account_id, &change.conversation_id, change.before.as_ref())?;
    }
    Ok(())
}

/// Nobody has changed the reminder since.
pub fn is_as_left(conn: &Connection, account_id: i64, change: &Change) -> Result<bool> {
    let same = |a: &Followup, b: &Followup| a.until == b.until && a.since == b.since;
    Ok(match (get(conn, account_id, &change.conversation_id)?, &change.after) {
        (Some(now), Some(after)) => same(&now, after),
        (None, None) => true,
        _ => false,
    })
}

pub const REMOVED: &str = "Reminder removed";

/// Start of the subject of mail that isn't someone answering: out-of-office replies (Outlook
/// and Exchange, in the languages it's most often in) and delivery failures.
const AUTOMATIC: &[&str] = &[
    "automatic reply:", "auto:", "autoreply:", "auto-reply:", "out of office", "automatische antwort:", "réponse automatique", "respuesta automática",
    "risposta automatica", "resposta automática", "automatisch antwoord", "undeliverable:", "delivery status notification", "mail delivery failed",
    "returned mail:", "delayed:",
];

fn stamp(at: chrono::DateTime<chrono::Utc>) -> String {
    at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// Whether a stored time is later than `than`. As text, "10:00:00Z" is later than
/// "10:00:00.900Z".
fn later(at: &str, than: chrono::DateTime<chrono::Utc>) -> bool {
    chrono::DateTime::parse_from_rfc3339(at).is_ok_and(|t| t > than)
}

pub fn get(conn: &Connection, account_id: i64, conversation_id: &str) -> Result<Option<Followup>> {
    Ok(conn
        .query_row(
            "SELECT until, since, fired_at FROM followups WHERE account_id = ?1 AND conversation_id = ?2",
            params![account_id, conversation_id],
            |r| Ok(Followup { until: r.get(0)?, since: r.get(1)?, fired_at: r.get(2)? }),
        )
        .optional()?)
}

/// The conversation's newest message (row id, received at), outside Deleted Items and Junk.
fn newest(conn: &Connection, account_id: i64, conversation_id: &str) -> Result<Option<(i64, String)>> {
    Ok(db::conversation_row(conn, account_id, conversation_id)?.map(|t| (t.message_id, t.received_at)))
}

/// Sets a conversation's reminder to `f`, or removes it, and returns what it had. One that
/// has come up is at the top of the inbox; one that hasn't isn't.
pub fn replace(conn: &Connection, account_id: i64, conversation_id: &str, f: Option<&Followup>) -> Result<Option<Followup>> {
    let before = get(conn, account_id, conversation_id)?;
    if let Some(at) = before.as_ref().and_then(|b| b.fired_at.as_ref()) {
        conn.execute(
            "UPDATE messages SET sort_at = received_at WHERE account_id = ?1 AND conversation_id = ?2 AND sort_at = ?3",
            params![account_id, conversation_id, at],
        )?;
    }
    let Some(f) = f else {
        conn.execute("DELETE FROM followups WHERE account_id = ?1 AND conversation_id = ?2", params![account_id, conversation_id])?;
        return Ok(before);
    };
    conn.execute(
        "INSERT INTO followups (account_id, conversation_id, until, since, fired_at) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (account_id, conversation_id) DO UPDATE SET until = excluded.until, since = excluded.since, fired_at = excluded.fired_at",
        params![account_id, conversation_id, f.until, f.since, f.fired_at],
    )?;
    if let (Some(at), Some((id, _))) = (&f.fired_at, newest(conn, account_id, conversation_id)?) {
        db::surface(conn, id, at)?;
    }
    Ok(before)
}

fn waiting(conn: &Connection, account_id: i64, conversation_id: &str, until: chrono::DateTime<chrono::Utc>) -> Result<Followup> {
    let since = newest(conn, account_id, conversation_id)?.map(|n| n.1).unwrap_or_default();
    Ok(Followup { until: stamp(until), since, fired_at: None })
}

/// Sets conversations' reminders, or removes them (`until` None), in one transaction.
/// Returns an entry for each one that changed.
pub fn set_many(conn: &mut Connection, targets: &[(i64, String)], until: Option<chrono::DateTime<chrono::Utc>>) -> Result<Vec<UndoEntry>> {
    let tx = conn.transaction()?;
    let mut out = Vec::new();
    for (account_id, conversation_id) in targets {
        let f = until.map(|at| waiting(&tx, *account_id, conversation_id, at)).transpose()?;
        let before = replace(&tx, *account_id, conversation_id, f.as_ref())?;
        if f.is_some() || before.is_some() {
            let label = if f.is_some() { "Reminder set" } else { REMOVED };
            out.push(UndoEntry { label: label.into(), account_id: *account_id, before: vec![], ops: vec![], snooze: None, followup: Some(Change { conversation_id: conversation_id.clone(), before, after: f }), ..UndoEntry::default() });
        }
    }
    crate::actions::note_after(&tx, &mut out)?;
    tx.commit()?;
    Ok(out)
}

/// Gives a conversation's reminder another time, still waiting for the same reply.
pub fn put_off(conn: &Connection, account_id: i64, conversation_id: &str, f: Followup, until: chrono::DateTime<chrono::Utc>) -> Result<Change> {
    let after = Followup { until: stamp(until), since: f.since.clone(), fired_at: None };
    replace(conn, account_id, conversation_id, Some(&after))?;
    Ok(Change { conversation_id: conversation_id.into(), before: Some(f), after: Some(after) })
}

/// A message went out. `response`: what the server said, which for a message with a reminder
/// has its conversation. `times`: when it was meant to go, and when it did. Answering a
/// conversation that had come up settles it (not if the answer had gone before that, which can
/// come out late). Returns whether any reminder changed.
pub fn sent(conn: &Connection, account_id: i64, d: &Draft, response: &Value, times: Times) -> Result<bool> {
    let answers: Option<String> = match d.reference_message_id.filter(|_| d.kind != DraftKind::New) {
        Some(id) => conn.query_row("SELECT conversation_id FROM messages WHERE id = ?1 AND account_id = ?2", params![id, account_id], |r| r.get(0)).optional()?,
        None => None,
    };
    let mut changed = false;
    if let Some(c) = &answers
        && get(conn, account_id, c)?.and_then(|f| f.fired_at).is_some_and(|fired| !later(&fired, times.went)) {
        replace(conn, account_id, c, None)?;
        changed = true;
    }
    let Some(at) = d.remind_at.as_deref().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()) else { return Ok(changed) };
    let told = response["conversationId"].as_str().or(response["threadId"].as_str()).map(String::from);
    let Some(conversation_id) = told.or(answers) else {
        log::warn!("sent, but its conversation isn't known, so there's no reminder");
        return Ok(changed);
    };
    // Known to have gone only now, and you've written there again since: that one's waiting.
    if get(conn, account_id, &conversation_id)?.is_some_and(|f| later(&f.since, times.went)) {
        return Ok(changed);
    }
    // Only what comes after it is an answer to it, not what had come in before it went.
    let until = times.remind_at(at.with_timezone(&chrono::Utc));
    replace(conn, account_id, &conversation_id, Some(&Followup { until: stamp(until), since: stamp(times.went), fired_at: None }))?;
    Ok(true)
}

/// When a message was meant to go out, and when it did.
#[derive(Debug, Clone, Copy)]
pub struct Times {
    pub planned: chrono::DateTime<chrono::Utc>,
    pub went: chrono::DateTime<chrono::Utc>,
}

impl Times {
    /// When to bring it up. One held up (offline, the PC off) past the time picked gives
    /// people as long to answer as it would have.
    fn remind_at(self, picked: chrono::DateTime<chrono::Utc>) -> chrono::DateTime<chrono::Utc> {
        if picked > self.went { picked } else { self.went + (picked - self.planned).max(chrono::Duration::hours(1)) }
    }
}

/// What `check` did: (account, conversation) pairs.
#[derive(Debug, Default, PartialEq)]
pub struct Checked {
    /// Came up: nobody has replied.
    pub fired: Vec<(i64, String)>,
    /// Settled: someone replied, or you wrote again once it had come up.
    pub settled: Vec<(i64, String)>,
}

fn pairs(conn: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<Vec<(i64, String)>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map(params, |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Drops the reminders that have been answered and brings up the ones that are due. Run every
/// second, so it stops at once when there are none.
pub fn check(conn: &mut Connection) -> Result<Checked> {
    if !conn.query_row("SELECT EXISTS (SELECT 1 FROM followups)", [], |r| r.get(0))? {
        return Ok(Checked::default());
    }
    let tx = conn.transaction()?;
    let automatic = AUTOMATIC.iter().map(|s| format!("lower(m.subject) LIKE '{s}%'")).collect::<Vec<_>>().join(" OR ");
    let settled = pairs(
        &tx,
        &format!(
            "SELECT fu.account_id, fu.conversation_id FROM followups fu JOIN accounts a ON a.id = fu.account_id
             WHERE EXISTS (
               SELECT 1 FROM messages m JOIN folders f ON f.id = m.folder_id
               WHERE m.account_id = fu.account_id AND m.conversation_id = fu.conversation_id AND (
                 (substr(m.received_at, 1, 19) > substr(fu.since, 1, 19) AND COALESCE(f.role, '') NOT IN ('sentitems', 'deleteditems', '{junk}')
                   AND lower(COALESCE(m.from_address, '')) <> lower(a.email) AND NOT ({automatic}))
                 OR (f.role = 'sentitems' AND substr(m.received_at, 1, 19) > substr(fu.fired_at, 1, 19))))",
            junk = db::JUNK_ROLE
        ),
        [],
    )?;
    for (account_id, conversation_id) in &settled {
        replace(&tx, *account_id, conversation_id, None)?;
    }
    // Not while it's snoozed: it comes up once that's over.
    let due = pairs(
        &tx,
        "SELECT fu.account_id, fu.conversation_id FROM followups fu JOIN accounts a ON a.id = fu.account_id
         WHERE fu.fired_at IS NULL AND fu.until <= ?1 AND a.mail_checked_at >= fu.until
           AND NOT EXISTS (SELECT 1 FROM snoozes s WHERE s.account_id = fu.account_id AND s.conversation_id = fu.conversation_id)
         ORDER BY fu.until",
        [stamp(chrono::Utc::now())],
    )?;
    let mut fired = Vec::new();
    for (account_id, conversation_id) in due {
        if fire(&tx, account_id, &conversation_id)? {
            fired.push((account_id, conversation_id));
        }
    }
    tx.commit()?;
    Ok(Checked { fired, settled })
}

/// How long a reminder waits for its conversation to be here.
const GONE_AFTER: chrono::Duration = chrono::Duration::days(7);

/// Brings a waiting conversation up now. False if it isn't waiting, or isn't here: a message
/// just sent may not have come back from the server yet, but one gone for days is gone, and
/// so is its reminder.
pub fn fire(conn: &Connection, account_id: i64, conversation_id: &str) -> Result<bool> {
    let Some(f) = get(conn, account_id, conversation_id)?.filter(|f| f.fired_at.is_none()) else { return Ok(false) };
    let now = chrono::Utc::now();
    if newest(conn, account_id, conversation_id)?.is_none() {
        if f.until < stamp(now - GONE_AFTER) {
            replace(conn, account_id, conversation_id, None)?;
        }
        return Ok(false);
    }
    replace(conn, account_id, conversation_id, Some(&Followup { fired_at: Some(stamp(now)), ..f }))?;
    Ok(true)
}

/// Conversations waiting for a reply, soonest due first: (account, conversation, until). Not
/// snoozed ones: those are listed as that.
pub fn list_waiting(conn: &Connection) -> Result<Vec<(i64, String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT account_id, conversation_id, until FROM followups fu WHERE fired_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM snoozes s WHERE s.account_id = fu.account_id AND s.conversation_id = fu.conversation_id)
         ORDER BY until",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Who a conversation is waiting to hear from: who your last message in it went to
/// ("Priya Nair", "Priya Nair +2"). None if you haven't written in it.
pub fn waiting_on(conn: &Connection, account_id: i64, conversation_id: &str) -> Result<Option<String>> {
    let to: Option<String> = conn
        .query_row(
            "SELECT m.to_json FROM messages m JOIN folders f ON f.id = m.folder_id
             WHERE m.account_id = ?1 AND m.conversation_id = ?2 AND f.role = 'sentitems' ORDER BY m.received_at DESC LIMIT 1",
            params![account_id, conversation_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(to.as_deref().and_then(names))
}

/// The first person in a stored recipient list, and how many others.
pub fn names(list: &str) -> Option<String> {
    let people: Vec<Value> = serde_json::from_str(list).unwrap_or_default();
    let name = |p: &Value| ["name", "address"].iter().find_map(|k| p[*k].as_str().filter(|s| !s.trim().is_empty()).map(String::from));
    people.first().and_then(name).map(|n| if people.len() > 1 { format!("{n} +{}", people.len() - 1) } else { n })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::{self, Action, UndoGroup};
    use crate::db::{Db, Mailbox, MessageUpsert};
    use crate::query::compile;
    use serde_json::json;

    const ME: &str = "boris@x.com";

    fn message(c: &Connection, a: i64, (folder, conv): (&str, &str), id: &str, from: &str, subject: &str, at: &str) {
        let folder = db::folder_by_role(c, a, folder).unwrap().unwrap().id;
        db::upsert_message(c, a, folder, &MessageUpsert {
            remote_id: id.into(),
            conversation_id: Some(conv.into()),
            from_address: Some(from.into()),
            to_json: Some(r#"[{"name":"Priya Nair","address":"priya@x.com"},{"name":null,"address":"sam@x.com"}]"#.into()),
            subject: Some(subject.into()),
            received_at: Some(at.into()),
            is_read: Some(true),
            ..Default::default()
        })
        .unwrap();
    }

    /// A question sent on the 1st ("q"), an answered exchange in the inbox ("chat"), and the
    /// account's mail checked just now.
    fn seed() -> (Db, i64) {
        let db = Db::open_in_memory().unwrap();
        let a = db
            .with(|c| {
                let a = db::upsert_account(c, "microsoft", ME, None, b"t")?.id;
                for (role, name) in [("inbox", "Inbox"), ("sentitems", "Sent"), ("archive", "Archive"), ("deleteditems", "Deleted"), ("junkemail", "Junk")] {
                    db::insert_folder(c, a, role, role, name)?;
                }
                message(c, a, ("sentitems", "q"), "q1", ME, "Quote?", "2026-10-01T10:00:00Z");
                message(c, a, ("inbox", "chat"), "c1", "sam@x.com", "Lunch", "2026-10-02T10:00:00Z");
                db::set_mail_checked(c, a, chrono::Utc::now())?;
                Ok(a)
            })
            .unwrap();
        (db, a)
    }

    fn remind(c: &mut Connection, a: i64, conv: &str) -> Vec<UndoEntry> {
        set_many(c, &[(a, conv.into())], Some(chrono::Utc::now() + chrono::Duration::hours(1))).unwrap()
    }

    /// Went when it was meant to.
    fn on_time(at: &str) -> Times {
        let at = at.parse().unwrap();
        Times { planned: at, went: at }
    }

    fn make_due(c: &Connection) {
        c.execute("UPDATE followups SET until = '2026-11-01T00:00:00.000Z' WHERE fired_at IS NULL", []).unwrap();
    }

    fn list(c: &Connection, m: Mailbox) -> Vec<String> {
        db::list_threads(c, m.scope(), &compile(""), None, 10).unwrap().into_iter().map(|t| t.conversation_id).collect()
    }

    fn undo(c: &mut Connection, entries: Vec<UndoEntry>) {
        actions::undo_group(c, &UndoGroup { label: String::new(), entries, rules: vec![] }).unwrap();
    }

    #[test]
    fn mail_nobody_answered_comes_to_the_top_of_the_inbox_and_stays_in_sent() {
        let (db, a) = seed();
        db.with(|c| {
            remind(c, a, "q");
            assert_eq!(check(c)?, Checked::default(), "not due yet");
            assert_eq!(list(c, Mailbox::Inbox), ["chat"]);
            make_due(c);
            assert_eq!(check(c)?.fired, [(a, "q".to_string())]);
            assert_eq!(check(c)?, Checked::default(), "once");
            assert_eq!(list(c, Mailbox::Inbox), ["q", "chat"]);
            assert_eq!(list(c, Mailbox::Sent), ["q"]);
            assert_eq!(db::count_threads(c, Mailbox::Inbox.scope(), &compile(""))?, (2, 0));
            let row = &db::list_threads(c, Mailbox::Inbox.scope(), &compile(""), None, 10)?[0];
            assert!(row.no_reply);
            assert_eq!(row.sent_to.as_deref(), Some("Priya Nair +1"));
            let toasts = crate::notify::no_reply_toasts(c, &[(a, "q".into())])?;
            assert_eq!((toasts[0].title.as_str(), toasts[0].body.as_str()), ("No reply: Quote?", "Nothing back from Priya Nair +1 yet"));
            let queued: i64 = c.query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get(0))?;
            assert_eq!(queued, 0, "nothing to do on the server");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_reply_settles_it_but_an_out_of_office_or_your_own_mail_doesnt() {
        let (db, a) = seed();
        db.with(|c| {
            remind(c, a, "q");
            message(c, a, ("inbox", "q"), "q2", "priya@x.com", "Automatic reply: Quote?", "2026-10-01T10:00:05Z");
            message(c, a, ("sentitems", "q"), "q3", ME, "RE: Quote?", "2026-10-03T10:00:00Z");
            message(c, a, ("junkemail", "q"), "q4", "x@spam.example", "RE: Quote?", "2026-10-03T11:00:00Z");
            assert_eq!(check(c)?, Checked::default());
            // Archived by a rule or on the phone before PeetMail saw it: still a reply.
            message(c, a, ("archive", "q"), "q5", "priya@x.com", "RE: Quote?", "2026-10-04T10:00:00Z");
            assert_eq!(check(c)?.settled, [(a, "q".to_string())]);
            assert_eq!(get(c, a, "q")?, None);

            // Set on a conversation someone wrote in last: that message isn't the reply.
            remind(c, a, "chat");
            assert_eq!(check(c)?, Checked::default());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn it_waits_for_a_sync_since_it_was_due() {
        let (db, a) = seed();
        db.with(|c| {
            remind(c, a, "q");
            make_due(c);
            db::set_mail_checked(c, a, "2026-10-31T23:59:59Z".parse().unwrap())?;
            assert_eq!(check(c)?, Checked::default(), "a reply may be waiting on the server");
            db::set_mail_checked(c, a, "2026-11-01T00:00:00Z".parse().unwrap())?;
            assert_eq!(check(c)?.fired.len(), 1);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn archiving_takes_it_out_of_the_inbox_and_undo_brings_it_back() {
        let (db, a) = seed();
        db.with(|c| {
            remind(c, a, "chat");
            // Still waiting: archiving is what you do with it meanwhile.
            actions::apply(c, a, "chat", Action::Archive)?;
            assert_eq!(list(c, Mailbox::Done), ["chat"]);
            make_due(c);
            check(c)?;
            assert_eq!(list(c, Mailbox::Inbox), ["chat"]);
            assert!(list(c, Mailbox::Done).is_empty(), "in one of the two");

            let done = actions::apply(c, a, "chat", Action::Archive)?;
            assert_eq!(done.label, REMOVED, "it was archived already");
            assert!(list(c, Mailbox::Inbox).is_empty());
            assert_eq!(list(c, Mailbox::Done), ["chat"]);
            let row = &db::list_threads(c, Mailbox::Done.scope(), &compile(""), None, 10)?[0];
            assert_eq!(row.sort_at, row.received_at, "back in its place in Done");
            undo(c, vec![done]);
            assert_eq!(list(c, Mailbox::Inbox), ["chat"]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn deleting_drops_one_still_waiting() {
        let (db, a) = seed();
        db.with(|c| {
            for action in [Action::Trash, Action::Spam] {
                remind(c, a, "chat");
                let entries = actions::apply_many(c, &[(a, "chat".into())], action, None)?;
                assert_eq!(get(c, a, "chat")?, None, "{action:?}");
                undo(c, entries);
                assert!(get(c, a, "chat")?.is_some(), "{action:?} undone");
                assert_eq!(list(c, Mailbox::Inbox), ["chat"]);
            }
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn snoozing_puts_it_off() {
        let (db, a) = seed();
        db.with(|c| {
            // Both came up in the same instant, so in either order.
            let inbox = |c: &Connection| {
                let mut l = list(c, Mailbox::Inbox);
                l.sort();
                l
            };
            let later = chrono::Utc::now() + chrono::Duration::hours(5);
            remind(c, a, "q");
            remind(c, a, "chat");
            make_due(c);
            assert_eq!(check(c)?.fired.len(), 2);
            // Only in Sent: the reminder takes the new time.
            let e = actions::snooze(c, a, "q", later, None)?;
            assert_eq!(list(c, Mailbox::Inbox), ["chat"]);
            let f = get(c, a, "q")?.unwrap();
            assert_eq!((f.fired_at, f.until, f.since.as_str()), (None, stamp(later), "2026-10-01T10:00:00Z"));
            undo(c, vec![e]);
            assert_eq!(inbox(c), ["chat", "q"]);
            // In the inbox: an ordinary snooze, which brings it back.
            let e = actions::snooze(c, a, "chat", later, None)?;
            assert_eq!(list(c, Mailbox::Inbox), ["q"]);
            assert_eq!(get(c, a, "chat")?, None);
            undo(c, vec![e]);
            assert_eq!(inbox(c), ["chat", "q"]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn one_that_is_snoozed_too_waits_for_that() {
        let (db, a) = seed();
        db.with(|c| {
            remind(c, a, "chat");
            actions::snooze(c, a, "chat", chrono::Utc::now() + chrono::Duration::hours(5), None)?;
            make_due(c);
            assert_eq!(check(c)?, Checked::default());
            let snoozed = actions::list_snoozed(c)?;
            assert_eq!(snoozed.iter().map(|s| s.if_no_reply).collect::<Vec<_>>(), [false], "listed once");
            actions::wake(c, Some((a, "chat")))?;
            assert_eq!(check(c)?.fired.len(), 1);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn the_snoozed_view_lists_what_is_waiting_by_time() {
        let (db, a) = seed();
        db.with(|c| {
            actions::snooze(c, a, "chat", chrono::Utc::now() + chrono::Duration::hours(5), None)?;
            remind(c, a, "q");
            let rows = actions::list_snoozed(c)?;
            assert_eq!(rows.iter().map(|s| (s.thread.conversation_id.as_str(), s.if_no_reply)).collect::<Vec<_>>(), [("q", true), ("chat", false)]);
            assert_eq!(rows[0].thread.sent_to.as_deref(), Some("Priya Nair +1"));
            assert!(fire(c, a, "q")?, "u brings it back now");
            assert_eq!(list(c, Mailbox::Inbox), ["q"]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_sent_message_starts_waiting_in_the_conversation_the_server_put_it_in() {
        let (db, a) = seed();
        db.with(|c| {
            let at = "2026-12-01T08:00:00.000Z";
            let went = on_time("2026-11-20T08:00:00Z");
            let new = Draft { remind_at: Some(at.into()), ..Default::default() };
            assert!(sent(c, a, &new, &json!({ "conversationId": "graph" }), went)?);
            assert!(sent(c, a, &new, &json!({ "id": "1", "threadId": "gmail" }), went)?);
            for conv in ["graph", "gmail"] {
                assert_eq!(get(c, a, conv)?, Some(Followup { until: at.into(), since: "2026-11-20T08:00:00.000Z".into(), fired_at: None }));
            }
            // It hasn't been synced yet: nothing to say about it, and it isn't dropped.
            assert_eq!(actions::list_snoozed(c)?.len(), 0);
            assert_eq!(check(c)?.settled, []);
            assert!(!sent(c, a, &Draft::default(), &Value::Null, went)?);

            // Writing again in one that has come up settles it, unless that sets another.
            let id = db::conversation_row(c, a, "q")?.unwrap().message_id;
            let nudge = Draft { kind: DraftKind::ReplyAll, reference_message_id: Some(id), ..Default::default() };
            remind(c, a, "q");
            assert!(!sent(c, a, &nudge, &Value::Null, went)?, "still waiting: keeps waiting");
            make_due(c);
            check(c)?;
            assert!(!sent(c, a, &nudge, &Value::Null, went)?, "it had gone before that, and nobody answered it");
            assert!(get(c, a, "q")?.unwrap().fired_at.is_some());
            let now = chrono::Utc::now();
            assert!(sent(c, a, &nudge, &Value::Null, Times { planned: now, went: now })?);
            assert_eq!(get(c, a, "q")?, None);
            assert!(sent(c, a, &Draft { remind_at: Some(at.into()), ..nudge }, &json!({ "conversationId": "q" }), went)?);
            assert_eq!(get(c, a, "q")?.unwrap().since, "2026-11-20T08:00:00.000Z");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn writing_again_in_another_app_settles_one_that_has_come_up() {
        let (db, a) = seed();
        db.with(|c| {
            remind(c, a, "q");
            make_due(c);
            check(c)?;
            message(c, a, ("sentitems", "q"), "q2", ME, "RE: Quote?", &stamp(chrono::Utc::now() + chrono::Duration::seconds(5)));
            assert_eq!(check(c)?.settled, [(a, "q".to_string())]);
            assert_eq!(list(c, Mailbox::Inbox), ["chat"]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn mail_with_a_reminder_is_kept_past_the_mail_window() {
        let (db, a) = seed();
        db.with(|c| {
            let sent = db::folder_by_role(c, a, "sentitems")?.unwrap().id;
            remind(c, a, "q");
            assert_eq!(db::prune_older_than(c, sent, "2026-12-01T00:00:00Z")?, 0);
            set_many(c, &[(a, "q".into())], None)?;
            assert_eq!(db::prune_older_than(c, sent, "2026-12-01T00:00:00Z")?, 1);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn in_the_snoozed_view_only_the_reminder_changes() {
        let (db, a) = seed();
        db.with(|c| {
            // Waiting for a reply, and in the inbox as well.
            remind(c, a, "chat");
            let until = get(c, a, "chat")?.unwrap().until;
            let later = chrono::Utc::now() + chrono::Duration::hours(5);
            let entries = actions::snooze_again(c, &[(a, "chat".into())], later)?;
            assert_eq!(get(c, a, "chat")?.unwrap().until, stamp(later));
            assert_eq!(list(c, Mailbox::Inbox), ["chat"], "not hidden");
            undo(c, entries);
            assert_eq!(get(c, a, "chat")?.unwrap().until, until);

            let entries = actions::apply_many(c, &[(a, "chat".into())], Action::ArchiveSnoozed, None)?;
            assert_eq!((entries[0].label.as_str(), get(c, a, "chat")?), (REMOVED, None));
            assert_eq!(list(c, Mailbox::Inbox), ["chat"], "not archived");
            undo(c, entries);
            assert!(get(c, a, "chat")?.is_some());

            // Snoozed as well: that's what is listed, so that's what changes.
            actions::snooze(c, a, "chat", later, None)?;
            actions::snooze_again(c, &[(a, "chat".into())], later + chrono::Duration::hours(1))?;
            assert_eq!(get(c, a, "chat")?.unwrap().until, until);
            actions::apply(c, a, "chat", Action::ArchiveSnoozed)?;
            assert_eq!(get(c, a, "chat")?, None);
            assert_eq!(list(c, Mailbox::Done), ["chat"]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn mail_that_came_in_before_yours_went_isnt_an_answer_to_it() {
        let (db, a) = seed();
        db.with(|c| {
            let nudge = Draft { remind_at: Some("2099-01-01T08:00:00.000Z".into()), ..Default::default() };
            // Priya wrote at 9:00, which hadn't been synced when yours went at 9:05.
            sent(c, a, &nudge, &json!({ "conversationId": "q" }), on_time("2026-10-05T09:05:00Z"))?;
            message(c, a, ("inbox", "q"), "q2", "priya@x.com", "One more thing", "2026-10-05T09:00:00Z");
            assert_eq!(check(c)?, Checked::default());
            message(c, a, ("inbox", "q"), "q3", "priya@x.com", "RE: Quote?", "2026-10-05T09:06:00Z");
            assert_eq!(check(c)?.settled, [(a, "q".to_string())]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_message_that_went_late_leaves_as_long_to_answer() {
        let (db, a) = seed();
        db.with(|c| {
            let went = chrono::Utc::now() - chrono::Duration::minutes(1);
            let hours = |n| chrono::Duration::hours(n);
            let send = |c: &Connection, planned, picked| -> Result<String> {
                let d = Draft { remind_at: Some(stamp(picked)), ..Default::default() };
                sent(c, a, &d, &json!({ "conversationId": "new" }), Times { planned, went })?;
                Ok(get(c, a, "new")?.unwrap().until)
            };
            assert_eq!(send(c, went - hours(30), went + hours(2))?, stamp(went + hours(2)), "the time picked is still ahead");
            assert_eq!(send(c, went - hours(30), went - hours(6))?, stamp(went + hours(24)));
            // Mail checked before it went doesn't say anything, and it isn't here yet either.
            assert_eq!(check(c)?, Checked::default());
            assert!(get(c, a, "new")?.is_some());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_due_reminder_waits_a_few_days_for_its_mail_to_be_here() {
        let (db, a) = seed();
        db.with(|c| {
            let sent_at = chrono::Utc::now() - chrono::Duration::days(3);
            let set = |c: &Connection, until| replace(c, a, "new", Some(&Followup { until: stamp(until), since: stamp(sent_at), fired_at: None }));
            set(c, sent_at + chrono::Duration::hours(1))?;
            assert_eq!(check(c)?, Checked::default());
            assert!(get(c, a, "new")?.is_some(), "the sent copy hasn't come in yet");
            message(c, a, ("sentitems", "new"), "n1", ME, "Hello?", &stamp(sent_at));
            assert_eq!(check(c)?.fired, [(a, "new".to_string())]);
            c.execute("DELETE FROM messages WHERE remote_id = 'n1'", [])?;
            set(c, sent_at - chrono::Duration::days(5))?;
            check(c)?;
            assert_eq!(get(c, a, "new")?, None, "gone for good");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn undo_leaves_a_reminder_set_since_alone() {
        let (db, a) = seed();
        db.with(|c| {
            let set = remind(c, a, "q");
            let removed = set_many(c, &[(a, "q".into())], None)?;
            let d = Draft { remind_at: Some("2099-01-01T08:00:00.000Z".into()), ..Default::default() };
            sent(c, a, &d, &json!({ "conversationId": "q" }), on_time("2026-10-05T09:05:00Z"))?;
            let now = get(c, a, "q")?;
            undo(c, removed);
            assert_eq!(get(c, a, "q")?, now);
            undo(c, set);
            assert_eq!(get(c, a, "q")?, now);

            // Coming up isn't another change: undo still takes it off.
            let set = remind(c, a, "chat");
            make_due(c);
            check(c)?;
            assert!(get(c, a, "chat")?.unwrap().fired_at.is_some());
            c.execute("UPDATE followups SET until = ?1 WHERE conversation_id = 'chat'", [set[0].followup.as_ref().unwrap().after.as_ref().unwrap().until.clone()])?;
            undo(c, set);
            assert_eq!(get(c, a, "chat")?, None);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_folder_that_keeps_failing_holds_reminders_back_for_a_day_at_most() {
        let (db, a) = seed();
        db.with(|c| {
            let checked = |c: &Connection| -> Result<String> { Ok(c.query_row("SELECT mail_checked_at FROM accounts", [], |r| r.get(0))?) };
            let day = |n: i64| "2026-10-01T10:00:00Z".parse::<chrono::DateTime<chrono::Utc>>().unwrap() + chrono::Duration::hours(24 * n);
            let partly = |c: &Connection, times: i64, at| (0..times).for_each(|_| db::set_mail_partly_checked(c, a, at).unwrap());
            db::set_mail_checked(c, a, day(0))?;
            partly(c, 50, day(0));
            assert_eq!(checked(c)?, stamp(day(0)), "over a day");
            partly(c, 1, day(1));
            assert_eq!(checked(c)?, stamp(day(1)));
            partly(c, 1, day(2));
            assert_eq!(checked(c)?, stamp(day(2)), "and from then on");

            // Days offline, then a few tries: that says nothing about the folder.
            db::set_mail_checked(c, a, day(3))?;
            partly(c, 1, day(3));
            partly(c, 1, day(9));
            assert_eq!(checked(c)?, stamp(day(3)));

            // It never got everything: not held back for good either.
            c.execute("UPDATE accounts SET mail_checked_at = NULL, partly_checked = 0, partly_checked_since = NULL", [])?;
            partly(c, 30, day(10));
            partly(c, 1, day(11));
            assert_eq!(checked(c)?, stamp(day(11)));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_send_found_out_about_late_leaves_the_reminder_of_a_later_one() {
        let (db, a) = seed();
        db.with(|c| {
            let send = |c: &Connection, went: &str, remind: &str| sent(c, a, &Draft { remind_at: Some(remind.into()), ..Default::default() }, &json!({ "conversationId": "x" }), on_time(went));
            assert!(send(c, "2026-11-20T11:00:00Z", "2026-12-02T08:00:00Z")?);
            assert!(!send(c, "2026-11-20T10:00:00Z", "2026-12-01T08:00:00Z")?);
            let f = get(c, a, "x")?.unwrap();
            assert_eq!((f.until.as_str(), f.since.as_str()), ("2026-12-02T08:00:00.000Z", "2026-11-20T11:00:00.000Z"));
            assert!(send(c, "2026-11-20T12:00:00.900Z", "2026-12-03T08:00:00Z")?, "a later one does replace it");
            assert!(!send(c, "2026-11-20T12:00:00.100Z", "2026-12-04T08:00:00Z")?, "also within a second");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn mail_from_the_second_yours_went_isnt_an_answer_to_it() {
        let (db, a) = seed();
        db.with(|c| {
            message(c, a, ("inbox", "x"), "x1", "sam@x.com", "Plan", "2026-11-20T10:00:00Z");
            let d = Draft { remind_at: Some("2026-12-01T08:00:00Z".into()), ..Default::default() };
            let went = "2026-11-20T10:00:00.900Z";
            sent(c, a, &d, &json!({ "conversationId": "x" }), on_time(went))?;
            assert_eq!(check(c)?.settled, []);
            message(c, a, ("inbox", "x"), "x2", "sam@x.com", "Re: Plan", "2026-11-20T10:00:01Z");
            assert_eq!(check(c)?.settled.len(), 1);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn an_answer_that_came_while_you_were_in_the_snoozed_view_stays_in_the_inbox() {
        let (db, a) = seed();
        db.with(|c| {
            // Listed there as "if no reply" until a moment ago.
            let later = chrono::Utc::now() + chrono::Duration::hours(5);
            assert!(actions::snooze_again(c, &[(a, "chat".into())], later)?.is_empty());
            assert!(actions::apply_many(c, &[(a, "chat".into())], Action::ArchiveSnoozed, None)?.is_empty());
            assert_eq!(list(c, Mailbox::Inbox), ["chat"]);
            assert_eq!(c.query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get::<_, i64>(0))?, 0);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn the_inbox_finds_what_came_up_without_going_through_all_mail() {
        let (db, a) = seed();
        db.with(|c| {
            remind(c, a, "q");
            make_due(c);
            check(c)?;
            let plan = db::inbox_plan(c)?;
            assert!(!plan.iter().any(|step| step.starts_with("SCAN w") || step.starts_with("SCAN i") || step.starts_with("SCAN m")), "{plan:#?}");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn mail_with_a_reminder_outlives_the_search_that_found_it() {
        let (db, a) = seed();
        db.with(|c| {
            let archive = db::folder_by_role(c, a, "archive")?.unwrap().id;
            for (id, conv) in [("s1", "old"), ("s2", "older")] {
                let m = MessageUpsert { remote_id: id.into(), conversation_id: Some(conv.into()), received_at: Some("2020-01-01T10:00:00Z".into()), ..Default::default() };
                db::keep_search_result(c, a, archive, &m, true)?;
            }
            remind(c, a, "old");
            assert_eq!(db::clear_search_cache(c)?, 1);
            assert_eq!(list(c, Mailbox::Done), ["old"]);
            Ok(())
        })
        .unwrap();
    }
}
