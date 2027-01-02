//! Writing for an agent: drafts, which you look over and send yourself. What's written is plain
//! text, with your signature after it, so nothing can hide in how it looks.

use std::sync::LazyLock;

use peetmail_cli::{ids, Code, DraftDelete, DraftEdit, DraftForward, DraftNew, DraftReply, Drafts, Failure};
use regex::Regex;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::access::{not_found, Access};
use super::steps::{self, Part};
use super::triage::in_one;
use super::{text, Answered};
use crate::commands::{signature_of, Signature};
use crate::context::Core;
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
    meta: RemoteMeta,
    op: i64,
}

// ---------- what it says ----------

const SIGNATURE: &str = r#"<div class="peetmail_signature">"#;
/// The composer's signature block, at the end (signatures.ts).
static SIGNATURE_BLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?s)<div class="peetmail_signature">.*</div>\s*$"#).expect("regex"));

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
    let (made, row) = in_one(core.state(), access, |tx| {
        let (account, doc) = make(tx)?;
        let id = compose::save_in(tx, None, account, &doc)?;
        let row = saved(tx, id)?;
        Ok((steps::record(tx, label, &[(steps::Whose::Mail(account), Part::Draft { id, before: None, after: Some(Box::new(row.doc.clone())) })])?, row))
    })?;
    done(core, access, &made, Some(row.id))
}

fn saved(c: &Connection, id: i64) -> Opened<DraftRow> {
    drafts::get(c, id)?.ok_or_else(|| not_found("draft"))
}

/// The draft an agent named, as it saw it.
fn as_seen(state: &AppState, tx: &Connection, access: &Access, id: &ids::Draft, version: i64) -> Opened<DraftRow> {
    let row = saved(tx, access.draft(tx, id)?)?;
    if is_open(state, row.id) {
        return Err(Failure::new(Code::Changed, "The user is writing in that draft just now. Nothing was changed. Ask them to close it first."));
    }
    if row.seq != version {
        return Err(Failure::new(Code::Changed, format!("That draft has changed since you read it. Nothing was done. Read it again: `drafts draft:{}`.", row.id)));
    }
    Ok(row)
}

fn is_open(state: &AppState, id: i64) -> bool {
    *state.writing.lock().unwrap_or_else(|e| e.into_inner()) == Some(id)
}

pub fn edit(core: &Core, access: &Access, r: &DraftEdit) -> Answered {
    let given = |a: &Option<Vec<String>>| a.as_ref().map(|a| addresses(a)).transpose();
    let (to, cc, bcc) = (given(&r.to)?, given(&r.cc)?, given(&r.bcc)?);
    if to.is_none() && cc.is_none() && bcc.is_none() && r.subject.is_none() && r.text.is_none() {
        return Err(Failure::new(Code::Usage, "Say what to change: --to, --cc, --bcc, --subject or --text."));
    }
    let (made, row) = in_one(core.state(), access, |tx| {
        let old = as_seen(core.state(), tx, access, &r.draft, r.version)?;
        let mut doc = old.doc.clone();
        doc.to = to.unwrap_or(doc.to);
        doc.cc = cc.unwrap_or(doc.cc);
        doc.bcc = bcc.unwrap_or(doc.bcc);
        if let Some(s) = &r.subject {
            doc.subject = subject(s);
        }
        if let Some(text) = &r.text {
            let signature = SIGNATURE_BLOCK.find(&doc.html).map(|b| b.as_str().trim_end().to_string()).unwrap_or_default();
            write(&mut doc, text, &signature);
        }
        compose::save_in(tx, Some(old.id), old.account_id, &doc)?;
        let row = saved(tx, old.id)?;
        let part = Part::Draft { id: old.id, before: Some(Box::new(Before { doc: old.doc, remote: None })), after: Some(Box::new(row.doc.clone())) };
        Ok((steps::record(tx, "Changed a draft", &[(steps::Whose::Mail(old.account_id), part)])?, row))
    })?;
    done(core, access, &made, Some(row.id))
}

pub fn delete(core: &Core, access: &Access, r: &DraftDelete) -> Answered {
    let made = in_one(core.state(), access, |tx| {
        let old = as_seen(core.state(), tx, access, &r.draft, r.version)?;
        // Its files stay, for undo.
        let gone = drafts::delete(tx, old.id, true)?;
        let op = gone.map(|(account, remote)| outbox::enqueue(tx, account, Some(&remote), &Op::DeleteDraft, std::time::Duration::ZERO)).transpose()?;
        let remote = old.remote_id.zip(op).map(|(id, op)| Remote { id, version: old.remote_version, meta: old.meta, op });
        let part = Part::Draft { id: old.id, before: Some(Box::new(Before { doc: old.doc, remote })), after: None };
        Ok(steps::record(tx, "Discarded a draft", &[(steps::Whose::Mail(old.account_id), part)])?)
    })?;
    done(core, access, &made, None)
}

fn done(core: &Core, access: &Access, made: &steps::Made, draft: Option<i64>) -> Answered {
    outbox::kick(core);
    let _ = core.emit(EVENT_DRAFTS_CHANGED, ());
    steps::tell(core, Some(made));
    let mut out = json!({ "step": format!("step:{}", made.id), "did": made.label, "changed": 1 });
    if let Some(id) = draft {
        // So that it can be shown to the user without asking for it.
        let one = Drafts { draft: format!("draft:{id}").parse().ok(), ..Drafts::default() };
        out["draft"] = super::mail::drafts(core.state(), access, &one)?["drafts"][0].take();
    }
    Ok(out)
}

// ---------- undo ----------

/// Whether two are the same message. What PeetMail keeps beside it can change by itself.
fn same(a: &DraftDoc, b: &DraftDoc) -> bool {
    let files = |d: &DraftDoc| d.attachments.iter().map(|f| f.id).collect::<Vec<_>>();
    (&a.to, &a.cc, &a.bcc, &a.subject, &a.html, &a.remind_at) == (&b.to, &b.cc, &b.bcc, &b.subject, &b.html, &b.remind_at) && files(a) == files(b)
}

/// Puts a draft back as it was before a step, if it's still as that left it. False: it isn't,
/// or it's open or on its way, and so it was left alone.
pub fn undo(state: &AppState, tx: &Connection, account: i64, id: i64, before: Option<&Before>, after: Option<&DraftDoc>) -> Result<bool> {
    let now = drafts::get(tx, id)?;
    match (now, after) {
        (Some(now), Some(after)) if !now.hidden && !is_open(state, id) && same(&now.doc, after) => {}
        // Discarded, and nobody has brought it back.
        (None, None) => {}
        _ => return Ok(false),
    }
    match (before, after) {
        (None, _) => {
            if let Some((account, remote)) = drafts::delete(tx, id, false)? {
                outbox::enqueue(tx, account, Some(&remote), &Op::DeleteDraft, std::time::Duration::ZERO)?;
            }
        }
        (Some(before), Some(_)) => {
            compose::save_in(tx, Some(id), account, &before.doc)?;
        }
        (Some(before), None) => {
            // If the server's copy hasn't gone yet, it stays. Otherwise it gets a new one.
            let kept = match &before.remote {
                Some(r) if outbox::cancel(tx, r.op)? => Some((r.id.as_str(), r.version.as_deref(), &r.meta)),
                _ => None,
            };
            drafts::put_back(tx, id, account, &before.doc, kept)?;
            outbox::enqueue_push_draft(tx, account, id)?;
        }
    }
    Ok(true)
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
        assert_eq!(SIGNATURE_BLOCK.find(&d.html).unwrap().as_str(), block);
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
}
