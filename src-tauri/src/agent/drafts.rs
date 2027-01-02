//! Writing for an agent: drafts, which you look over and send yourself. What's written is plain
//! text, with your signature after it, so nothing can hide in how it looks.

use std::ops::Range;
use std::sync::LazyLock;

use peetmail_cli::{ids, Code, DraftDelete, DraftEdit, DraftForward, DraftNew, DraftReply, Failure};
use regex::Regex;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::access::{not_found, Access};
use super::steps::{self, Part};
use super::triage::in_one;
use super::{text, Answered};
use crate::commands::{signature_of, Signature};
use crate::context::Core;
use crate::db;
use crate::draft_sync::EVENT_DRAFTS_CHANGED;
use crate::drafts::{self, DraftDoc, DraftRow, RemoteMeta};
use crate::error::Result;
use crate::ops::compose;
use crate::outbox::{self, DraftKind, Op};
use crate::state::AppState;

type Opened<T> = std::result::Result<T, Failure>;

/// A draft as it was, for undo. Its files stay in the database for as long as this does
/// (`draft_files::purge_orphans`).
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Before {
    doc: DraftDoc,
    /// Its version.
    seq: i64,
    /// What it answers, if it was started in Gmail, whether or not its copy is there just now.
    meta: RemoteMeta,
    /// Discarded: the server's copy, and the op that deletes it there.
    remote: Option<Remote>,
}

impl Before {
    pub fn doc(self) -> DraftDoc {
        self.doc
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Remote {
    id: String,
    version: Option<String>,
    op: i64,
}

// ---------- what it says ----------

const SIGNATURE: &str = r#"<div class="peetmail_signature">"#;

/// Where the composer's signature block is (signatures.ts). You can have written more below it.
fn signature_in(html: &str) -> Option<Range<usize>> {
    static DIV: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"</?div\b[^>]*>").expect("regex"));
    let start = html.find(SIGNATURE)?;
    let mut open = 0;
    for tag in DIV.find_iter(&html[start..]) {
        open += if tag.as_str().starts_with("</") { -1 } else { 1 };
        if open == 0 {
            return Some(start..start + tag.end());
        }
    }
    None
}

/// What a draft from the composer says, and its signature by itself.
pub fn without_signature(html: &str) -> (text::Text, String) {
    let Some(at) = signature_in(html) else { return (text::read_composed(html), String::new()) };
    (text::read_composed(&format!("{}{}", &html[..at.start], &html[at.end..])), text::read_composed(&html[at]).text)
}

/// The signature a message starts with, as in the composer (`startingSignature`).
fn starting_signature(s: Option<Signature>, kind: DraftKind) -> String {
    match s {
        // The organisation's mail server adds one.
        Some(s) if !s.managed && !s.html.is_empty() && (kind == DraftKind::New || s.replies) => format!("{SIGNATURE}{}</div>", s.html),
        _ => String::new(),
    }
}

/// The text as the composer has it: a paragraph a line, then the signature (its block, or nothing).
/// And as plain text, as richtext.ts makes it.
fn write(doc: &mut DraftDoc, text: &str, signature: &str) {
    let text = text.replace("\r\n", "\n");
    let text = text.trim_end();
    let escape = |line: &str| line.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let paragraphs: String = text.split('\n').map(|line| format!("<p>{}</p>", escape(line))).collect();
    let signed = text::read_composed(signature).text;
    doc.html = format!("{paragraphs}{signature}");
    doc.body = if signed.trim().is_empty() { text.into() } else { format!("{text}\n\n-- \n{}", signed.trim()) };
}

/// Plain addresses, one each, as the composer's line of them.
fn addresses(given: &[String]) -> Opened<String> {
    let bad = |a: &str| Failure::new(Code::Usage, format!("\"{a}\" isn't an email address. Give each one by itself, without a name."));
    // An empty one is for taking out who's there.
    let given: Vec<&str> = given.iter().map(|a| a.trim()).filter(|a| !a.is_empty()).collect();
    for a in &given {
        let ok = a.split_once('@').is_some_and(|(name, host)| !name.is_empty() && !host.is_empty()) && !a.contains(|c: char| c.is_whitespace() || c.is_control() || ",;<>\"()".contains(c)) && a.matches('@').count() == 1;
        if !ok {
            return Err(bad(a));
        }
    }
    Ok(given.join(", "))
}

