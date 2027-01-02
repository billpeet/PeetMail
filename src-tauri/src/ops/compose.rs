//! Writing and sending mail: who a reply goes to, drafts, and handing a message to the outbox.

use std::collections::HashSet;
use std::sync::LazyLock;

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::future_time;
use crate::context::Core;
use crate::db::{self, Mailbox, MessageRow};
use crate::error::{AppError, Result};
use crate::outbox::{self, Draft, DraftKind, Op};
use crate::{draft_files, drafts};

// ---------- replies ----------

/// What a reply or a forward starts with: who it goes to, and its subject.
#[derive(Debug, Serialize, PartialEq)]
pub struct Start {
    pub to: String,
    pub cc: String,
    pub subject: String,
}

/// A message of a conversation, with how each way of answering it starts. The window gets these
/// with the conversation rather than asking when you press R: what you type next would arrive
/// before the answer, and be taken for shortcuts.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Answerable {
    #[serde(flatten)]
    pub message: MessageRow,
    /// The one of its conversation that's answered unless you're on another.
    pub answer_this: bool,
    pub reply: Start,
    pub reply_all: Start,
    pub forward: Start,
}

/// A conversation's messages (`db::get_thread`), ready to answer.
pub fn thread(core: &Core, account_id: i64, conversation_id: &str, from: Option<Mailbox>) -> Result<Vec<Answerable>> {
    let (me, messages) = core.state().db.with(|c| {
        let me: Option<String> = c.query_row("SELECT email FROM accounts WHERE id = ?1", [account_id], |r| r.get(0)).optional()?;
        Ok((me, db::get_thread(c, account_id, conversation_id, from)?))
    })?;
    // With the database free again. No address: the account was removed just now.
    Ok(me.map(|me| answerable(&me, messages)).unwrap_or_default())
}

fn answerable(me: &str, messages: Vec<MessageRow>) -> Vec<Answerable> {
    let me = &me.to_lowercase();
    // The newest somebody else sent, or the newest if it's all yours.
    let answered = messages.iter().rposition(|m| m.from_address.as_deref().is_none_or(|a| a.to_lowercase() != *me)).or(messages.len().checked_sub(1));
    messages
        .into_iter()
        .enumerate()
        .map(|(i, m)| Answerable {
            answer_this: Some(i) == answered,
            reply: start(me, &m, DraftKind::Reply),
            reply_all: start(me, &m, DraftKind::ReplyAll),
            forward: start(me, &m, DraftKind::Forward),
            message: m,
        })
        .collect()
}

/// How answering one message of a conversation starts. `from`: Trash or Junk, when it's there.
/// None: it isn't here any more.
#[cfg(desktop)]
pub fn start_of(c: &Connection, account_id: i64, conversation_id: &str, message_id: i64, from: Option<Mailbox>, kind: DraftKind) -> Result<Option<Start>> {
    let me: String = c.query_row("SELECT lower(email) FROM accounts WHERE id = ?1", [account_id], |r| r.get(0))?;
    Ok(db::get_thread(c, account_id, conversation_id, from)?.iter().find(|m| m.id == message_id).map(|m| start(&me, m, kind)))
}

/// How answering `m` from the address `me` (lowercase) starts.
fn start(me: &str, m: &MessageRow, kind: DraftKind) -> Start {
    static PREFIXES: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^((re|fw|fwd):[\s\x{feff}]*)+").expect("regex"));
    let not_me = |a: &&str| !a.is_empty() && a.to_lowercase() != me;
    let addresses = |v: &serde_json::Value| -> Vec<String> {
        v.as_array().into_iter().flatten().filter_map(|r| r["address"].as_str()).filter(not_me).map(String::from).collect()
    };
    let sender = m.from_address.as_deref().filter(not_me).map(String::from);
    let (to, cc) = match kind {
        // Following up on your own message goes to who that went to.
        DraftKind::Reply => (sender.map_or_else(|| addresses(&m.to), |s| vec![s]), vec![]),
        DraftKind::ReplyAll => {
            let mut seen = HashSet::new();
            let to = sender.into_iter().chain(addresses(&m.to)).filter(|a| seen.insert(a.clone())).collect();
            (to, addresses(&m.cc))
        }
        DraftKind::Forward | DraftKind::New => (vec![], vec![]),
    };
    let prefix = if kind == DraftKind::Forward { "FW: " } else { "RE: " };
    Start { to: to.join(", "), cc: cc.join(", "), subject: format!("{prefix}{}", PREFIXES.replace(&m.subject, "")) }
}

