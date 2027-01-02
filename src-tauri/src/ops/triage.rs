//! Archiving, snoozing, moving and marking conversations. Local state changes immediately; the
//! server catches up through the outbox.

use std::sync::atomic::Ordering;

use crate::actions::{self, Action, ActionOutcome, UndoEntry, UndoGroup};
use crate::context::Core;
use crate::db::Mailbox;
use crate::error::Result;
use crate::state::AppState;
use crate::{mail, outbox};

/// A conversation: its account and its id there.
pub type Target = (i64, String);

/// How often agents have changed something, for `push_undo`.
pub fn agents_so_far(state: &AppState) -> u64 {
    state.agent_changes.load(Ordering::SeqCst)
}

/// Adds a step to the undo stack (keeping the last 50). It's for what you do yourself: agents'
/// steps are kept apart (agent/steps.rs), or `z` could take back one of theirs. `agents`:
/// `agents_so_far` from before it was done. After is too late: one can change something in between.
pub fn push_undo(state: &AppState, agents: u64, group: UndoGroup) {
    let mut undo = state.undo.lock().expect("undo mutex");
    undo.push((agents, group));
    let excess = undo.len().saturating_sub(50);
    undo.drain(..excess);
}

/// Tells the UI and the outbox that local mail changed in these accounts.
pub fn changed(core: &Core, accounts: impl IntoIterator<Item = i64>) {
    outbox::emit_status(core, core.state());
    outbox::kick(core);
    let mut seen = std::collections::HashSet::new();
    for a in accounts {
        if seen.insert(a) {
            let _ = core.emit(mail::EVENT_MAIL_CHANGED, serde_json::json!({ "accountId": a, "folderId": null }));
        }
    }
}

/// Makes one undo step of what was done to these conversations.
fn done(core: &Core, agents: u64, label: String, entries: Vec<UndoEntry>) -> ActionOutcome {
    let changed = entries.len();
    push_undo(core.state(), agents, UndoGroup { label: label.clone(), entries, rules: vec![] });
    ActionOutcome { label: Some(label), changed }
}

/// What a step is called, by what it did to these. None: nothing.
pub fn applied(entries: &[UndoEntry]) -> Option<String> {
    // Named after what was done to mail, if some of them only lost a reminder.
    let first = entries.iter().find(|e| !e.before.is_empty()).or(entries.first())?;
    Some(actions::batch_label(&first.label, entries.len()))
}

pub fn moved(to: &str, n: usize) -> String {
    if n == 1 { format!("Moved to {to}") } else { format!("Moved {n} conversations to {to}") }
}

/// `archive`: they left the inbox for it, which makes it a move.
pub fn labelled(name: &str, n: usize, on: bool, archive: bool) -> String {
    match (on, n) {
        (true, n) if archive => moved(name, n),
        (true, 1) => format!("Added {name}"),
        (true, n) => format!("Added {name} to {n} conversations"),
        (false, 1) => format!("Removed {name}"),
        (false, n) => format!("Removed {name} from {n} conversations"),
    }
}

const NOTHING: ActionOutcome = ActionOutcome { label: None, changed: 0 };

/// Applies a triage action to several conversations at once, as one undo step. `changed` counts
/// the conversations that changed. `folder_id`: the custom folder they were taken in.
pub fn apply(core: &Core, targets: &[Target], action: Action, folder_id: Option<i64>) -> Result<ActionOutcome> {
    let agents = agents_so_far(core.state());
    let entries = core.state().db.with(|c| actions::apply_many(c, targets, action, folder_id))?;
    let Some(label) = applied(&entries) else { return Ok(NOTHING) };
    let accounts: Vec<i64> = entries.iter().map(|e| e.account_id).collect();
    let out = done(core, agents, label, entries);
    changed(core, accounts);
    Ok(out)
}

/// Moves conversations to one of their account's folders, as one undo step. `from`: Trash or
/// Junk, when that's where they were picked.
pub fn move_to(core: &Core, targets: &[Target], folder_id: i64, from: Option<Mailbox>) -> Result<ActionOutcome> {
    let agents = agents_so_far(core.state());
    let (name, entries) = core.state().db.with(|c| actions::move_many(c, targets, folder_id, from))?;
    let Some(first) = entries.first() else { return Ok(NOTHING) };
    let label = if entries.len() == 1 { first.label.clone() } else { moved(&name, entries.len()) };
    let accounts: Vec<i64> = entries.iter().map(|e| e.account_id).collect();
    let out = done(core, agents, label, entries);
    changed(core, accounts);
    Ok(out)
}

