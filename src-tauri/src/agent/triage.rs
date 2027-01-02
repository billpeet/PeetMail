//! Sorting mail for an agent: archiving, snoozing, moving, marking. Each command is one step
//! (steps.rs), and all of it happens or none.

use std::collections::HashSet;

use peetmail_cli::{ids, Code, Failure, Folders};
use rusqlite::Connection;
use serde_json::{json, Value};

use super::access::{Access, Message, Place};
use super::steps::{self, Moved, Part, Thing, Whose};
use super::Answered;
use crate::actions::{self, Action, UndoEntry};
use crate::context::Core;
use crate::db::{self, Mailbox, MessageState};
use crate::ops::triage;
use crate::state::AppState;

/// Conversations in one command.
const MOST: usize = 200;

type Opened<T> = Result<T, Failure>;

/// What to do with each conversation.
pub enum Change {
    Apply(Action),
    /// Out of Done, Trash, Junk, Snoozed or a folder.
    ToInbox,
    Snooze(chrono::DateTime<chrono::Utc>),
    Move(Place),
    Label(Place, bool),
}

/// `steps::together`, if agents may still do this.
pub fn in_one<T>(state: &AppState, access: &Access, f: impl FnOnce(&Connection, &mut Moved) -> Opened<T>) -> Opened<T> {
    steps::together(state, |tx, moved| {
        access.still(tx)?;
        f(tx, moved)
    })
}

/// A conversation, as the message that was named shows it.
struct Target {
    message: Message,
    /// Trash or Junk, when it's there.
    from: Option<Mailbox>,
    /// All the messages it's shown with, oldest first, and each one's folder by role.
    shown: Vec<(MessageState, Option<String>)>,
}

/// The conversations these messages are in, each once. They have to be as the agent saw them: its
/// newest message is named, or nobody has read what came since.
fn targets(tx: &Connection, access: &Access, messages: &[ids::Message]) -> Opened<Vec<Target>> {
    if messages.len() > MOST {
        return Err(Failure::new(Code::Usage, format!("That's too many at once. Do up to {MOST} at a time.")));
    }
    let (mut out, mut seen) = (Vec::new(), HashSet::new());
    for id in messages {
        let message = access.message(tx, id)?;
        let from = super::mail::hidden_mailbox(message.folder.as_deref());
        if db::newest_message(tx, message.account, &message.conversation, from)? != Some(message.id) {
            return Err(Failure::new(
                Code::Changed,
                format!("msg:{0} isn't the newest message of its conversation, or something has come since. Nothing was changed. Read it again (`thread msg:{0}`) and name its `newest`.", message.id),
            ));
        }
        if seen.insert((message.account, message.conversation.clone())) {
            let shown = db::shown_messages(tx, message.account, &message.conversation, from)?;
            out.push(Target { message, from, shown });
        }
    }
    Ok(out)
}

/// Does it to all of them, or to none.
pub fn change(core: &Core, access: &Access, messages: &[ids::Message], with: impl FnOnce(&Connection) -> Opened<Change>) -> Answered {
    let (made, accounts, unchanged, n) = in_one(core.state(), access, |tx, _| {
        let change = with(tx)?;
        let targets = targets(tx, access, messages)?;
        if let Change::Move(place) | Change::Label(place, _) = &change
            && targets.iter().any(|t| t.message.account != place.account())
        {
            return Err(Failure::new(Code::Usage, "A conversation can only go to a folder or label of its own account. Nothing was changed."));
        }
        let (mut parts, mut unchanged, mut name) = (Vec::new(), Vec::new(), String::new());
        for t in targets {
            let (did, to) = one(tx, &t, &change)?;
            name = to;
            if did.is_empty() {
                unchanged.push(format!("msg:{}", t.message.id));
            }
            parts.extend(did.into_iter().map(|undo| (t.message.account, t.message.conversation.clone(), undo)));
        }
        let conversations: HashSet<(i64, &str)> = parts.iter().map(|(a, c, _)| (*a, c.as_str())).collect();
        let n = conversations.len();
        let mut entries: Vec<UndoEntry> = parts.iter().map(|p| p.2.clone()).collect();
        actions::note_after(tx, &mut entries)?;
        let label = match &change {
            _ if n == 0 => return Ok((None, vec![], unchanged, 0)),
            Change::Label(_, on) => triage::labelled(&name, n, *on, false),
            Change::Move(_) => triage::moved(&name, n),
            Change::ToInbox => triage::moved("Inbox", n),
            Change::Apply(_) | Change::Snooze(_) => triage::applied(&entries).unwrap_or_default(),
        };
        let accounts: Vec<i64> = parts.iter().map(|p| p.0).collect();
        let parts: Vec<(Whose, Part)> = parts.into_iter().zip(entries).map(|((a, conversation, _), undo)| (Whose::Mail(a), Part::Mail { conversation, undo: Box::new(undo) })).collect();
        Ok((Some(steps::record(tx, &label, &parts)?), accounts, unchanged, n))
    })?;
    if let Some(made) = &made {
        triage::changed(core, accounts);
        steps::tell(core, Some(made));
    }
    let mut out = json!({ "step": made.as_ref().map(|m| format!("step:{}", m.id)), "did": made.map(|m| m.label), "changed": n });
    if !unchanged.is_empty() {
        out["unchanged"] = unchanged.into();
    }
    Ok(out)
}