// ---------- drafts ----------

/// Saves a message as a draft (as it's typed, and when it's closed). Returns the draft's id,
/// which later saves pass back. `had`: the files it had when it was last saved or opened; one
/// attached or taken out elsewhere since stays so.
pub fn save_draft(core: &Core, id: Option<i64>, account_id: i64, mut draft: drafts::DraftDoc, had: Option<Vec<i64>>) -> Result<i64> {
    let id = core.state().db.with(|conn| {
        let tx = conn.transaction()?;
        let c = &tx;
        if let (Some(id), Some(had)) = (id, had) {
            let (came, went) = drafts::files_since(c, id, account_id, &had, &draft.attachments)?;
            draft.attachments.retain(|f| !went.contains(f));
            draft.attachments.extend(came);
        }
        let id = save_in(c, id, account_id, &draft)?;
        tx.commit()?;
        Ok(id)
    })?;
    outbox::kick(core);
    Ok(id)
}

/// Saves a draft and has it go up to the server, in the caller's transaction.
pub fn save_in(c: &Connection, id: Option<i64>, account_id: i64, draft: &drafts::DraftDoc) -> Result<i64> {
    let saved = drafts::save(c, id, account_id, draft)?;
    // Up to the server a moment later (one push for a burst of typing).
    outbox::enqueue_push_draft(c, account_id, saved.id)?;
    // Moved to another account (From changed): its copy in the old one goes.
    if let Some((old_account, remote_id)) = saved.moved_from {
        outbox::enqueue(c, old_account, Some(&remote_id), &Op::DeleteDraft, std::time::Duration::ZERO)?;
    }
    Ok(saved.id)
}

/// Discards a draft and its attached files. `keep_files`: the composer still has them (Ctrl+Z
/// can bring a picture back). `had`: it's only that nothing is left in the composer, which had
/// these files. With one attached elsewhere since, the draft stays, with that. Returns whether it went.
pub fn delete_draft(core: &Core, id: i64, keep_files: bool, had: Option<Vec<i64>>) -> Result<bool> {
    let gone = core.state().db.with(|conn| {
        let tx = conn.transaction()?;
        let c = &tx;
        let kept = had.map(|had| drafts::keep_for_files(c, id, &had)).transpose()?.flatten();
        if let Some(account_id) = kept {
            outbox::enqueue_push_draft(c, account_id, id)?;
        } else if let Some((account_id, remote_id)) = drafts::delete(c, id, keep_files)? {
            outbox::enqueue(c, account_id, Some(&remote_id), &Op::DeleteDraft, std::time::Duration::ZERO)?;
        }
        tx.commit()?;
        Ok(kept.is_none())
    })?;
    outbox::kick(core);
    #[cfg(desktop)]
    crate::agent::requests::settle(core);
    Ok(gone)
}

// ---------- sending ----------

/// Fired when the set of queued sends changes (scheduled list).
pub const EVENT_SCHEDULED: &str = "scheduled-changed";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendInput {
    pub account_id: i64,
    pub kind: DraftKind,
    /// Message being replied to or forwarded.
    pub reference_message_id: Option<i64>,
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub cc: Vec<String>,
    #[serde(default)]
    pub bcc: Vec<String>,
    #[serde(default)]
    pub subject: String,
    /// The text as plain text.
    pub body: String,
    /// The text as the composer's rich text (HTML).
    #[serde(default)]
    pub html: String,
    /// Send later, at this time (RFC 3339). None: after the undo delay.
    #[serde(default)]
    pub send_at: Option<String>,
    /// Ids of files added with `add_draft_file`.
    #[serde(default)]
    pub attachments: Vec<i64>,
    /// Forwards: names of the original's attachments to leave out.
    #[serde(default)]
    pub dropped_attachments: Vec<String>,
    /// The saved draft this is, which sending removes.
    #[serde(default)]
    pub draft_id: Option<i64>,
    /// The files it had when the composer last saved or opened it.
    #[serde(default)]
    pub had: Option<Vec<i64>>,
    /// The conversation it answers, for the draft it's kept as until it has gone.
    #[serde(default)]
    pub conversation_id: Option<String>,
    /// Remind me then (RFC 3339) if nobody has replied.
    #[serde(default)]
    pub remind_at: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(Debug)]
pub struct SendOutcome {
    /// Outbox id, for undo / cancel.
    pub id: i64,
    /// When it goes out (UTC).
    pub send_at: String,
    pub scheduled: bool,
}