/// Puts a Gmail label on conversations or takes it off, as one undo step (`labels::label_many`).
pub fn label(core: &Core, targets: &[Target], label_id: i64, on: bool, archive: bool, from: Option<Mailbox>) -> Result<ActionOutcome> {
    let agents = agents_so_far(core.state());
    let did = core.state().db.with(|c| crate::labels::label_many(c, targets, label_id, on, archive, from))?;
    if did.entries.is_empty() {
        return Ok(NOTHING);
    }
    let label = labelled(&did.name, did.changed, on, archive);
    let accounts: Vec<i64> = did.entries.iter().map(|e| e.account_id).collect();
    let out = ActionOutcome { changed: did.changed, ..done(core, agents, label, did.entries) };
    changed(core, accounts);
    Ok(out)
}

/// Snoozes conversations until `until`, as one undo step. `in_snoozed`: they were picked in the
/// Snoozed view.
pub fn snooze(core: &Core, targets: &[Target], until: chrono::DateTime<chrono::Utc>, folder_id: Option<i64>, in_snoozed: bool) -> Result<ActionOutcome> {
    let agents = agents_so_far(core.state());
    let entries = core.state().db.with(|c| {
        if in_snoozed { actions::snooze_again(c, targets, until) } else { actions::snooze_many(c, targets, until, folder_id) }
    })?;
    let label = actions::batch_label("Snoozed", entries.len());
    let out = if entries.is_empty() { NOTHING } else { done(core, agents, label, entries) };
    // All of them: one that couldn't be snoozed has gone, and the list showed it still.
    changed(core, targets.iter().map(|t| t.0));
    Ok(out)
}

/// Brings a snoozed conversation, or one waiting for a reply, back to the inbox now.
pub fn unsnooze(core: &Core, account_id: i64, conversation_id: &str) -> Result<()> {
    core.state().db.with(|c| {
        if actions::wake(c, Some((account_id, conversation_id)))?.is_empty() {
            crate::followups::fire(c, account_id, conversation_id)?;
        }
        Ok(())
    })?;
    changed(core, [account_id]);
    Ok(())
}

/// What was undone.
#[derive(Debug, PartialEq, serde::Serialize)]
pub struct Undone {
    /// "Archived 3 conversations".
    pub label: String,
    /// How many of them were left alone, as an agent has changed them since.
    pub kept: usize,
}

