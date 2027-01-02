//! Senders and conversations with a rule of their own: senders you've blocked (their new mail
//! goes to Junk), conversations you've muted (new replies go straight to Done), and senders
//! whose pictures always load.
//!
//! Each is a setting of its own, so they follow you between devices (docs/SYNC.md). Neither
//! Graph nor Gmail lets an app block or mute with the permissions PeetMail has, so new mail is
//! screened as a sync stores it, in the same transaction: it's never in the inbox here, isn't
//! announced, and its move is queued for the server. With PeetMail closed everywhere, it waits
//! in the server's inbox until PeetMail next opens.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::actions::{self, Action, UndoEntry};
use crate::db::{self, MessageUpsert, JUNK_ROLE};
use crate::error::{AppError, Result};
use crate::outbox::{self, Op};

/// `blocked_sender:<address, lowercase>` → `Since`. In all your own accounts.
const BLOCKED: &str = "blocked_sender:";
/// `blocked_in:<shared mailbox>:<address, lowercase>` → `Since`. Only there: who you don't want
/// to hear from yourself may well write to the others, who'd never know.
const BLOCKED_IN: &str = "blocked_in:";
/// `image_sender:<address, lowercase>` → `1`.
const IMAGES: &str = "image_sender:";
/// `muted:<your address>:<conversation id>` → `Since`. Account ids are each device's own.
const MUTED: &str = "muted:";

/// The newest mail there was when the rule was made, from anyone: when that was, by the mail
/// server's clock. Only what came later is screened: what's older is where you left it, also
/// when it's fetched afresh, or comes with an account you add later.
#[derive(Debug, Serialize, Deserialize)]
struct Since {
    since: String,
}

/// A rule that was made or removed, for undo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    key: String,
    before: Option<String>,
    after: Option<String>,
}

/// What the UI shows: which senders and conversations have a rule.
#[derive(Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rules {
    pub blocked: Vec<String>,
    /// In a shared mailbox.
    pub blocked_in: Vec<BlockedIn>,
    pub images: Vec<String>,
    pub muted: Vec<Conversation>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub account_id: i64,
    pub conversation_id: String,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockedIn {
    pub account_id: i64,
    pub address: String,
}

/// Addresses are compared without case.
fn clean(address: &str) -> String {
    address.trim().to_lowercase()
}

/// The rule that blocks an address in an account's mail.
fn blocked_key(conn: &Connection, account_id: i64, address: &str) -> Result<String> {
    Ok(match db::shared_address(conn, account_id)? {
        Some(mailbox) => format!("{BLOCKED_IN}{}:{}", clean(&mailbox), clean(address)),
        None => format!("{BLOCKED}{}", clean(address)),
    })
}

fn muted_key(email: &str, conversation_id: &str) -> String {
    format!("{MUTED}{}:{conversation_id}", clean(email))
}

/// Sets a rule, or removes it (`after` None).
fn change(conn: &Connection, key: String, after: Option<String>) -> Result<Change> {
    let before = db::get_setting(conn, &key)?;
    match &after {
        Some(v) => db::set_setting(conn, &key, v)?,
        None => db::delete_setting(conn, &key)?,
    }
    Ok(Change { key, before, after })
}

/// Whether a rule is still as a change left it.
pub fn is_as_left(conn: &Connection, c: &Change) -> Result<bool> {
    Ok(db::get_setting(conn, &c.key)? == c.after)
}

/// Puts a rule back as it was, unless it has been changed again since.
pub fn undo(conn: &Connection, c: &Change) -> Result<()> {
    if is_as_left(conn, c)? {
        change(conn, c.key.clone(), c.before.clone())?;
    }
    Ok(())
}