/// Does it to one: what undoes it, and where it went.
fn one(tx: &Connection, t: &Target, change: &Change) -> crate::error::Result<(Vec<UndoEntry>, String)> {
    let (account, conversation) = (t.message.account, t.message.conversation.as_str());
    let some = |e: UndoEntry| (if e.is_empty() { vec![] } else { vec![e] }, String::new());
    // Nothing of it in Trash or Junk, which the agent hasn't been shown, unless it's there.
    let apply = |action| actions::apply_to(tx, account, conversation, t.shown.iter().map(|(m, _)| m.clone()).collect(), action, None).map(some);
    Ok(match change {
        // One that's unread already would get an older message marked as well.
        Change::Apply(Action::MarkUnread) if t.shown.iter().any(|(m, _)| !m.is_read) => (vec![], String::new()),
        Change::Apply(action) => apply(*action)?,
        // From where it is now, as its newest message has it. What you sent is somewhere else.
        Change::ToInbox => match t.shown.iter().rev().map(|(_, role)| role.as_deref()).find(|role| !matches!(role, Some("sentitems" | "drafts"))) {
            None | Some(Some("inbox")) => (vec![], String::new()),
            Some(Some(db::JUNK_ROLE)) => apply(Action::NotSpam)?,
            Some(Some("archive" | "deleteditems")) => apply(Action::MoveToInbox)?,
            // It's in a folder, or snoozed.
            _ => {
                let inbox = db::ensure_local_folder(tx, account, "inbox", "Inbox")?.id;
                (actions::move_in(tx, account, conversation, inbox, t.from)?.1.into_iter().collect(), String::new())
            }
        },
        Change::Snooze(until) => some(actions::snooze_in(tx, account, conversation, *until, None)?),
        Change::Move(Place::Folder { id, .. }) => {
            let (name, entry) = actions::move_in(tx, account, conversation, *id, t.from)?;
            (entry.into_iter().collect(), name)
        }
        Change::Move(Place::Label { id, .. }) => swap(crate::labels::label_in(tx, account, conversation, *id, true, true, t.from)?),
        Change::Label(place, on) => swap(crate::labels::label_in(tx, account, conversation, place.id(), *on, false, t.from)?),
    })
}

fn swap<A, B>((a, b): (A, B)) -> (B, A) {
    (b, a)
}

/// Where mail can be moved, and Gmail's labels.
pub fn folders(state: &AppState, access: &Access, r: &Folders) -> Answered {
    let accounts = access.mail(r.account.as_ref())?;
    let all = state.db.with(|c| Ok([db::mail_folders(c)?, crate::labels::list(c, false)?].concat()))?;
    let mut found: Vec<Value> = all
        .into_iter()
        .filter(|f| accounts.contains(&f.account_id))
        .map(|f| {
            let name = match f.role.as_deref() {
                Some("archive") => "Done".into(),
                Some("inbox") => "Inbox".into(),
                _ if f.parent_path.is_empty() => f.name,
                _ => format!("{} / {}", f.parent_path, f.name),
            };
            json!({ "id": format!("{}:{}", if f.label { "label" } else { "folder" }, f.id), "account": format!("mail:{}", f.account_id), "name": name })
        })
        .collect();
    // There's no paging: nobody has that many, and the account can be given.
    let more = super::fit(&mut found);
    Ok(json!({ "folders": found, "more": more }))
}

/// Tells the window and the outbox that a step was undone.
pub fn tell_undone(core: &Core, undone: &steps::Undone) {
    if undone.undone == 0 {
        return;
    }
    triage::changed(core, undone.accounts.iter().copied());
    let _ = core.emit(crate::draft_sync::EVENT_DRAFTS_CHANGED, ());
    for (account, chat) in &undone.chats {
        super::chats::tell(core, account, chat, false);
    }
    steps::tell(core, None);
}

pub fn undo(core: &Core, access: &Access, step: &ids::Step) -> Answered {
    let (undone, kept) = in_one(core.state(), access, |tx, moved| {
        let id = access.step(tx, step)?;
        let undone = steps::undo_in(core.state(), tx, moved, id)?.ok_or_else(|| super::access::not_found("step"))?;
        let mut kept = Vec::new();
        for thing in &undone.kept_ones {
            kept.extend(match thing {
                // One that's in Trash or Junk now has no others to show.
                Thing::Conversation(account, conversation) => match db::newest_message(tx, *account, conversation, None)? {
                    Some(id) => Some(id),
                    None => db::conversation_states(tx, *account, conversation, None)?.last().map(|m| m.id),
                }
                .map(|id| format!("msg:{id}")),
                Thing::Draft(id) => Some(format!("draft:{id}")),
                Thing::Chat(account, chat) => Some(super::chats::chat_id(account, chat)),
            });
        }
        Ok((undone, kept))
    })?;
    tell_undone(core, &undone);
    let mut out = json!({ "undid": undone.label, "undone": undone.undone });
    if undone.already {
        out["note"] = "It was undone before.".into();
    }
    if undone.kept > 0 {
        out["leftAlone"] = kept.into();
        out["note"] = format!("{} changed since, or can't be found in PeetMail any more, so that wasn't undone.", if undone.kept == 1 { "1 of them has".into() } else { format!("{} of them have", undone.kept) }).into();
    }
    Ok(out)
}