/// Queues a message for sending and returns immediately. It waits out the undo delay,
/// or until `send_at` when scheduled.
pub fn send(core: &Core, input: SendInput) -> Result<SendOutcome> {
    let sent = send_if(core, input, None, |_| Ok(()))?;
    // One an agent asked for, and you sent it yourself.
    #[cfg(desktop)]
    crate::agent::requests::settle(core);
    Ok(sent)
}

/// The same, as the user `approved` it for an agent. `still`: whether that holds, in the
/// transaction that queues it.
pub fn send_if(core: &Core, input: SendInput, approved: Option<outbox::Approved>, still: impl FnOnce(&Connection) -> Result<()>) -> Result<SendOutcome> {
    let state = core.state();
    let reference = match input.reference_message_id {
        Some(id) => Some(state.db.with(|c| db::answered_message(c, input.account_id, id, input.conversation_id.as_deref()))?.ok_or_else(|| AppError::Other("original message not found".into()))?),
        None => None,
    };
    if input.kind != DraftKind::New && reference.is_none() {
        return Err(AppError::Other("replies and forwards need the original message".into()));
    }
    let clean = |v: Vec<String>| v.into_iter().map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect::<Vec<_>>();
    let when = input.send_at.as_deref().map(future_time).transpose()?;
    let remind_at = input.remind_at.as_deref().map(future_time).transpose()?;
    if let (Some(remind), Some(goes)) = (remind_at, when)
        && remind <= goes {
        return Err(AppError::Other("the reminder is set for before the message goes".into()));
    }
    let mut attachments = state.db.with(|c| draft_files::describe(c, &input.attachments))?;
    // Pictures taken out of the text again don't go (and don't count).
    attachments.retain(|f| f.content_id.as_ref().is_none_or(|cid| crate::pictures::reference(&input.html, cid).is_some()));
    let total: i64 = attachments.iter().map(|f| f.size).sum();
    if total > draft_files::MAX_TOTAL {
        return Err(AppError::Other(format!(
            "the attachments add up to {}; the most a message can carry is {}",
            draft_files::megabytes(total),
            draft_files::megabytes(draft_files::MAX_TOTAL)
        )));
    }
    let draft = Draft {
        kind: input.kind,
        to: clean(input.to),
        cc: clean(input.cc),
        bcc: clean(input.bcc),
        subject: input.subject,
        body: input.body,
        html: input.html,
        send_at: when.map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
        reference_message_id: input.reference_message_id,
        attachments,
        dropped_attachments: if input.kind == DraftKind::Forward { input.dropped_attachments } else { vec![] },
        draft_id: input.draft_id,
        remind_at: remind_at.map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        approved,
    };
    if matches!(draft.kind, DraftKind::New | DraftKind::Forward) && draft.to.is_empty() && draft.cc.is_empty() && draft.bcc.is_empty() {
        return Err(AppError::Other("add at least one recipient".into()));
    }
    if let Some(bad) = draft.to.iter().chain(&draft.cc).chain(&draft.bcc).find(|a| !a.contains('@')) {
        return Err(AppError::Other(format!("\"{bad}\" isn't an email address")));
    }
    let delay = state.preferences()?.undo_send_secs;
    let at = when.unwrap_or_else(|| chrono::Utc::now() + chrono::Duration::seconds(delay));
    let mut draft = draft;
    let id = state.db.with(|conn| {
        // Kept as a draft until it has gone, out of the Drafts list meanwhile: back there if
        // the send is taken back or fails for good, removed (with its server copy) once it
        // has gone. One not saved as a draft yet is saved now. All or nothing: never a hidden
        // draft without its send.
        let tx = conn.transaction()?;
        let c = &tx;
        still(c)?;
        if let (Some(id), Some(had)) = (draft.draft_id, &input.had) {
            let (came, went) = drafts::files_since(c, id, input.account_id, had, &draft.attachments)?;
            if let Some((f, what)) = came.first().map(|f| (f, "attached to")).or(went.first().map(|f| (f, "taken out of"))) {
                return Err(AppError::Other(format!("{} was {what} this draft somewhere else just now. Check it, then send again.", f.name)));
            }
        }
        draft.draft_id = Some(keep_as_draft(c, input.account_id, input.conversation_id.clone(), &draft)?);
        let id = outbox::enqueue_at(c, input.account_id, reference.as_deref(), &Op::Send(draft.clone()), at)?;
        tx.commit()?;
        Ok(id)
    })?;
    outbox::emit_status(core, state);
    outbox::kick(core);
    let _ = core.emit(EVENT_SCHEDULED, ());
    Ok(SendOutcome { id, send_at: at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true), scheduled: when.is_some() })
}

