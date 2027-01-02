//! Agents' drafts and chats, and taking back what they did with them.

use peetmail_cli::{ChatDone, ChatInbox, ChatRead, ChatSnooze, Chats, Code, DraftDelete, DraftEdit, DraftForward, DraftNew, DraftReply, Drafts, Request};
use serde_json::{json, Value};

use super::access::Access;
use super::steps;
use super::triage_tests::Mail;
use crate::chat::{AccountId, Chat, Message};
use crate::drafts::{self, DraftDoc};
use crate::outbox::DraftKind;
use crate::{db, draft_files, ops};

const ACCT: &str = "ana@y.com";

fn new(m: &Mail, text: &str) -> Request {
    Request::DraftNew(DraftNew { account: format!("mail:{}", m.a).parse().unwrap(), to: vec!["sam@x.com".into()], cc: vec![], bcc: vec![], subject: "Lunch\nBcc: eve@x.com".into(), text: text.into() })
}

fn edit(draft: &Value) -> DraftEdit {
    DraftEdit { draft: draft["draft"].as_str().unwrap().parse().unwrap(), version: draft["version"].as_i64().unwrap(), to: None, cc: None, bcc: None, subject: None, text: None }
}

fn delete(draft: &Value) -> Request {
    Request::DraftDelete(DraftDelete { draft: draft["draft"].as_str().unwrap().parse().unwrap(), version: draft["version"].as_i64().unwrap() })
}

impl Mail {
    fn drafts(&self) -> Vec<(i64, DraftDoc)> {
        self.db(|c| Ok(drafts::list(c)?.into_iter().map(|d| (d.id, d.draft)).collect()))
    }

    fn ops(&self) -> Vec<String> {
        self.db(|c| {
            let mut stmt = c.prepare("SELECT json_extract(op, '$.type') FROM outbox ORDER BY id")?;
            let all = stmt.query_map([], |r| r.get(0))?;
            Ok(all.collect::<rusqlite::Result<_>>()?)
        })
    }

    fn sign(&self, replies: bool) {
        self.db(|c| db::set_setting(c, "signature:ana@x.com", &json!({ "html": "<p>Ana</p>", "replies": replies }).to_string()));
    }

    /// The draft, as the answer to what an agent did with it has it.
    async fn wrote(&self, r: Request) -> (String, Value) {
        let got = self.ask(r).await.unwrap();
        (got["step"].as_str().unwrap().into(), got["draft"].clone())
    }
}