pub fn rules(conn: &Connection) -> Result<Rules> {
    let addresses = |prefix: &str| -> Result<Vec<String>> { Ok(db::settings_with_prefix(conn, prefix)?.into_iter().map(|(a, _)| a).collect()) };
    let accounts: Vec<(i64, String)> = db::list_accounts(conn)?.into_iter().map(|a| (a.id, format!("{}:", clean(&a.email)))).collect();
    let mut blocked_in = Vec::new();
    for (key, _) in db::settings_with_prefix(conn, BLOCKED_IN)? {
        for (id, prefix) in &accounts {
            if let Some(address) = key.strip_prefix(prefix) {
                blocked_in.push(BlockedIn { account_id: *id, address: address.into() });
            }
        }
    }
    let mut muted = Vec::new();
    for (key, _) in db::settings_with_prefix(conn, MUTED)? {
        // Of an account on another device only: nothing to show here. The same address can be
        // both a Microsoft and a Google account; their conversation ids never meet.
        for (id, prefix) in &accounts {
            if let Some(conversation) = key.strip_prefix(prefix) {
                muted.push(Conversation { account_id: *id, conversation_id: conversation.into() });
            }
        }
    }
    Ok(Rules { blocked: addresses(BLOCKED)?, blocked_in, images: addresses(IMAGES)?, muted })
}

fn email_of(conn: &Connection, account_id: i64) -> Result<String> {
    Ok(conn.query_row("SELECT email FROM accounts WHERE id = ?1", [account_id], |r| r.get(0))?)
}

fn time(at: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(at).ok().map(|t| t.with_timezone(&chrono::Utc))
}

/// A rule made now. Mail dated ahead can't put it in the future.
fn from_now(conn: &Connection) -> Result<String> {
    let now = chrono::Utc::now();
    let newest: Option<String> = conn.query_row("SELECT MAX(received_at) FROM messages", [], |r| r.get(0))?;
    let since = newest.as_deref().and_then(time).map_or(now, |t| t.min(now));
    Ok(serde_json::to_string(&Since { since: since.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string() })?)
}

/// Whether mail received then came after the rule at `key` was made. False without one.
fn applies(conn: &Connection, key: &str, received_at: &str) -> Result<bool> {
    let Some(rule) = db::get_setting(conn, key)? else { return Ok(false) };
    let since = serde_json::from_str::<Since>(&rule).ok().and_then(|s| time(&s.since));
    Ok(time(received_at).zip(since).is_some_and(|(at, since)| at > since))
}

pub fn is_muted(conn: &Connection, email: &str, conversation_id: &str) -> Result<bool> {
    Ok(db::get_setting(conn, &muted_key(email, conversation_id))?.is_some())
}