/// Saves a message about to be sent as a hidden draft, exactly as it goes: what was last
/// typed may not have been saved yet. Returns the draft's id.
fn keep_as_draft(c: &Connection, account_id: i64, conversation_id: Option<String>, d: &Draft) -> Result<i64> {
    let before = d.draft_id.map(|id| drafts::get(c, id)).transpose()?.flatten();
    let doc = drafts::DraftDoc {
        kind: d.kind,
        reference_message_id: d.reference_message_id,
        conversation_id: conversation_id.or(before.as_ref().and_then(|b| b.doc.conversation_id.clone())),
        to: d.to.join(", "),
        cc: d.cc.join(", "),
        bcc: d.bcc.join(", "),
        subject: d.subject.clone(),
        body: d.body.clone(),
        html: d.html.clone(),
        attachments: d.attachments.clone(),
        dropped_attachments: d.dropped_attachments.clone(),
        remind_at: d.remind_at.clone(),
        imported: before.is_some_and(|b| b.doc.imported),
    };
    let saved = drafts::save(c, d.draft_id, account_id, &doc)?;
    if let Some((old_account, remote_id)) = saved.moved_from {
        outbox::enqueue(c, old_account, Some(&remote_id), &Op::DeleteDraft, std::time::Duration::ZERO)?;
    }
    drafts::set_hidden(c, saved.id, true)?;
    Ok(saved.id)
}