/// Undoes the most recent thing you did, if there is one.
pub fn undo(core: &Core) -> Result<Option<Undone>> {
    let state = core.state();
    let Some((agents, group)) = state.undo.lock().expect("undo mutex").pop() else { return Ok(None) };
    let kept = state.db.with(|c| {
        // The newest thing of all can always be taken back. If an agent did something since, or its
        // step was undone, it may not be that. Agents only change things while they hold the database.
        if state.agent_changes.load(Ordering::SeqCst) != agents { actions::undo_group_unless_changed(c, &group) } else { actions::undo_group(c, &group).map(|()| 0) }
    })?;
    changed(core, group.entries.iter().map(|e| e.account_id));
    Ok(Some(Undone { label: group.label, kept }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{self, Db, MessageUpsert};

    /// PeetMail with conversations c1, c2 and c3 in the inbox.
    fn mailbox() -> (Core, i64) {
        let state = AppState::new(Db::open_in_memory().unwrap());
        let a = state
            .db
            .with(|c| {
                let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
                let inbox = db::insert_folder(c, a, "INBOX", "inbox", "Inbox")?.id;
                for i in 1..=3 {
                    let m = MessageUpsert { remote_id: format!("m{i}"), conversation_id: Some(format!("c{i}")), received_at: Some(format!("2026-10-0{i}T10:00:00Z")), is_read: Some(false), ..Default::default() };
                    db::upsert_message(c, a, inbox, &m)?;
                }
                Ok(a)
            })
            .unwrap();
        (Core::headless(state), a)
    }

    fn count(core: &Core, m: Mailbox) -> usize {
        core.state().db.with(|c| Ok(db::list_threads(c, m.scope(), &crate::query::compile(""), None, 10)?.len())).unwrap()
    }

    /// What was told since last asked: the accounts whose mail changed, and whether the outbox
    /// was started and its status sent.
    fn told(core: &Core) -> (Vec<i64>, bool, bool) {
        let told = core.told();
        let accounts = told.iter().filter(|t| t.0 == mail::EVENT_MAIL_CHANGED).map(|t| t.1["accountId"].as_i64().unwrap()).collect();
        (accounts, told.iter().any(|t| t.0 == "kick"), told.iter().any(|t| t.0 == outbox::EVENT_OUTBOX))
    }

    fn targets(a: i64, ids: &[&str]) -> Vec<Target> {
        ids.iter().map(|id| (a, id.to_string())).collect()
    }

    #[test]
    fn several_at_once_are_one_undo_step() {
        let (core, a) = mailbox();
        let in_three_hours = chrono::Utc::now() + chrono::Duration::hours(3);
        let two = targets(a, &["c1", "c2", "gone"]);
        type Run<'a> = Box<dyn Fn() -> Result<ActionOutcome> + 'a>;
        let runs: [(Run, &str, Mailbox); 2] = [
            (Box::new(|| apply(&core, &two, Action::Archive, None)), "Archived 2 conversations", Mailbox::Done),
            (Box::new(|| snooze(&core, &two, in_three_hours, None, false)), "Snoozed 2 conversations", Mailbox::Snoozed),
        ];
        for (run, label, at) in runs {
            let out = run().unwrap();
            assert_eq!((out.label.as_deref(), out.changed), (Some(label), 2));
            assert_eq!((count(&core, Mailbox::Inbox), count(&core, at)), (1, 2));
            assert_eq!(undo(&core).unwrap(), Some(Undone { label: label.into(), kept: 0 }));
            assert_eq!((count(&core, Mailbox::Inbox), count(&core, at)), (3, 0));
            assert_eq!(undo(&core).unwrap(), None);
        }
    }

    #[test]
    fn what_changes_nothing_isnt_an_undo_step() {
        let (core, a) = mailbox();
        let gone = targets(a, &["gone"]);
        for out in [apply(&core, &gone, Action::Trash, None), snooze(&core, &gone, chrono::Utc::now() + chrono::Duration::hours(3), None, false)] {
            let out = out.unwrap();
            assert_eq!((out.label, out.changed), (None, 0));
        }
        assert_eq!(undo(&core).unwrap(), None);
    }

    #[test]
    fn the_window_and_the_outbox_hear_of_every_change() {
        let (core, a) = mailbox();
        let later = chrono::Utc::now() + chrono::Duration::hours(3);
        let b = core.state().db.with(|c| Ok(db::upsert_account(c, "microsoft", "b2@x.com", None, b"t")?.id)).unwrap();
        // Two of one account, and one of the other that has gone.
        let both = vec![(a, "c1".to_string()), (a, "c2".to_string()), (b, "gone".to_string())];
        apply(&core, &both, Action::Archive, None).unwrap();
        assert_eq!(told(&core), (vec![a], true, true), "once for each account");
        undo(&core).unwrap();
        assert_eq!(told(&core), (vec![a], true, true));
        snooze(&core, &both, later, None, false).unwrap();
        assert_eq!(told(&core), (vec![a, b], true, true), "the list still showed the one that's gone");
        unsnooze(&core, a, "c1").unwrap();
        assert_eq!(told(&core), (vec![a], true, true));
        snooze(&core, &both[2..], later, None, false).unwrap();
        assert_eq!(told(&core), (vec![b], true, true));
        apply(&core, &both[2..], Action::Archive, None).unwrap();
        assert_eq!(told(&core), (vec![], false, false));
    }

    #[test]
    fn moving_says_where_to() {
        let (core, a) = mailbox();
        let folder = core.state().db.with(|c| Ok(c.query_row("INSERT INTO folders (account_id, remote_id, name) VALUES (?1, 'F', 'Travel') RETURNING id", [a], |r| r.get::<_, i64>(0))?)).unwrap();
        let moved = |ids: &[&str]| move_to(&core, &targets(a, ids), folder, None).unwrap().label.unwrap();
        assert_eq!(moved(&["c1", "c2"]), "Moved 2 conversations to Travel");
        assert_eq!(told(&core), (vec![a], true, true));
        assert_eq!(moved(&["c3"]), "Moved to Travel");
        assert_eq!(count(&core, Mailbox::Inbox), 0);
        undo(&core).unwrap();
        assert_eq!(count(&core, Mailbox::Inbox), 1);
    }

    #[test]
    fn a_snoozed_conversation_comes_back_when_told_to() {
        let (core, a) = mailbox();
        snooze(&core, &targets(a, &["c1"]), chrono::Utc::now() + chrono::Duration::hours(3), None, false).unwrap();
        unsnooze(&core, a, "c1").unwrap();
        assert_eq!((count(&core, Mailbox::Inbox), count(&core, Mailbox::Snoozed)), (3, 0));
    }

    #[test]
    fn the_undo_stack_keeps_the_last_fifty() {
        let (core, _) = mailbox();
        for i in 0..60 {
            push_undo(core.state(), 0, UndoGroup { label: i.to_string(), entries: vec![], rules: vec![] });
        }
        let left: Vec<String> = std::iter::from_fn(|| undo(&core).unwrap()).map(|u| u.label).collect();
        assert_eq!((left.len(), left[0].as_str(), left[49].as_str()), (50, "59", "10"));
    }
}