/// You've moved a message back to the inbox: rules start after it from now on. They sync, so
/// your other devices, which may not have seen it yet, leave it there too.
/// Gives what undoes it.
pub fn let_back(conn: &Connection, message_id: i64) -> Result<Vec<Change>> {
    let (from, conversation_id, received_at, email, account_id): (Option<String>, String, String, String, i64) = conn.query_row(
        "SELECT m.from_address, m.conversation_id, m.received_at, a.email, a.id FROM messages m JOIN accounts a ON a.id = m.account_id WHERE m.id = ?1",
        [message_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    let mut out = Vec::new();
    for key in [blocked_key(conn, account_id, from.as_deref().unwrap_or_default())?, muted_key(&email, &conversation_id)] {
        if applies(conn, &key, &received_at)? {
            out.push(change(conn, key, Some(serde_json::to_string(&Since { since: received_at.clone() })?))?);
        }
    }
    Ok(out)
}

/// Stores a message a sync brought in, and if it's new, takes it out of the inbox when its
/// sender is blocked or its conversation muted.
pub fn store(conn: &Connection, account_id: i64, folder_id: i64, m: &MessageUpsert) -> Result<()> {
    // Here only for an open server search, it's new to sync all the same.
    let known: Option<(i64, Option<String>)> = conn
        .query_row(
            "SELECT m.id, f.role FROM messages m JOIN folders f ON f.id = m.folder_id
             WHERE m.account_id = ?1 AND m.remote_id = ?2 AND NOT EXISTS (SELECT 1 FROM search_cache s WHERE s.message_id = m.id AND s.added = 1)",
            params![account_id, m.remote_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((id, was)) = known {
        // The server can list a message twice in one answer: it's still on its way out.
        if outbox::screened(conn, account_id, &m.remote_id)? {
            return Ok(());
        }
        db::upsert_message(conn, account_id, folder_id, m)?;
        // Moved back in Outlook or Gmail.
        if matches!(was.as_deref(), Some(JUNK_ROLE | "archive")) && db::folder_by_role(conn, account_id, "inbox")?.is_some_and(|f| f.id == folder_id) {
            let_back(conn, id)?;
        }
        return Ok(());
    }
    db::upsert_message(conn, account_id, folder_id, m)?;
    let row = conn
        .query_row(
            "SELECT m.id, m.conversation_id, COALESCE(m.from_address, ''), m.received_at, f.role, a.email, f.remote_id
             FROM messages m JOIN folders f ON f.id = m.folder_id JOIN accounts a ON a.id = m.account_id
             WHERE m.account_id = ?1 AND m.remote_id = ?2",
            params![account_id, m.remote_id],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, String>(5)?, r.get::<_, String>(6)?)),
        )
        .optional()?;
    let Some((id, conversation_id, from, received_at, role, email, folder)) = row else { return Ok(()) };
    let inbox = role.as_deref() == Some("inbox");
    // A custom folder (no role): one of your rules on the server filed it. In the archive, a
    // Gmail filter kept it out of the inbox.
    let (to, name) = if (inbox || matches!(role.as_deref(), None | Some("archive"))) && applies(conn, &blocked_key(conn, account_id, &from)?, &received_at)? {
        (JUNK_ROLE, "Junk Email")
    } else if inbox && applies(conn, &muted_key(&email, &conversation_id), &received_at)? {
        ("archive", "Archive")
    } else {
        return Ok(());
    };
    let target = db::ensure_local_folder(conn, account_id, to, name)?.id;
    db::set_folder(conn, id, target)?;
    outbox::enqueue(conn, account_id, Some(&m.remote_id), &Op::move_from(&folder, to), std::time::Duration::ZERO)?;
    Ok(())
}

/// Mutes conversations: they go to Done, and so do new replies from now on. Or unmutes them,
/// which leaves their mail where it is. Returns what undoes it.
pub fn mute(conn: &mut Connection, targets: &[(i64, String)], on: bool, view: Option<i64>) -> Result<(Vec<UndoEntry>, Vec<Change>)> {
    let tx = conn.transaction()?;
    let (mut entries, mut changes) = (Vec::new(), Vec::new());
    for (account_id, conversation_id) in targets {
        let key = muted_key(&email_of(&tx, *account_id)?, conversation_id);
        if !on {
            changes.push(change(&tx, key, None)?);
            continue;
        }
        let rule = from_now(&tx)?;
        changes.push(change(&tx, key, Some(rule))?);
        let entry = actions::apply_in(&tx, *account_id, conversation_id, Action::Archive, view)?;
        if !entry.is_empty() {
            entries.push(entry);
        }
    }
    actions::note_after(&tx, &mut entries)?;
    tx.commit()?;
    changes.retain(|c| c.before != c.after);
    Ok((entries, changes))
}

/// Blocks the sender of a message: their mail in its conversation goes to Junk, and so does
/// new mail from them. Other people's in the conversation stays. Returns their address and what
/// undoes it.
pub fn block(conn: &mut Connection, account_id: i64, message_id: i64) -> Result<(String, UndoEntry, Change)> {
    let tx = conn.transaction()?;
    let (conversation_id, from): (String, Option<String>) = tx
        .query_row("SELECT conversation_id, from_address FROM messages WHERE id = ?1 AND account_id = ?2", params![message_id, account_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .ok_or_else(|| AppError::Other("that message is no longer here".into()))?;
    let from = clean(from.as_deref().unwrap_or_default());
    if from.is_empty() {
        return Err(AppError::Other("this message doesn't say who it's from".into()));
    }
    if db::list_accounts(&tx)?.iter().any(|a| clean(&a.email) == from) {
        return Err(AppError::Other("that's your own address".into()));
    }
    let since = from_now(&tx)?;
    let rule = change(&tx, blocked_key(&tx, account_id, &from)?, Some(since))?;
    let mut entry = actions::junk_from(&tx, account_id, &conversation_id, &from)?;
    actions::note_after(&tx, std::slice::from_mut(&mut entry))?;
    tx.commit()?;
    Ok((from, entry, rule))
}

/// Lets a sender's mail in again: in a shared mailbox (`account_id`), or else in your own.
pub fn unblock(conn: &Connection, account_id: Option<i64>, address: &str) -> Result<()> {
    let key = account_id.map(|a| blocked_key(conn, a, address)).transpose()?.unwrap_or_else(|| format!("{BLOCKED}{}", clean(address)));
    db::delete_setting(conn, &key)
}

/// Always loads the pictures in mail from this address, or stops doing that.
pub fn always_load_images(conn: &Connection, address: &str, on: bool) -> Result<()> {
    let key = format!("{IMAGES}{}", clean(address));
    if on { db::set_setting(conn, &key, "1") } else { db::delete_setting(conn, &key) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::UndoGroup;
    use crate::db::Db;

    const ME: &str = "Boris@x.com";

    fn message(id: &str, conv: &str, from: &str, at: &str) -> MessageUpsert {
        MessageUpsert { remote_id: id.into(), conversation_id: Some(conv.into()), from_address: Some(from.into()), received_at: Some(at.into()), is_read: Some(false), ..Default::default() }
    }

    fn setup(c: &Connection) -> Result<(i64, i64)> {
        let a = db::upsert_account(c, "microsoft", ME, None, b"t")?.id;
        let inbox = db::insert_folder(c, a, "INBOX", "inbox", "Inbox")?.id;
        store(c, a, inbox, &message("m1", "c1", "sam@x.com", "2026-11-01T10:00:00Z"))?;
        store(c, a, inbox, &message("m2", "c1", "Priya@x.com", "2026-11-01T11:00:00Z"))?;
        Ok((a, inbox))
    }

    /// Where a message is: its folder's role.
    fn place(c: &Connection, id: &str) -> Option<String> {
        c.query_row("SELECT f.role FROM messages m JOIN folders f ON f.id = m.folder_id WHERE m.remote_id = ?1", [id], |r| r.get(0)).unwrap()
    }

    fn moves(c: &Connection) -> Vec<(String, String)> {
        let mut stmt = c.prepare("SELECT remote_id, json_extract(op, '$.destination') FROM outbox ORDER BY id").unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect()
    }

    #[test]
    fn a_muted_conversation_is_archived_and_its_new_replies_skip_the_inbox_until_its_unmuted() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let (a, inbox) = setup(c)?;
            let c1 = [(a, "c1".to_string())];
            let (entries, changes) = mute(c, &c1, true, None)?;
            assert_eq!((entries.len(), changes.len()), (1, 1));
            assert_eq!((place(c, "m1").as_deref(), place(c, "m2").as_deref()), (Some("archive"), Some("archive")));
            assert_eq!(rules(c)?.muted, [Conversation { account_id: a, conversation_id: "c1".into() }]);

            store(c, a, inbox, &message("m3", "c1", "sam@x.com", "2026-11-02T10:00:00Z"))?;
            assert_eq!(place(c, "m3").as_deref(), Some("archive"), "a new reply");
            assert!(moves(c).contains(&("m3".into(), "archive".into())), "on the server too");
            store(c, a, inbox, &message("n1", "c2", "sam@x.com", "2026-11-02T10:00:00Z"))?;
            assert_eq!(place(c, "n1").as_deref(), Some("inbox"), "another conversation with the same person");

            // The same answer lists it again: it's still on its way out.
            store(c, a, inbox, &message("m3", "c1", "sam@x.com", "2026-11-02T10:00:00Z"))?;
            assert_eq!(place(c, "m3").as_deref(), Some("archive"));
            // Taken back to the inbox elsewhere, once it had gone, it stays there.
            c.execute("DELETE FROM outbox", [])?;
            store(c, a, inbox, &message("m3", "c1", "sam@x.com", "2026-11-02T10:00:00Z"))?;
            assert_eq!(place(c, "m3").as_deref(), Some("inbox"));
            // So does mail from before it was muted, fetched afresh.
            store(c, a, inbox, &message("m0", "c1", "sam@x.com", "2026-10-01T10:00:00Z"))?;
            assert_eq!(place(c, "m0").as_deref(), Some("inbox"));

            let (entries, changes) = mute(c, &c1, false, None)?;
            assert_eq!((entries.len(), changes.len()), (0, 1));
            store(c, a, inbox, &message("m4", "c1", "sam@x.com", "2026-11-03T10:00:00Z"))?;
            assert_eq!(place(c, "m4").as_deref(), Some("inbox"));
            assert!(mute(c, &c1, false, None)?.1.is_empty(), "nothing to do");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn blocking_someone_yourself_leaves_a_shared_mailboxs_mail_alone_and_the_other_way_round() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let (a, inbox) = setup(c)?;
            let shared = db::insert_shared_account(c, a, "Support@x.com", None)?;
            let theirs = db::insert_folder(c, shared, "INBOX2", "inbox", "Inbox")?.id;
            let id = |c: &Connection, m: &str| -> Result<i64> { Ok(c.query_row("SELECT id FROM messages WHERE remote_id = ?1", [m], |r| r.get(0))?) };
            let m2 = id(c, "m2")?;
            block(c, a, m2)?;
            c.execute("DELETE FROM outbox", [])?;
            store(c, shared, theirs, &message("s1", "c1", "priya@x.com", "2026-11-02T10:00:00Z"))?;
            store(c, shared, theirs, &message("s2", "c2", "sam@x.com", "2026-11-02T10:00:00Z"))?;
            assert_eq!((place(c, "s1").as_deref(), moves(c).len()), (Some("inbox"), 0), "your colleagues still get it");

            let s2 = id(c, "s2")?;
            block(c, shared, s2)?;
            assert_eq!(rules(c)?.blocked, ["priya@x.com"]);
            assert_eq!(rules(c)?.blocked_in, [BlockedIn { account_id: shared, address: "sam@x.com".into() }]);
            store(c, shared, theirs, &message("s3", "c3", "Sam@x.com", "2026-11-03T10:00:00Z"))?;
            store(c, a, inbox, &message("m3", "c3", "sam@x.com", "2026-11-03T10:00:00Z"))?;
            assert_eq!((place(c, "s3").as_deref(), place(c, "m3").as_deref()), (Some("junkemail"), Some("inbox")));
            unblock(c, Some(shared), "sam@x.com")?;
            assert_eq!((rules(c)?.blocked_in.len(), rules(c)?.blocked.len()), (0, 1));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn undoing_a_mute_brings_the_conversation_back_and_lifts_it() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let (a, _) = setup(c)?;
            let (entries, rules_changed) = mute(c, &[(a, "c1".into())], true, None)?;
            actions::undo_group(c, &UndoGroup { label: String::new(), entries, rules: rules_changed })?;
            assert_eq!((place(c, "m1").as_deref(), rules(c)?), (Some("inbox"), Rules::default()));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_blocked_senders_mail_goes_to_junk_and_nobody_elses() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let (a, inbox) = setup(c)?;
            let filed = db::insert_folder(c, a, "F", "tmp", "Clients")?.id;
            c.execute("UPDATE folders SET role = NULL WHERE id = ?1", [filed])?;
            let m2: i64 = c.query_row("SELECT id FROM messages WHERE remote_id = 'm2'", [], |r| r.get(0))?;
            let (who, entry, rule) = block(c, a, m2)?;
            assert_eq!(who, "priya@x.com");
            assert_eq!((place(c, "m1").as_deref(), place(c, "m2").as_deref()), (Some("inbox"), Some("junkemail")), "Sam's is still there");
            assert_eq!(rules(c)?.blocked, ["priya@x.com"]);

            store(c, a, inbox, &message("p1", "c3", "PRIYA@x.com", "2026-11-02T10:00:00Z"))?;
            store(c, a, filed, &message("p2", "c4", "priya@x.com", "2026-11-02T10:00:00Z"))?;
            let archive = db::insert_folder(c, a, "ARCHIVE", "archive", "Archive")?.id;
            store(c, a, archive, &message("p4", "c7", "priya@x.com", "2026-11-02T10:00:00Z"))?;
            assert_eq!(place(c, "p4").as_deref(), Some("junkemail"), "a Gmail filter skipped the inbox");
            store(c, a, inbox, &message("s1", "c5", "sam@x.com", "2026-11-02T10:00:00Z"))?;
            assert_eq!(["p1", "p2", "s1"].map(|id| place(c, id)), [Some("junkemail".into()), Some("junkemail".into()), Some("inbox".into())]);

            unblock(c, Some(a), "Priya@x.com")?;
            store(c, a, inbox, &message("p3", "c6", "priya@x.com", "2026-11-03T10:00:00Z"))?;
            assert_eq!(place(c, "p3").as_deref(), Some("inbox"));
            // Undone after that, the rule stays off, and her message comes back.
            actions::undo_group(c, &UndoGroup { label: String::new(), entries: vec![entry], rules: vec![rule] })?;
            assert_eq!((place(c, "m2").as_deref(), rules(c)?.blocked.len()), (Some("inbox"), 0));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn mail_you_move_back_stays_on_a_device_that_hasnt_seen_it_yet() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let (a, inbox) = setup(c)?;
            let m1: i64 = c.query_row("SELECT id FROM messages WHERE remote_id = 'm1'", [], |r| r.get(0))?;
            block(c, a, m1)?;
            let new = message("s1", "c5", "sam@x.com", "2026-11-05T10:00:00Z");
            store(c, a, inbox, &new)?;
            assert_eq!(place(c, "s1").as_deref(), Some(JUNK_ROLE));
            actions::apply(c, a, "c5", Action::NotSpam)?;
            assert_eq!(rules(c)?.blocked, ["sam@x.com"], "still blocked");
            // Another device, with the rule as it has synced: the message is new there.
            c.execute("DELETE FROM outbox", [])?;
            c.execute("DELETE FROM messages WHERE remote_id = 's1'", [])?;
            store(c, a, inbox, &new)?;
            assert_eq!(place(c, "s1").as_deref(), Some("inbox"));
            store(c, a, inbox, &message("s2", "c6", "sam@x.com", "2026-11-06T10:00:00Z"))?;
            assert_eq!(place(c, "s2").as_deref(), Some(JUNK_ROLE));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn only_mail_from_after_the_rule_is_screened() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let (a, inbox) = setup(c)?;
            // The newest mail here says when it was made, though Sam last wrote long before.
            store(c, a, inbox, &message("x", "c7", "jo@x.com", "2026-12-20T10:00:00Z"))?;
            let m1: i64 = c.query_row("SELECT id FROM messages WHERE remote_id = 'm1'", [], |r| r.get(0))?;
            block(c, a, m1)?;
            // An account added later brings old mail from him, and then new.
            let b = db::upsert_account(c, "google", "b@y.com", None, b"t")?.id;
            let theirs = db::insert_folder(c, b, "INBOX", "inbox", "Inbox")?.id;
            store(c, b, theirs, &message("old", "c8", "sam@x.com", "2026-12-10T10:00:00Z"))?;
            store(c, b, theirs, &message("new", "c9", "sam@x.com", "2026-12-20T10:00:00.500Z"))?;
            assert_eq!((place(c, "old").as_deref(), place(c, "new").as_deref()), (Some("inbox"), Some(JUNK_ROLE)));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn mail_a_server_search_found_first_is_screened_when_a_sync_brings_it() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let (a, inbox) = setup(c)?;
            let m1: i64 = c.query_row("SELECT id FROM messages WHERE remote_id = 'm1'", [], |r| r.get(0))?;
            block(c, a, m1)?;
            let new = message("found", "c7", "sam@x.com", "2026-11-05T10:00:00Z");
            db::keep_search_result(c, a, inbox, &new, true)?;
            assert_eq!(place(c, "found").as_deref(), Some("inbox"));
            store(c, a, inbox, &new)?;
            assert_eq!(place(c, "found").as_deref(), Some(JUNK_ROLE));
            // Only if it's still in the inbox by then.
            let op: String = c.query_row("SELECT op FROM outbox WHERE remote_id = 'found'", [], |r| r.get(0))?;
            assert_eq!(serde_json::from_str::<Op>(&op)?, Op::move_from("INBOX", JUNK_ROLE));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn you_cant_block_yourself() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let (a, inbox) = setup(c)?;
            store(c, a, inbox, &message("mine", "c9", "boris@X.com", "2026-11-02T10:00:00Z"))?;
            let id: i64 = c.query_row("SELECT id FROM messages WHERE remote_id = 'mine'", [], |r| r.get(0))?;
            assert!(block(c, a, id).is_err());
            assert_eq!(rules(c)?, Rules::default());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn senders_whose_pictures_load_are_kept_by_address() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            always_load_images(c, " News@Shop.com ", true)?;
            assert_eq!(rules(c)?.images, ["news@shop.com"]);
            always_load_images(c, "news@shop.com", false)?;
            assert_eq!(rules(c)?, Rules::default());
            Ok(())
        })
        .unwrap();
    }
}