/// Takes a send back before it goes (undo send, or cancelling a scheduled one).
/// Returns the draft so the composer can reopen, or None if it has already gone.
pub fn cancel_send(core: &Core, id: i64) -> Result<Option<outbox::QueuedSend>> {
    let state = core.state();
    let taken = state.db.with(|conn| {
        let tx = conn.transaction()?;
        let taken = outbox::take_send(&tx, id)?;
        // Its draft is back (the composer reopens on it).
        if let Some(d) = taken.as_ref().and_then(|q| q.draft.draft_id) {
            outbox::restore_draft(&tx, d)?;
        }
        tx.commit()?;
        Ok(taken)
    })?;
    outbox::emit_status(core, state);
    outbox::kick(core); // what it had made on the server goes
    #[cfg(desktop)]
    if taken.is_some() {
        state.requests.went(core, id, crate::agent::requests::Went::TakenBack);
    }
    let _ = core.emit(EVENT_SCHEDULED, ());
    Ok(taken)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Db, MessageUpsert};
    use crate::drafts::DraftDoc;
    use crate::state::AppState;

    const ME: &str = "boris@peetmail.test";

    fn message(from: Option<&str>, to: &[&str], cc: &[&str], subject: &str) -> MessageRow {
        let people = |v: &[&str]| serde_json::json!(v.iter().map(|a| serde_json::json!({ "name": null, "address": a })).collect::<Vec<_>>());
        MessageRow {
            id: 1,
            subject: subject.into(),
            from_name: None,
            from_address: from.map(String::from),
            to: people(to),
            cc: people(cc),
            received_at: "2026-10-01T10:00:00Z".into(),
            preview: String::new(),
            is_read: true,
            has_attachments: false,
            is_flagged: false,
            folder_role: "inbox".into(),
            message_type: "message".into(),
            meeting_message_type: None,
            labels: vec![],
        }
    }

    #[test]
    fn a_reply_goes_to_the_sender_and_reply_all_to_everyone_but_you() {
        let m = message(Some("sam@x.com"), &["boris@peetmail.test", "ana@x.com", "sam@x.com"], &["lee@x.com", "BORIS@peetmail.test"], "Plan");
        let to = |kind| {
            let s = start(ME, &m, kind);
            (s.to, s.cc)
        };
        assert_eq!(to(DraftKind::Reply), ("sam@x.com".into(), String::new()));
        assert_eq!(to(DraftKind::ReplyAll), ("sam@x.com, ana@x.com".into(), "lee@x.com".into()));
        assert_eq!(to(DraftKind::Forward), (String::new(), String::new()));
    }

    #[test]
    fn answering_your_own_message_goes_to_who_it_went_to() {
        for from in [Some("Boris@Peetmail.test"), Some(""), None] {
            let mut m = message(from, &["ana@x.com", "lee@x.com"], &["kim@x.com"], "Plan");
            m.to.as_array_mut().unwrap().push(serde_json::json!({ "name": "A list with no address", "address": null }));
            assert_eq!(start(ME, &m, DraftKind::Reply).to, "ana@x.com, lee@x.com", "{from:?}");
            let all = start(ME, &m, DraftKind::ReplyAll);
            assert_eq!((all.to.as_str(), all.cc.as_str()), ("ana@x.com, lee@x.com", "kim@x.com"), "{from:?}");
        }
    }

    #[test]
    fn a_subject_has_one_prefix() {
        for (subject, bare) in [("Plan", "Plan"), ("Re: fwd:FW:  Plan", "Plan"), ("Re:\u{feff}FW: Plan", "Plan"), ("Regarding: Plan", "Regarding: Plan"), ("Plan re: B", "Plan re: B"), ("", "")] {
            let m = message(Some("sam@x.com"), &[], &[], subject);
            for (kind, prefix) in [(DraftKind::Reply, "RE: "), (DraftKind::ReplyAll, "RE: "), (DraftKind::Forward, "FW: ")] {
                assert_eq!(start(ME, &m, kind).subject, format!("{prefix}{bare}"));
            }
        }
    }

    #[test]
    fn the_newest_message_from_somebody_else_is_answered_or_else_your_newest() {
        let answered = |from: &[Option<&str>]| {
            let all = answerable("Boris@Peetmail.test", from.iter().map(|f| message(*f, &[], &[], "Plan")).collect());
            all.iter().enumerate().filter(|(_, m)| m.answer_this).map(|(i, _)| i).collect::<Vec<_>>()
        };
        assert_eq!(answered(&[Some("sam@x.com"), Some("ana@x.com"), Some("boris@peetmail.test")]), [1]);
        assert_eq!(answered(&[Some(ME), Some(ME)]), [1]);
        assert_eq!(answered(&[Some(ME), None, Some(ME)]), [1]);
        assert!(answered(&[]).is_empty());
    }

    /// PeetMail with one conversation from Sam. (account, its message)
    fn mailbox() -> (Core, i64, i64) {
        let state = AppState::new(Db::open_in_memory().unwrap());
        let (a, m) = state
            .db
            .with(|c| {
                let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
                let inbox = db::insert_folder(c, a, "INBOX", "inbox", "Inbox")?.id;
                db::upsert_message(c, a, inbox, &MessageUpsert {
                    remote_id: "m1".into(),
                    conversation_id: Some("c1".into()),
                    subject: Some("Plan".into()),
                    from_address: Some("sam@x.com".into()),
                    received_at: Some("2026-10-01T10:00:00Z".into()),
                    ..Default::default()
                })?;
                Ok((a, c.query_row("SELECT id FROM messages", [], |r| r.get(0))?))
            })
            .unwrap();
        (Core::headless(state), a, m)
    }

    fn message_to(account_id: i64, to: &[&str]) -> SendInput {
        serde_json::from_value(serde_json::json!({ "accountId": account_id, "kind": "new", "referenceMessageId": null, "to": to, "subject": "Hi", "body": "Hello" })).unwrap()
    }

    fn waiting(core: &Core) -> usize {
        core.state().db.with(|c| Ok(outbox::queued_sends(c, false)?.len())).unwrap()
    }

    #[test]
    fn a_thread_comes_with_how_each_message_is_answered() {
        let (core, a, m) = mailbox();
        let t = serde_json::to_value(thread(&core, a, "c1", None).unwrap()).unwrap();
        assert_eq!((&t[0]["id"], &t[0]["answerThis"]), (&m.into(), &true.into()));
        assert_eq!(t[0]["replyAll"], serde_json::json!({ "to": "sam@x.com", "cc": "", "subject": "RE: Plan" }));
        assert!(thread(&core, a + 1, "c1", None).unwrap().is_empty());
    }

    #[test]
    fn a_draft_sent_and_taken_back_is_in_drafts_again() {
        let (core, a, _) = mailbox();
        let told = || core.told().into_iter().map(|t| t.0).collect::<Vec<_>>();
        let drafts = || core.state().db.with(|c| drafts::list(c)).unwrap();
        let id = save_draft(&core, None, a, DraftDoc { to: "p@x.com".into(), subject: "Hi".into(), body: "Hel".into(), ..Default::default() }, None).unwrap();
        let out = send(&core, SendInput { draft_id: Some(id), ..message_to(a, &[" p@x.com ", ""]) }).unwrap();
        assert_eq!((waiting(&core), drafts().len(), out.scheduled), (1, 0, false));
        assert_eq!(told(), ["kick", outbox::EVENT_OUTBOX, "kick", EVENT_SCHEDULED], "the draft goes up, then the message waits");
        let back = cancel_send(&core, out.id).unwrap().unwrap();
        assert_eq!((back.draft.to.as_slice(), back.draft.draft_id), (&["p@x.com".to_string()][..], Some(id)));
        assert_eq!((waiting(&core), drafts()[0].draft.body.as_str()), (0, "Hello"), "as it was sent");
        assert_eq!(told(), [outbox::EVENT_OUTBOX, "kick", EVENT_SCHEDULED]);
        assert!(cancel_send(&core, out.id).unwrap().is_none(), "only once");
        assert!(delete_draft(&core, id, false, None).unwrap());
        assert!(drafts().is_empty());
        assert_eq!(told(), [outbox::EVENT_OUTBOX, "kick", EVENT_SCHEDULED, "kick"], "asked again, and the draft thrown away");
    }

    #[test]
    fn what_cant_be_sent_is_refused_and_nothing_waits() {
        let (core, a, m) = mailbox();
        let past = Some("2020-01-01T00:00:00Z".to_string());
        let hour = |h| Some((chrono::Utc::now() + chrono::Duration::hours(h)).to_rfc3339());
        for (input, why) in [
            (message_to(a, &[]), "add at least one recipient"),
            (message_to(a, &["sam"]), "isn't an email address"),
            (SendInput { kind: DraftKind::Reply, ..message_to(a, &["sam@x.com"]) }, "need the original message"),
            (SendInput { kind: DraftKind::Reply, reference_message_id: Some(m + 1), ..message_to(a, &["sam@x.com"]) }, "original message not found"),
            (SendInput { kind: DraftKind::Reply, reference_message_id: Some(m), conversation_id: Some("c2".into()), ..message_to(a, &["sam@x.com"]) }, "original message not found"),
            (SendInput { send_at: past.clone(), ..message_to(a, &["sam@x.com"]) }, "already passed"),
            (SendInput { remind_at: past, ..message_to(a, &["sam@x.com"]) }, "already passed"),
            (SendInput { send_at: hour(2), remind_at: hour(1), ..message_to(a, &["sam@x.com"]) }, "before the message goes"),
        ] {
            let e = send(&core, input).err().unwrap().to_string();
            assert!(e.contains(why), "{e}");
        }
        assert_eq!(waiting(&core), 0);
        assert!(core.state().db.with(|c| drafts::list(c)).unwrap().is_empty());
        send(&core, SendInput { kind: DraftKind::Reply, reference_message_id: Some(m), conversation_id: Some("c1".into()), ..message_to(a, &["sam@x.com"]) }).unwrap();
        assert_eq!(waiting(&core), 1);
    }

    #[test]
    fn a_send_keeps_exactly_what_goes_out_in_its_draft() {
        let db = db::Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            // Written in Outlook, opened here, and changed after the last save.
            let doc = DraftDoc { subject: "Plan".into(), body: "old".into(), imported: true, conversation_id: Some("c1".into()), ..Default::default() };
            let id = drafts::apply_remote(c, a, None, "R1", "v1", &Default::default(), &doc)?.unwrap();
            let going = Draft { kind: DraftKind::New, to: vec!["p@x.com".into(), "s@x.com".into()], subject: "Plan B".into(), body: "new".into(), draft_id: Some(id), ..Default::default() };
            assert_eq!(keep_as_draft(c, a, None, &going)?, id);
            let row = drafts::get(c, id)?.unwrap();
            assert_eq!((row.hidden, row.dirty, row.remote_id.as_deref()), (true, true, Some("R1")));
            assert_eq!((row.doc.to.as_str(), row.doc.subject.as_str(), row.doc.body.as_str()), ("p@x.com, s@x.com", "Plan B", "new"));
            assert_eq!((row.doc.imported, row.doc.conversation_id.as_deref()), (true, Some("c1")), "still sent through Outlook's copy");

            // One that was discarded meanwhile, or never saved, gets a draft of its own.
            drafts::delete(c, id, true)?;
            let again = keep_as_draft(c, a, Some("c2".into()), &going)?;
            assert_ne!(again, id);
            assert_eq!(drafts::list(c)?, [], "out of the list while it's on its way");
            Ok(())
        })
        .unwrap();
    }
}