/// A subject is one line.
fn subject(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------- writing ----------

pub fn new(core: &Core, access: &Access, r: &DraftNew) -> Answered {
    let account = access.mail(Some(&r.account))?.pop().ok_or_else(|| not_found("mail account"))?;
    let mut doc = DraftDoc { to: addresses(&r.to)?, cc: addresses(&r.cc)?, bcc: addresses(&r.bcc)?, subject: subject(&r.subject), ..DraftDoc::default() };
    add(core, access, "Wrote a draft", |c| {
        write(&mut doc, &r.text, &starting_signature(signature_of(c, account)?, DraftKind::New));
        Ok((account, doc))
    })
}

pub fn reply(core: &Core, access: &Access, r: &DraftReply) -> Answered {
    let kind = if r.all { DraftKind::ReplyAll } else { DraftKind::Reply };
    answering(core, access, &r.message, kind, &r.text, |_| Ok(()))
}

pub fn forward(core: &Core, access: &Access, r: &DraftForward) -> Answered {
    let to = addresses(&r.to)?;
    answering(core, access, &r.message, DraftKind::Forward, &r.text, |doc| {
        doc.to = to;
        Ok(())
    })
}

fn answering(core: &Core, access: &Access, message: &ids::Message, kind: DraftKind, text: &str, finish: impl FnOnce(&mut DraftDoc) -> Opened<()>) -> Answered {
    add(core, access, if kind == DraftKind::Forward { "Wrote a forward" } else { "Wrote a reply" }, |c| {
        let at = access.message(c, message)?;
        // As the composer starts it: who it's to, and its subject.
        let start = compose::start_of(c, at.account, &at.conversation, at.id, super::mail::hidden_mailbox(at.folder.as_deref()), kind)?.ok_or_else(|| not_found("message"))?;
        let mut doc = DraftDoc { kind, reference_message_id: Some(at.id), conversation_id: Some(at.conversation), to: start.to, cc: start.cc, subject: start.subject, ..DraftDoc::default() };
        finish(&mut doc)?;
        write(&mut doc, text, &starting_signature(signature_of(c, at.account)?, kind));
        Ok((at.account, doc))
    })
}

/// Saves a new one.
fn add(core: &Core, access: &Access, label: &str, make: impl FnOnce(&Connection) -> Opened<(i64, DraftDoc)>) -> Answered {
    let (made, draft) = in_one(core.state(), access, |tx, _| {
        let (account, doc) = make(tx)?;
        let id = compose::save_in(tx, None, account, &doc)?;
        let row = saved(tx, id)?;
        let made = steps::record(tx, label, &[(steps::Whose::Mail(account), Part::Draft { id, before: None, after: Some(Box::new(row.doc)) })])?;
        Ok((made, super::mail::one_draft(tx, access, id)?))
    })?;
    done(core, access, &made, Some(draft))
}

fn saved(c: &Connection, id: i64) -> Opened<DraftRow> {
    drafts::get(c, id)?.ok_or_else(|| not_found("draft"))
}

/// The draft an agent named, as it saw it.
pub fn as_seen(state: &AppState, tx: &Connection, access: &Access, id: &ids::Draft, version: i64) -> Opened<DraftRow> {
    let row = saved(tx, access.draft(tx, id)?)?;
    if is_open(state, row.id) {
        return Err(Failure::new(Code::Changed, "The user is writing in that draft just now. Nothing was changed. Ask them to close it first."));
    }
    if row.seq != version {
        return Err(Failure::new(Code::Changed, format!("That draft has changed since you read it. Nothing was done. Read it again: `drafts draft:{}`.", row.id)));
    }
    Ok(row)
}

/// You're writing in it just now.
pub fn is_open(state: &AppState, id: i64) -> bool {
    *state.writing.lock().unwrap_or_else(|e| e.into_inner()) == Some(id)
}

pub fn edit(core: &Core, access: &Access, r: &DraftEdit) -> Answered {
    let given = |a: &Option<Vec<String>>| a.as_ref().map(|a| addresses(a)).transpose();
    let (to, cc, bcc) = (given(&r.to)?, given(&r.cc)?, given(&r.bcc)?);
    if to.is_none() && cc.is_none() && bcc.is_none() && r.subject.is_none() && r.text.is_none() {
        return Err(Failure::new(Code::Usage, "Say what to change: --to, --cc, --bcc, --subject or --text."));
    }
    let (made, draft) = in_one(core.state(), access, |tx, _| {
        let old = as_seen(core.state(), tx, access, &r.draft, r.version)?;
        let mut doc = old.doc.clone();
        doc.to = to.unwrap_or(doc.to);
        doc.cc = cc.unwrap_or(doc.cc);
        doc.bcc = bcc.unwrap_or(doc.bcc);
        if let Some(s) = &r.subject {
            doc.subject = subject(s);
        }
        if let Some(text) = &r.text {
            let signature = signature_in(&doc.html).map(|at| doc.html[at].to_string()).unwrap_or_default();
            write(&mut doc, text, &signature);
            // Pictures that were in the text go with it. Those of the signature aren't among these.
            doc.attachments.retain(|f| f.content_id.as_ref().is_none_or(|id| doc.html.contains(&format!("cid:{id}"))));
        }
        compose::save_in(tx, Some(old.id), old.account_id, &doc)?;
        let row = saved(tx, old.id)?;
        let part = Part::Draft { id: old.id, before: Some(Box::new(Before { doc: old.doc, seq: old.seq, meta: old.meta, remote: None })), after: Some(Box::new(row.doc)) };
        let made = steps::record(tx, "Changed a draft", &[(steps::Whose::Mail(old.account_id), part)])?;
        Ok((made, super::mail::one_draft(tx, access, old.id)?))
    })?;
    done(core, access, &made, Some(draft))
}

pub fn delete(core: &Core, access: &Access, r: &DraftDelete) -> Answered {
    let made = in_one(core.state(), access, |tx, _| {
        let old = as_seen(core.state(), tx, access, &r.draft, r.version)?;
        if !comes_back(tx, &old)? {
            return Err(Failure::new(Code::Failed, "That draft was written in Outlook, or has something attached there, and PeetMail couldn't bring all of it back if this was a mistake. Nothing was changed. Ask the user to discard it themselves."));
        }
        // Its files stay, for undo.
        let gone = drafts::delete(tx, old.id, true)?;
        let op = gone.map(|(account, remote)| outbox::enqueue(tx, account, Some(&remote), &Op::DeleteDraft, std::time::Duration::ZERO)).transpose()?;
        let remote = old.remote_id.zip(op).map(|(id, op)| Remote { id, version: old.remote_version, op });
        let part = Part::Draft { id: old.id, before: Some(Box::new(Before { doc: old.doc, seq: old.seq, meta: old.meta, remote })), after: None };
        Ok(steps::record(tx, "Discarded a draft", &[(steps::Whose::Mail(old.account_id), part)])?)
    })?;
    done(core, access, &made, None)
}

/// Whether all of a draft is here, or can be got again, so that discarding it can be undone.
/// Outlook keeps what a reply written there answers, and some attachments (`ServerFiles::others`),
/// in its own copy only. One that answers or forwards gets those again from the original.
fn comes_back(c: &Connection, draft: &DraftRow) -> Result<bool> {
    let others = draft.meta.files.as_ref().is_some_and(|f| !f.others.is_empty());
    let only_there = draft.doc.imported || (draft.doc.kind == DraftKind::New && others);
    Ok(draft.remote_id.is_none() || !only_there || db::account_provider(c, draft.account_id)? == "google")
}

/// `draft`: as it was saved. It isn't looked at again: you can have written in it since.
fn done(core: &Core, access: &Access, made: &steps::Made, draft: Option<Value>) -> Answered {
    outbox::kick(core);
    let _ = core.emit(EVENT_DRAFTS_CHANGED, ());
    steps::tell(core, Some(made));
    super::requests::settle(core);
    let mut out = json!({ "step": format!("step:{}", made.id), "did": made.label, "changed": 1 });
    // So that it can be shown to the user without asking for it. Unless agents may not see it any
    // more: it has been done all the same, and the answer says so.
    if let Some(draft) = draft.filter(|_| Access::load(core.state()).is_ok_and(|now| now.as_ref() == Some(access))) {
        out["draft"] = draft;
    }
    Ok(out)
}

// ---------- undo ----------

/// Whether two would send the same message. What PeetMail keeps beside it can change by itself.
fn same(a: &DraftDoc, b: &DraftDoc) -> bool {
    let files = |d: &DraftDoc| d.attachments.iter().map(|f| f.id).collect::<Vec<_>>();
    // Without HTML (from before there was any), the plain text is the message.
    let text = |d: &DraftDoc| if d.html.is_empty() { d.body.clone() } else { String::new() };
    (a.kind, a.reference_message_id, &a.dropped_attachments) == (b.kind, b.reference_message_id, &b.dropped_attachments)
        && (&a.to, &a.cc, &a.bcc, &a.subject, &a.html, &a.remind_at) == (&b.to, &b.cc, &b.bcc, &b.subject, &b.html, &b.remind_at)
        && files(a) == files(b)
        && text(a) == text(b)
}

/// Whether a draft is still as a step left it, in the account it was in then, and neither open nor
/// on its way. One that was new goes, so nothing may have been added to it in Outlook.
pub fn as_left(state: &AppState, tx: &Connection, account: i64, id: i64, before: Option<&Before>, after: Option<&DraftDoc>) -> Result<bool> {
    Ok(match (drafts::get(tx, id)?, after) {
        (Some(now), Some(after)) => {
            now.account_id == account && !now.hidden && !is_open(state, id) && same(&now.doc, after) && (before.is_some() || comes_back(tx, &now)?)
        }
        // Discarded, and nobody has brought it back.
        (None, None) => true,
        _ => false,
    })
}

/// Puts a draft back as it was before a step, once it's known to be as that left it (`as_left`).
pub fn undo(tx: &Connection, account: i64, id: i64, before: Option<&Before>) -> Result<()> {
    let there = drafts::get(tx, id)?.is_some();
    match (before, there) {
        (None, _) => {
            if let Some((account, remote)) = drafts::delete(tx, id, false)? {
                outbox::enqueue(tx, account, Some(&remote), &Op::DeleteDraft, std::time::Duration::ZERO)?;
            }
        }
        (Some(before), true) => {
            compose::save_in(tx, Some(id), account, &before.doc)?;
        }
        (Some(before), false) => {
            // If the server's copy hasn't gone yet, it stays. Otherwise it gets a new one.
            let kept = match &before.remote {
                Some(r) if outbox::cancel(tx, r.op)? => Some((r.id.as_str(), r.version.as_deref())),
                _ => None,
            };
            // A new one still belongs to the conversation it answers. Its attachments there are others.
            let meta = RemoteMeta { files: before.meta.files.clone().filter(|_| kept.is_some()), ..before.meta.clone() };
            drafts::put_back(tx, id, account, before.seq, &before.doc, kept, &meta)?;
            outbox::enqueue_push_draft(tx, account, id)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_an_agent_writes_is_text_and_looks_like_the_composers() {
        let mut d = DraftDoc::default();
        write(&mut d, "Hi <b>Sam</b> & co,\r\n\r\nSee you\n\n", "");
        assert_eq!((d.html.as_str(), d.body.as_str()), ("<p>Hi &lt;b&gt;Sam&lt;/b&gt; &amp; co,</p><p></p><p>See you</p>", "Hi <b>Sam</b> & co,\n\nSee you"));
        write(&mut d, "- one\n- two\n\nBye", "");
        assert_eq!(text::read_composed(&d.html).text, "- one\n- two\n\nBye");
        let s = |managed, replies| Some(Signature { address: "a".into(), html: "<p>Ana</p><p>Peet</p>".into(), replies, managed });
        let block = starting_signature(s(false, false), DraftKind::New);
        write(&mut d, "Hi", &block);
        assert_eq!((d.html.as_str(), d.body.as_str()), (r#"<p>Hi</p><div class="peetmail_signature"><p>Ana</p><p>Peet</p></div>"#, "Hi\n\n-- \nAna\nPeet"));
        assert_eq!(&d.html[signature_in(&d.html).unwrap()], block);
        assert_eq!([starting_signature(s(false, false), DraftKind::Reply), starting_signature(s(true, true), DraftKind::New), starting_signature(None, DraftKind::New)], ["", "", ""]);
        assert_eq!(starting_signature(s(false, true), DraftKind::Forward), block);
    }

    #[test]
    fn an_address_is_one_address() {
        let all = |a: &[&str]| addresses(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(all(&["sam@x.com", "o'neil+a@y.co"]).unwrap(), "sam@x.com, o'neil+a@y.co");
        assert_eq!((all(&[]).unwrap(), all(&[""]).unwrap()), ("".into(), "".into()));
        for bad in ["sam", "Sam <sam@x.com>", "a@x.com, b@y.com", "a@x.com;b@y.com", "a@x.com\nbcc: b@y.com", "@x.com", "a@", "a@b@c"] {
            assert_eq!(all(&[bad]).unwrap_err().code, Code::Usage, "{bad}");
        }
    }

    #[test]
    fn what_was_written_isnt_shown_once_agents_may_not_see_it() {
        let m = crate::agent::triage_tests::Mail::new();
        let access = Access::granted(m.core.state()).unwrap();
        let said = || done(&m.core, &access, &steps::Made { id: 1, label: "Changed a draft".into() }, Some(json!({ "subject": "Lunch" }))).unwrap();
        assert_eq!(said()["draft"]["subject"], "Lunch");
        m.db(|c| Access::tick_mail(c, m.a, false));
        assert_eq!((said().get("draft"), &said()["step"]), (None, &json!("step:1")));
    }
}