#[tokio::test]
async fn a_new_draft_is_text_with_the_signature_after_it_and_goes_to_the_server() {
    let m = Mail::new();
    m.sign(false);
    m.core.told();
    let (step, draft) = m.wrote(new(&m, "Hi Sam,\n\n<img src=x>")).await;
    assert_eq!((&draft["to"], &draft["subject"], &draft["text"], &draft["account"]), (&json!("sam@x.com"), &json!("Lunch Bcc: eve@x.com"), &json!("Hi Sam,\n\n<img src=x>"), &json!(format!("mail:{}", m.a))));
    assert_eq!(draft["signature"], "Ana");
    let (_, doc) = m.drafts().pop().unwrap();
    assert_eq!(doc.html, r#"<p>Hi Sam,</p><p></p><p>&lt;img src=x&gt;</p><div class="peetmail_signature"><p>Ana</p></div>"#);
    assert_eq!((doc.kind, m.ops()), (DraftKind::New, vec!["pushDraft".to_string()]), "nothing is sent");
    let told = m.core.told();
    assert!(["drafts-changed", "agent-step", "kick"].iter().all(|e| told.iter().any(|t| t.0 == *e)), "{told:?}");
    assert_eq!(m.undo(&step).await["undone"], 1);
    assert!(m.drafts().is_empty());
    for bad in ["sam", "Sam <sam@x.com>"] {
        let Request::DraftNew(mut r) = new(&m, "x") else { unreachable!() };
        r.to = vec![bad.into()];
        assert_eq!(m.ask(Request::DraftNew(r)).await.unwrap_err().code, Code::Usage);
    }
    assert!(m.drafts().is_empty());
}

#[tokio::test]
async fn a_reply_goes_to_who_the_composer_would_send_it_to() {
    let m = Mail::new();
    m.sign(true);
    m.db(|c| Ok(c.execute(r#"UPDATE messages SET from_address = 'sam@x.com', subject = 'Re: Plan', to_json = '[{"address":"Ana@x.com"},{"address":"lee@x.com"}]', cc_json = '[{"address":"kim@x.com"}]' WHERE remote_id = 'm3'"#, [])?));
    let id = || m.id("m3").parse().unwrap();
    let (_, one) = m.wrote(Request::DraftReply(DraftReply { message: id(), all: false, text: "Yes".into() })).await;
    assert_eq!((&one["to"], &one["cc"], &one["subject"], &one["text"], &one["answers"], &one["kind"]), (&json!("sam@x.com"), &json!(""), &json!("RE: Plan"), &json!("Yes"), &json!(m.id("m3")), &json!("reply")));
    let (_, all) = m.wrote(Request::DraftReply(DraftReply { message: id(), all: true, text: "Yes".into() })).await;
    assert_eq!((&all["to"], &all["cc"]), (&json!("sam@x.com, lee@x.com"), &json!("kim@x.com")));
    let (_, forward) = m.wrote(Request::DraftForward(DraftForward { message: id(), to: vec!["bo@x.com".into()], text: String::new() })).await;
    assert_eq!((&forward["to"], &forward["subject"], &forward["kind"]), (&json!("bo@x.com"), &json!("FW: Plan"), &json!("forward")));
    let shown = ops::compose::thread(&m.core, m.a, "c2", None).unwrap();
    let doc = &m.drafts()[2].1;
    assert_eq!((&doc.to, &doc.subject, doc.reference_message_id, doc.conversation_id.as_deref()), (&shown[0].reply.to, &shown[0].reply.subject, Some(shown[0].message.id), Some("c2")));
}

#[tokio::test]
async fn only_what_is_given_changes_and_undo_brings_back_the_text() {
    let m = Mail::new();
    m.sign(false);
    let (_, draft) = m.wrote(new(&m, "One")).await;
    let before = m.drafts();
    let (step, edited) = m.wrote(Request::DraftEdit(DraftEdit { text: Some("Two".into()), cc: Some(vec!["lee@x.com".into()]), ..edit(&draft) })).await;
    assert_eq!((&edited["to"], &edited["cc"], &edited["text"]), (&json!("sam@x.com"), &json!("lee@x.com"), &json!("Two")));
    // By what it was before, nothing more is changed.
    let stale = m.ask(Request::DraftEdit(DraftEdit { text: Some("Three".into()), ..edit(&draft) })).await.unwrap_err();
    assert_eq!((stale.code, m.ask(delete(&draft)).await.unwrap_err().code), (Code::Changed, Code::Changed));
    assert_eq!(m.ask(Request::DraftEdit(edit(&edited))).await.unwrap_err().code, Code::Usage, "nothing to change");
    assert_eq!(m.undo(&step).await["undone"], 1);
    assert_eq!(m.drafts(), before);
    // An empty address takes them out.
    let now = m.ask(Request::Drafts(Drafts::default())).await.unwrap()["drafts"][0].clone();
    assert_eq!(m.wrote(Request::DraftEdit(DraftEdit { to: Some(vec!["".into()]), ..edit(&now) })).await.1["to"], "");
}

#[tokio::test]
async fn a_draft_changed_since_stays_as_it_is_when_its_step_is_undone() {
    let m = Mail::new();
    let (step, draft) = m.wrote(new(&m, "One")).await;
    let (id, doc) = m.drafts().pop().unwrap();
    // You write on.
    ops::compose::save_draft(&m.core, Some(id), m.a, DraftDoc { html: "<p>One, and more</p>".into(), ..doc }, None).unwrap();
    let undone = m.undo(&step).await;
    assert_eq!((&undone["undone"], &undone["leftAlone"]), (&json!(0), &json!([draft["draft"]])));
    assert_eq!(m.drafts()[0].1.html, "<p>One, and more</p>");
    // It's sent: out of the list, and nobody's to change.
    m.db(|c| drafts::set_hidden(c, id, true));
    assert_eq!(m.ask(delete(&draft)).await.unwrap_err().code, Code::NotFound);
    assert_eq!(m.undo(&step).await["undone"], 0);
}

#[tokio::test]
async fn a_draft_thats_on_its_way_out_isnt_taken_back() {
    let m = Mail::new();
    let (step, _) = m.wrote(new(&m, "One")).await;
    let id = m.drafts()[0].0;
    m.db(|c| drafts::set_hidden(c, id, true));
    assert_eq!(m.undo(&step).await["undone"], 0);
    assert!(m.db(|c| drafts::get(c, id)).is_some());
}

#[tokio::test]
async fn the_draft_youre_writing_in_is_left_alone() {
    let m = Mail::new();
    let (step, draft) = m.wrote(new(&m, "One")).await;
    let id = m.drafts()[0].0;
    *m.core.state().writing.lock().unwrap() = Some(id);
    assert_eq!(m.ask(Request::DraftEdit(DraftEdit { text: Some("Two".into()), ..edit(&draft) })).await.unwrap_err().code, Code::Changed);
    assert_eq!(m.ask(delete(&draft)).await.unwrap_err().code, Code::Changed);
    assert_eq!(m.undo(&step).await["undone"], 0);
    *m.core.state().writing.lock().unwrap() = None;
    assert!(m.ask(delete(&draft)).await.is_ok());
}

#[tokio::test]
async fn a_discarded_draft_comes_back_with_its_files() {
    for gone_from_server in [false, true] {
        let m = Mail::new();
        let id = m.db(|c| {
            let file = draft_files::add(c, "plan.pdf", "application/pdf", b"%PDF")?;
            let id = drafts::save(c, None, m.a, &DraftDoc { subject: "Plan".into(), attachments: vec![file], ..DraftDoc::default() })?.id;
            c.execute("UPDATE drafts SET remote_id = 'r1', remote_version = 'v1', dirty = 0", [])?;
            Ok(id)
        });
        let before = m.drafts();
        let draft = m.ask(Request::Drafts(Drafts::default())).await.unwrap()["drafts"][0].clone();
        let got = m.ask(delete(&draft)).await.unwrap();
        assert_eq!((m.drafts().len(), m.ops(), got.get("draft")), (0, vec!["deleteDraft".to_string()], None));
        // PeetMail is started again meanwhile.
        m.db(|c| draft_files::purge_orphans(c));
        if gone_from_server {
            m.db(|c| Ok(c.execute("DELETE FROM outbox", [])?));
        }
        assert_eq!(m.undo(got["step"].as_str().unwrap()).await["undone"], 1);
        assert_eq!((m.drafts(), m.ops()), (before.clone(), vec!["pushDraft".to_string()]));
        let (row, file) = m.db(|c| Ok((drafts::get(c, id)?.unwrap(), draft_files::data(c, before[0].1.attachments[0].id)?)));
        assert_eq!((row.remote_id.as_deref(), row.dirty, file), (if gone_from_server { None } else { Some("r1") }, true, Some(b"%PDF".to_vec())));
        // Once nothing needs them, the files go.
        m.db(|c| {
            drafts::delete(c, id, true)?;
            c.execute("DELETE FROM agent_steps", [])?;
            assert_eq!(draft_files::purge_orphans(c)?, 1);
            Ok(())
        });
    }
}

#[tokio::test]
async fn a_draft_that_goes_from_another_account_now_is_left_alone() {
    let m = Mail::new();
    let (made, draft) = m.wrote(new(&m, "One")).await;
    let (edited, _) = m.wrote(Request::DraftEdit(DraftEdit { subject: Some("Dinner".into()), ..edit(&draft) })).await;
    let (id, doc) = m.drafts().pop().unwrap();
    // You pick the other account, which agents may not use, and change nothing else.
    ops::compose::save_draft(&m.core, Some(id), m.b, doc.clone(), None).unwrap();
    let ops = m.ops();
    for step in [edited, made] {
        assert_eq!(m.undo(&step).await["undone"], 0);
        let now = m.db(|c| drafts::get(c, id)).unwrap();
        assert_eq!((now.account_id, now.doc, m.ops()), (m.b, doc.clone(), ops.clone()));
    }
}

#[tokio::test]
async fn a_file_you_left_out_of_a_forward_stays_out() {
    let m = Mail::new();
    let (_, draft) = m.wrote(Request::DraftForward(DraftForward { message: m.id("m3").parse().unwrap(), to: vec![], text: String::new() })).await;
    let (step, _) = m.wrote(Request::DraftEdit(DraftEdit { subject: Some("FYI".into()), ..edit(&draft) })).await;
    let (id, doc) = m.drafts().pop().unwrap();
    ops::compose::save_draft(&m.core, Some(id), m.a, DraftDoc { dropped_attachments: vec!["salaries.xlsx".into()], ..doc }, None).unwrap();
    assert_eq!(m.undo(&step).await["undone"], 0);
    assert_eq!(m.drafts()[0].1.dropped_attachments, ["salaries.xlsx"]);
}

/// A draft the server has too, as the agent sees it.
async fn on_the_server(m: &Mail, account: i64, doc: DraftDoc, meta: Value) -> (i64, Value) {
    let id = m.db(|c| {
        let id = drafts::save(c, None, account, &doc)?.id;
        c.execute("UPDATE drafts SET remote_id = 'r1', remote_version = 'v1', remote_meta = ?2, dirty = 0 WHERE id = ?1", rusqlite::params![id, meta.to_string()])?;
        Ok(id)
    });
    (id, m.ask(Request::Drafts(Drafts::default())).await.unwrap()["drafts"][0].clone())
}

#[tokio::test]
async fn a_reply_started_in_gmail_still_answers_its_conversation_once_its_back() {
    let m = Mail::new();
    let (id, draft) = on_the_server(&m, m.a, DraftDoc { subject: "Re: Plan".into(), imported: true, ..DraftDoc::default() }, json!({ "thread_id": "t1", "in_reply_to": "<a@x.com>", "references": "<a@x.com>" })).await;
    let got = m.ask(delete(&draft)).await.unwrap();
    m.db(|c| Ok(c.execute("DELETE FROM outbox", [])?));
    m.undo(got["step"].as_str().unwrap()).await;
    let now = m.db(|c| drafts::get(c, id)).unwrap();
    assert_eq!((now.remote_id, now.meta.thread_id.as_deref(), now.meta.in_reply_to.as_deref()), (None, Some("t1"), Some("<a@x.com>")));
    // The same again, before its new copy is there.
    let draft = m.ask(Request::Drafts(Drafts::default())).await.unwrap()["drafts"][0].clone();
    let got = m.ask(delete(&draft)).await.unwrap();
    m.undo(got["step"].as_str().unwrap()).await;
    assert_eq!(m.db(|c| drafts::get(c, id)).unwrap().meta, now.meta);
}

#[tokio::test]
async fn what_only_outlook_has_isnt_discarded() {
    let others = json!({ "files": { "ids": [], "others": ["a1"] } });
    let cases = [
        (DraftDoc { imported: true, ..DraftDoc::default() }, json!({}), false),
        (DraftDoc::default(), others.clone(), false),
        (DraftDoc::default(), json!({ "files": { "ids": ["a1"], "others": [] } }), true),
        // The original's attachments, which are got again.
        (DraftDoc { kind: DraftKind::Forward, ..DraftDoc::default() }, others, true),
    ];
    for (doc, meta, goes) in cases {
        let m = Mail::new();
        m.db(|c| Access::tick_mail(c, m.b, true));
        let (_, draft) = on_the_server(&m, m.b, DraftDoc { subject: "Plan".into(), ..doc.clone() }, meta).await;
        let got = m.ask(delete(&draft)).await;
        assert_eq!((got.is_ok(), m.drafts().is_empty()), (goes, goes), "{doc:?}: {got:?}");
    }
}

#[tokio::test]
async fn a_version_is_never_used_again() {
    let m = Mail::new();
    let (_, first) = m.wrote(new(&m, "One")).await;
    let (_, second) = m.wrote(Request::DraftEdit(DraftEdit { text: Some("Two".into()), ..edit(&first) })).await;
    let gone = m.ask(delete(&second)).await.unwrap();
    m.undo(gone["step"].as_str().unwrap()).await;
    for old in [&first, &second] {
        assert_eq!(m.ask(delete(old)).await.unwrap_err().code, Code::Changed);
    }
}

#[tokio::test]
async fn the_signature_is_apart_from_the_text() {
    let m = Mail::new();
    m.sign(false);
    let (_, draft) = m.wrote(new(&m, "One")).await;
    // What was read and given back is no more than that.
    let (_, same) = m.wrote(Request::DraftEdit(DraftEdit { text: Some(draft["text"].as_str().unwrap().into()), ..edit(&draft) })).await;
    assert_eq!((&same["text"], &same["signature"]), (&json!("One"), &json!("Ana")));
    // You write on below it, with a picture in the text.
    let (id, doc) = m.drafts().pop().unwrap();
    let picture = m.db(|c| draft_files::add_with(c, "a.png", "image/png", b"png", Some("p1")));
    let html = format!("{}<p>PS: call me</p><p><img src=\"cid:p1\"></p>", doc.html);
    ops::compose::save_draft(&m.core, Some(id), m.a, DraftDoc { html, attachments: vec![picture.clone()], ..doc }, None).unwrap();
    let now = m.ask(Request::Drafts(Drafts::default())).await.unwrap()["drafts"][0].clone();
    assert!(now["text"].as_str().unwrap().contains("PS: call me") && now["signature"] == "Ana", "{now}");
    let before = m.drafts();
    let (step, _) = m.wrote(Request::DraftEdit(DraftEdit { text: Some("Two".into()), ..edit(&now) })).await;
    let doc = &m.drafts()[0].1;
    assert_eq!((doc.html.as_str(), doc.attachments.len()), (r#"<p>Two</p><div class="peetmail_signature"><p>Ana</p></div>"#, 0));
    m.undo(&step).await;
    assert_eq!(m.drafts(), before);
    assert!(m.db(|c| draft_files::data(c, picture.id)).is_some());
}

#[tokio::test]
async fn files_of_a_draft_go_with_the_step_that_kept_them() {
    let m = Mail::new();
    let file = m.db(|c| draft_files::add(c, "plan.pdf", "application/pdf", b"%PDF"));
    let (_, draft) = on_the_server(&m, m.a, DraftDoc { attachments: vec![file.clone()], ..DraftDoc::default() }, json!({})).await;
    m.ask(delete(&draft)).await.unwrap();
    let there = || m.db(|c| draft_files::data(c, file.id)).is_some();
    m.db(|c| steps::forget_old(c));
    assert!(there());
    m.db(|c| Ok(c.execute("UPDATE agent_steps SET at = '2020-01-01T00:00:00.000Z'", [])?));
    m.db(|c| steps::forget_old(c));
    assert!(!there());
}

#[tokio::test]
async fn a_draft_with_something_attached_in_outlook_isnt_undone_away() {
    let m = Mail::new();
    m.db(|c| Access::tick_mail(c, m.b, true));
    let (step, _) = m.wrote(Request::DraftNew(DraftNew { account: format!("mail:{}", m.b).parse().unwrap(), to: vec![], cc: vec![], bcc: vec![], subject: "Plan".into(), text: "One".into() })).await;
    m.db(|c| Ok(c.execute("UPDATE drafts SET remote_id = 'r1', dirty = 0, remote_meta = ?1", [json!({ "files": { "ids": [], "others": ["a1"] } }).to_string()])?));
    assert_eq!((&m.undo(&step).await["undone"], m.drafts().len()), (&json!(0), 1));
}

#[tokio::test]
async fn a_file_two_drafts_have_stays_until_neither_does() {
    let m = Mail::new();
    let file = m.db(|c| draft_files::add(c, "plan.pdf", "application/pdf", b"%PDF"));
    let (id, draft) = on_the_server(&m, m.a, DraftDoc { attachments: vec![file.clone()], ..DraftDoc::default() }, json!({})).await;
    let doc = m.drafts().pop().unwrap().1;
    let got = m.ask(delete(&draft)).await.unwrap();
    // What you'd typed is saved a moment later, as another draft. Then the first comes back.
    let yours = ops::compose::save_draft(&m.core, Some(id), m.a, doc, None).unwrap();
    m.undo(got["step"].as_str().unwrap()).await;
    m.db(|c| Ok(c.execute("DELETE FROM agent_steps", [])?));
    let there = || m.db(|c| draft_files::data(c, file.id)).is_some();
    assert_ne!(yours, id);
    ops::compose::delete_draft(&m.core, id, false, None).unwrap();
    assert!(there());
    ops::compose::delete_draft(&m.core, yours, false, None).unwrap();
    assert!(!there());
}

#[tokio::test]
async fn a_plain_text_draft_changed_since_is_left_alone() {
    let m = Mail::new();
    let (id, draft) = on_the_server(&m, m.a, DraftDoc { body: "One".into(), ..DraftDoc::default() }, json!({})).await;
    let (step, _) = m.wrote(Request::DraftEdit(DraftEdit { subject: Some("Plan".into()), ..edit(&draft) })).await;
    let doc = m.drafts().pop().unwrap().1;
    ops::compose::save_draft(&m.core, Some(id), m.a, DraftDoc { body: "One, and more".into(), ..doc }, None).unwrap();
    assert_eq!((&m.undo(&step).await["undone"], m.drafts()[0].1.body.as_str()), (&json!(0), "One, and more"));
}

// ---------- chats ----------

/// A chat of the second account's Teams, which is ticked for chats only, and its `last`.
async fn with_chat(m: &Mail) -> (String, String) {
    write(m, "1", "2026-12-05T09:00:00Z");
    m.db(|c| Access::tick_chat(c, AccountId::teams(m.b), Some(ACCT)));
    let got = m.ask(Request::Chats(Chats::default())).await.unwrap();
    (got["chats"][0]["chat"].as_str().unwrap().into(), got["chats"][0]["last"].as_str().unwrap().into())
}

/// Sam writes.
fn write(m: &Mail, id: &str, at: &str) {
    let chat: Chat = serde_json::from_value(json!({
        "id": "19:crew", "kind": "group", "title": "The crew", "members": [], "tenantId": null, "preview": "Hi", "previewFrom": "Sam", "previewMine": false, "previewEvent": false,
        "lastAt": at, "unread": true, "done": false, "webUrl": null,
    })).unwrap();
    let message: Message = serde_json::from_value(json!({
        "id": id, "fromId": null, "fromName": "Sam", "mine": false, "createdAt": at, "edited": false, "deleted": false,
        "html": "Hi", "editText": null, "event": null, "quotes": [], "attachments": [], "reactions": [],
    })).unwrap();
    let chats = &m.core.state().chats;
    chats.save_list(ACCT, std::slice::from_ref(&chat), &[], 0).unwrap();
    chats.save_changes(ACCT, "19:crew", &[message], None).unwrap();
}

#[tokio::test]
async fn a_chat_is_put_away_and_comes_back() {
    let m = Mail::new();
    let (chat, last) = with_chat(&m).await;
    let id = || chat.parse().unwrap();
    let away = || m.core.state().chats.away(ACCT, "19:crew").unwrap().unwrap();
    let before = away();
    m.core.told();
    for r in [Request::ChatDone(ChatDone { chat: id(), last: last.clone() }), Request::ChatSnooze(ChatSnooze { chat: id(), last: last.clone(), until: "2099-01-01T09:00".into() })] {
        let step = m.step(r.clone()).await;
        assert_ne!(away(), before, "{r:?}");
        let told = m.core.told();
        assert!(told.iter().any(|t| t.0 == "chat-live" && t.1["chats"][0]["done"] == true), "{told:?}");
        assert_eq!((m.undo(&step).await["undone"].as_i64(), away()), (Some(1), before.clone()), "{r:?}");
    }
    assert!(m.ops().is_empty(), "no service is told");
    // Back in the inbox, and that undone: in Done again.
    m.step(Request::ChatDone(ChatDone { chat: id(), last: last.clone() })).await;
    let done = away();
    let step = m.step(Request::ChatInbox(ChatInbox { chat: id() })).await;
    assert_eq!((away(), m.undo(&step).await["undone"].as_i64(), away()), (before, Some(1), done.clone()));
    // The same again is nothing.
    let again = m.ask(Request::ChatDone(ChatDone { chat: id(), last })).await.unwrap();
    assert_eq!((&again["changed"], &again["step"]), (&json!(0), &Value::Null));
}

#[tokio::test]
async fn a_chat_somebody_wrote_in_since_isnt_put_away() {
    let m = Mail::new();
    let (chat, last) = with_chat(&m).await;
    let id = || chat.parse().unwrap();
    write(&m, "2", "2026-12-05T10:00:00Z");
    assert_eq!(m.ask(Request::ChatDone(ChatDone { chat: id(), last: last.clone() })).await.unwrap_err().code, Code::Changed);
    let read = m.ask(Request::Chat(ChatRead { chat: id(), before: None, around: None, after: None, only: None, offset: 0 })).await.unwrap();
    let step = m.step(Request::ChatDone(ChatDone { chat: id(), last: read["last"].as_str().unwrap().into() })).await;
    // You snooze it, and that stays.
    m.core.state().chats.snooze(ACCT, "19:crew", 4_000_000_000_000).unwrap();
    let undone = m.undo(&step).await;
    assert_eq!((&undone["undone"], &undone["leftAlone"]), (&json!(0), &json!([chat])));
    assert_eq!(m.ask(Request::ChatDone(ChatDone { chat: id(), last: "yesterday".into() })).await.unwrap_err().code, Code::Usage);
}

#[tokio::test]
async fn a_step_in_a_chat_is_only_for_who_may_use_that_chat() {
    let m = Mail::new();
    let (chat, last) = with_chat(&m).await;
    let step = m.step(Request::ChatDone(ChatDone { chat: chat.parse().unwrap(), last })).await;
    let undo = || m.ask(Request::Undo(peetmail_cli::Undo { step: step.parse().unwrap() }));
    m.db(|c| {
        Access::tick_chat(c, AccountId::teams(m.b), None)?;
        // Its mail is another matter.
        Access::tick_mail(c, m.b, true)
    });
    assert_eq!(undo().await.unwrap_err().code, Code::NotFound);
    let shown = serde_json::to_value(steps::list(m.core.state(), 50).unwrap()).unwrap()["steps"].clone();
    assert_eq!((&shown[0]["label"], &shown[0]["subjects"]), (&json!("Put a chat in Done"), &json!(["The crew"])), "you see it all the same");
    m.db(|c| Access::tick_chat(c, AccountId::teams(m.b), Some(ACCT)));
    assert_eq!(undo().await.unwrap()["undone"], 1);
}

#[tokio::test]
async fn nothing_passes_unseen_in_a_chat() {
    let m = Mail::new();
    let (chat, last) = with_chat(&m).await;
    let done = |last: &str| Request::ChatDone(ChatDone { chat: chat.parse().unwrap(), last: last.into() });
    for made_up in ["2099-01-01T00:00:00.000Z/1", "2099-01-01T00:00:00Z"] {
        assert_eq!(m.ask(done(made_up)).await.unwrap_err().code, Code::Changed);
    }
    // In the same second, which is as far as WhatsApp tells them apart.
    write(&m, "2", "2026-12-05T09:00:00Z");
    assert_eq!(m.ask(done(&last)).await.unwrap_err().code, Code::Changed);
    let last = || async { m.ask(Request::Chats(Chats::default())).await.unwrap()["chats"][0]["last"].as_str().unwrap().to_string() };
    // The list can have a message before the chat does.
    let seen = last().await;
    let mut chat = m.core.state().chats.chat(ACCT, "19:crew").unwrap().unwrap();
    chat.preview = "And bring the contract".into();
    m.core.state().chats.save_list(ACCT, &[chat], &[], 0).unwrap();
    assert_eq!(m.ask(done(&seen)).await.unwrap_err().code, Code::Changed);
    m.step(done(&last().await)).await;
}

#[tokio::test]
async fn a_chat_stays_as_it_was_if_the_step_cant_be_kept() {
    let m = Mail::new();
    let (chat, last) = with_chat(&m).await;
    let away = || m.core.state().chats.away(ACCT, "19:crew").unwrap().unwrap();
    let fail = |on: &str| m.db(|c| Ok(c.execute_batch(&format!("CREATE TRIGGER full BEFORE {on} ON agent_steps BEGIN SELECT RAISE(ABORT, 'disk full'); END"))?));
    let before = away();
    fail("INSERT");
    let done = || Request::ChatDone(ChatDone { chat: chat.parse().unwrap(), last: last.clone() });
    assert_eq!((m.ask(done()).await.unwrap_err().code, away()), (Code::Failed, before));
    m.db(|c| Ok(c.execute_batch("DROP TRIGGER full")?));
    let step = m.step(done()).await;
    let before = away();
    fail("UPDATE");
    assert_eq!(m.ask(Request::Undo(peetmail_cli::Undo { step: step.parse().unwrap() })).await.unwrap_err().code, Code::Failed);
    assert_eq!(away(), before);
}

#[tokio::test]
async fn a_step_in_a_chat_isnt_for_the_account_that_has_its_number_now() {
    let m = Mail::new();
    let (chat, last) = with_chat(&m).await;
    let step = m.step(Request::ChatDone(ChatDone { chat: chat.parse().unwrap(), last })).await;
    m.db(|c| {
        c.execute("UPDATE accounts SET email = 'someone@z.com' WHERE id = ?1", [m.b])?;
        Access::tick_chat(c, AccountId::teams(m.b), Some("someone@z.com"))
    });
    assert_eq!(m.ask(Request::Undo(peetmail_cli::Undo { step: step.parse().unwrap() })).await.unwrap_err().code, Code::NotFound);
}

#[test]
fn of_a_phones_chats_the_window_is_told_all() {
    use super::access::ChatAccount;
    let m = Mail::new();
    write(&m, "1", "2026-12-05T09:00:00Z");
    let other: Chat = serde_json::from_value(json!({ "id": "other", "kind": "oneOnOne", "title": "Lee", "members": [], "tenantId": null, "preview": "", "previewFrom": null, "previewMine": false, "previewEvent": false, "lastAt": "2026-12-04T09:00:00Z", "unread": false, "done": false, "webUrl": null })).unwrap();
    m.core.state().chats.add_chat(ACCT, &other).unwrap();
    // In WhatsApp and Signal a chat that isn't told of has gone, with what you were writing in it.
    for (id, n) in [("whatsapp:1", 2), ("signal:1", 2), ("teams:1", 1)] {
        m.core.told();
        super::chats::tell(&m.core, &ChatAccount { id: id.parse().unwrap(), acct: ACCT.into() }, "19:crew", false);
        assert_eq!(m.core.told()[0].1["chats"].as_array().unwrap().len(), n, "{id}");
    }
}
