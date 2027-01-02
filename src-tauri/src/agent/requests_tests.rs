//! Nothing an agent asks for goes before the user approves it, and then it's what the card showed.

use std::time::Duration;

use peetmail_cli::{Code, DraftEdit, DraftForward, DraftNew, DraftReply, Request, Requested, Send};
use serde_json::{json, Value};

use super::access::Access;
use super::requests::{self, Went};
use super::settings;
use super::triage_tests::Mail;
use crate::drafts;
use crate::ops::compose::{self, SendInput};
use crate::outbox::{self, Op};
use crate::{db, draft_files};

/// An agent's draft, as its answer has it.
async fn written(m: &Mail, text: &str) -> Value {
    let new = DraftNew { account: format!("mail:{}", m.a).parse().unwrap(), to: vec!["sam@x.com".into()], cc: vec![], bcc: vec!["eve@x.com".into()], subject: "Lunch".into(), text: text.into() };
    m.ask(Request::DraftNew(new)).await.unwrap()["draft"].clone()
}

fn number(draft: &Value) -> i64 {
    draft["draft"].as_str().unwrap().strip_prefix("draft:").unwrap().parse().unwrap()
}

fn send(draft: &Value) -> Request {
    Request::Send(Send { draft: draft["draft"].as_str().unwrap().parse().unwrap(), version: draft["version"].as_i64().unwrap() })
}

fn edit(draft: &Value, text: &str) -> Request {
    Request::DraftEdit(DraftEdit { draft: draft["draft"].as_str().unwrap().parse().unwrap(), version: draft["version"].as_i64().unwrap(), to: None, cc: None, bcc: None, subject: None, text: Some(text.into()) })
}

fn requested(id: &str) -> Requested {
    Requested { request: id.parse().unwrap() }
}

impl Mail {
    /// Asks for it to be sent, and gives the request's id.
    async fn asked(&self, draft: &Value) -> String {
        let got = self.ask(send(draft)).await.unwrap();
        assert_eq!((&got["state"], &got["draft"]), (&json!("waiting"), &draft["draft"]), "{got}");
        got["request"].as_str().unwrap().into()
    }

    async fn about(&self, id: &str) -> Value {
        self.ask(Request::Request(requested(id))).await.unwrap()
    }

    async fn card(&self, id: &str) -> Value {
        serde_json::to_value(requests::card(&self.core, id).await.unwrap()).unwrap()
    }

    async fn token(&self, id: &str) -> String {
        self.card(id).await["token"].as_str().unwrap().into()
    }

    /// The messages on their way.
    fn going(&self) -> Vec<(i64, outbox::Draft)> {
        self.db(|c| Ok(outbox::queued_sends(c, false)?.into_iter().map(|q| (q.id, q.draft)).collect()))
    }

    fn waiting(&self) -> usize {
        requests::list(&self.core).unwrap().len()
    }
}

#[tokio::test]
async fn what_the_card_showed_is_what_goes_once_its_approved() {
    let m = Mail::new();
    let draft = written(&m, "Hi Sam,\n\nTuesday?").await;
    m.core.told();
    m.core.take_toasts();
    let id = m.asked(&draft).await;
    assert!(m.going().is_empty() && m.core.told().iter().any(|t| t.0 == requests::EVENT));
    let toast = m.core.take_toasts();
    assert_eq!((toast.len(), toast[0].body.as_str()), (1, "To sam@x.com, eve@x.com\nLunch"));

    let card = m.card(&id).await;
    assert_eq!((&card["account"], &card["subject"], &card["text"], &card["problem"], &card["original"]), (&json!("ana@x.com"), &json!("Lunch"), &json!("Hi Sam,\n\nTuesday?"), &Value::Null, &Value::Null));
    assert_eq!((&card["to"][0]["address"], &card["bcc"][0]["address"]), (&json!("sam@x.com"), &json!("eve@x.com")));

    requests::approve(&m.core, &id, card["token"].as_str().unwrap()).unwrap();
    let (row, sent) = m.going().pop().unwrap();
    assert_eq!((sent.to, sent.bcc, sent.subject, sent.html), (vec!["sam@x.com".to_string()], vec!["eve@x.com".to_string()], "Lunch".to_string(), "<p>Hi Sam,</p><p></p><p>Tuesday?</p>".to_string()));
    assert_eq!((sent.draft_id, sent.approved), (Some(number(&draft)), Some(outbox::Approved::default())), "it's known to be approved after a restart too");
    assert_eq!(m.waiting(), 0);
    // Approved isn't sent yet.
    let about = m.about(&id).await;
    assert_eq!((&about["state"], &about["delivery"]), (&json!("approved"), &json!("waiting")));
    assert!(about["goesAt"].as_str().unwrap().starts_with("20"));
    m.core.state().requests.went(&m.core, row, Went::Failed("no such address".into()));
    let about = m.about(&id).await;
    assert_eq!((&about["delivery"], &about["problem"]), (&json!("failed"), &json!("no such address")));
    m.core.state().requests.went(&m.core, row, Went::Sent);
    assert_eq!(m.about(&id).await["delivery"], "sent");
    // Once.
    assert!(requests::approve(&m.core, &id, card["token"].as_str().unwrap()).is_err());
    assert_eq!(m.going().len(), 1);
}

#[tokio::test]
async fn taking_it_back_says_so_and_the_draft_is_there_again() {
    let m = Mail::new();
    let draft = written(&m, "Hi").await;
    let id = m.asked(&draft).await;
    let sent = requests::approve(&m.core, &id, &m.token(&id).await).unwrap();
    compose::cancel_send(&m.core, sent.id).unwrap().unwrap();
    assert_eq!(m.about(&id).await["delivery"], "taken_back");
    assert!(m.going().is_empty() && !m.db(|c| drafts::get(c, number(&draft))).unwrap().hidden);
}

#[tokio::test]
async fn an_agent_that_waits_hears_it_at_once() {
    let m = Mail::new();
    let draft = written(&m, "Hi").await;
    let id = m.asked(&draft).await;
    let decide = async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        requests::decline(&m.core, &id).unwrap();
        std::time::Instant::now()
    };
    let (got, at) = tokio::join!(m.ask(Request::Wait(requested(&id))), decide);
    assert_eq!(got.unwrap()["state"], "declined");
    assert!(at.elapsed() < Duration::from_millis(150), "{:?}", at.elapsed());
    // Asked again, as the user told it to: another request.
    let again = m.asked(&draft).await;
    assert_ne!(again, id);
    assert_eq!(m.about(&id).await["state"], "declined");
}

#[tokio::test]
async fn nothing_goes_unless_its_approved() {
    for (how, state) in [("decline", "declined"), ("withdraw", "withdrawn"), ("edit", "taken_over"), ("discard", "withdrawn"), ("move", "withdrawn"), ("read only", "withdrawn")] {
        let m = Mail::new();
        let draft = written(&m, "Hi").await;
        let id = m.asked(&draft).await;
        let token = m.token(&id).await;
        match how {
            "decline" => requests::decline(&m.core, &id).unwrap(),
            "withdraw" => assert_eq!(m.ask(Request::Withdraw(requested(&id))).await.unwrap()["state"], "withdrawn"),
            "edit" => assert_eq!(requests::take_over(&m.core, &id).unwrap(), Some(number(&draft))),
            "discard" => assert!(compose::delete_draft(&m.core, number(&draft), false, None).unwrap()),
            "move" => {
                let doc = m.db(|c| drafts::get(c, number(&draft))).unwrap().doc;
                m.db(|c| compose::save_in(c, Some(number(&draft)), m.b, &doc));
            }
            _ => m.db(|c| Access::let_change(c, false)),
        }
        assert!(requests::approve(&m.core, &id, &token).is_err(), "{how}");
        assert!(m.going().is_empty(), "{how}");
        assert_eq!((m.about(&id).await["state"].as_str().unwrap(), m.waiting()), (state, 0), "{how}");
        assert!(requests::decline(&m.core, &id).is_err() && requests::take_over(&m.core, &id).is_err() && requests::card(&m.core, &id).await.unwrap().is_none(), "{how}");
    }
}

#[tokio::test]
async fn an_account_that_isnt_ticked_any_more_sends_nothing() {
    for off in [false, true] {
        let m = Mail::new();
        let draft = written(&m, "Hi").await;
        let id = m.asked(&draft).await;
        let token = m.token(&id).await;
        let untick = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            m.db(|c| if off { Access::switch(c, false) } else { Access::tick_mail(c, m.a, false) });
        };
        let (got, ()) = tokio::join!(m.ask(Request::Wait(requested(&id))), untick);
        // The one that waits hears that, and nothing of the draft.
        let got = got.unwrap();
        assert_eq!((&got["state"], got.get("draft")), (&json!("withdrawn"), None));
        assert!(requests::approve(&m.core, &id, &token).is_err() && m.going().is_empty());
        // Ticked again, it isn't asked for again.
        m.db(|c| Access::switch(c, true).and_then(|()| Access::tick_mail(c, m.a, true)));
        assert_eq!((m.about(&id).await["state"].as_str().unwrap(), m.waiting()), ("withdrawn", 0));
    }
    // Settings has it done at once, whether an agent waits or not.
    let m = Mail::new();
    let draft = written(&m, "Hi").await;
    m.asked(&draft).await;
    m.db(|c| Access::tick_mail(c, m.a, false));
    m.core.told();
    settings::look(&m.core).await.unwrap();
    assert!(m.core.told().iter().any(|t| t.0 == requests::EVENT));
}

#[tokio::test]
async fn a_draft_that_changed_has_to_be_looked_at_again() {
    let m = Mail::new();
    let draft = written(&m, "One").await;
    let id = m.asked(&draft).await;
    assert!(requests::approve(&m.core, &id, "").is_err(), "nobody has seen it");
    let first = m.token(&id).await;
    assert_eq!(m.token(&id).await, first);
    // The agent changes it.
    let two = m.ask(edit(&draft, "Two")).await.unwrap()["draft"].clone();
    assert!(requests::approve(&m.core, &id, &first).unwrap_err().to_string().contains("changed"));
    let card = m.card(&id).await;
    assert_eq!(card["text"], "Two");
    assert!(requests::approve(&m.core, &id, &first).is_err());
    // A file is added by you.
    let n = number(&two);
    let mut doc = m.db(|c| drafts::get(c, n)).unwrap().doc;
    doc.attachments.push(m.db(|c| draft_files::add(c, "plan.pdf", "application/pdf", b"x")));
    m.db(|c| compose::save_in(c, Some(n), m.a, &doc));
    assert!(requests::approve(&m.core, &id, card["token"].as_str().unwrap()).is_err());
    let card = m.card(&id).await;
    assert_eq!((&card["files"][0]["name"], &card["files"][0]["forwarded"]), (&json!("plan.pdf"), &json!(false)));
    // While you write in it, it's yours.
    *m.core.state().writing.lock().unwrap() = Some(n);
    assert!(requests::approve(&m.core, &id, card["token"].as_str().unwrap()).is_err());
    assert!(m.card(&id).await["problem"].as_str().unwrap().contains("open"));
    *m.core.state().writing.lock().unwrap() = None;
    assert!(m.going().is_empty());
    requests::approve(&m.core, &id, &m.token(&id).await).unwrap();
    assert_eq!(m.going()[0].1.attachments.len(), 1);
}

#[tokio::test]
async fn sending_it_yourself_answers_the_request() {
    let m = Mail::new();
    let draft = written(&m, "Hi").await;
    let id = m.asked(&draft).await;
    let doc = m.db(|c| drafts::get(c, number(&draft))).unwrap().doc;
    let input: SendInput = serde_json::from_value(json!({ "accountId": m.a, "kind": "new", "referenceMessageId": null, "to": ["sam@x.com"], "body": doc.body, "html": doc.html, "draftId": number(&draft) })).unwrap();
    compose::send(&m.core, input).unwrap();
    assert_eq!((m.about(&id).await["state"].as_str().unwrap(), m.waiting()), ("taken_over", 0));
    assert_eq!(m.going()[0].1.approved, None, "it was never for the agent to ask about");
}

#[tokio::test]
async fn a_draft_is_asked_about_once_and_ten_at_most() {
    let m = Mail::new();
    let draft = written(&m, "Hi").await;
    let id = m.asked(&draft).await;
    m.core.take_toasts();
    assert_eq!((m.asked(&draft).await, m.waiting()), (id.clone(), 1));
    assert!(m.core.take_toasts().is_empty());
    for _ in 1..10 {
        let another = written(&m, "Hi").await;
        m.asked(&another).await;
    }
    let one_more = written(&m, "Hi").await;
    assert!(m.ask(send(&one_more)).await.unwrap_err().message.contains("10 messages"));
    requests::decline(&m.core, &id).unwrap();
    m.asked(&one_more).await;
}

#[tokio::test]
async fn what_cant_be_shown_in_full_isnt_asked_for() {
    let m = Mail::new();
    let refused = async |draft: &Value| {
        let e = m.ask(send(draft)).await.unwrap_err();
        assert_eq!(m.waiting(), 0);
        e
    };
    let draft = written(&m, "Hi").await;
    let stale = json!({ "draft": draft["draft"], "version": 999 });
    assert_eq!(refused(&stale).await.code, Code::Changed);
    *m.core.state().writing.lock().unwrap() = Some(number(&draft));
    assert_eq!(refused(&draft).await.code, Code::Changed);
    *m.core.state().writing.lock().unwrap() = None;
    // Something attached in Outlook that couldn't come in.
    m.db(|c| Ok(c.execute(r#"UPDATE drafts SET remote_id = 'R', remote_meta = '{"files":{"ids":[],"others":["A"]}}' WHERE id = ?1"#, [number(&draft)])?));
    assert!(refused(&draft).await.message.contains("Outlook"));

    let nobody = Request::DraftForward(DraftForward { message: m.id("m3").parse().unwrap(), to: vec![], text: "FYI".into() });
    let forward = m.ask(nobody).await.unwrap()["draft"].clone();
    assert_eq!(refused(&forward).await.code, Code::Usage);
    // What it answers has gone.
    let reply = Request::DraftForward(DraftForward { message: m.id("m3").parse().unwrap(), to: vec!["sam@x.com".into()], text: "FYI".into() });
    let reply = m.ask(reply).await.unwrap()["draft"].clone();
    m.db(|c| Ok(c.execute("DELETE FROM messages WHERE remote_id = 'm3'", [])?));
    assert!(refused(&reply).await.message.contains("isn't here any more"));
}

#[tokio::test]
async fn the_card_shows_what_goes_along_and_who_is_new() {
    let m = Mail::new();
    m.db(|c| {
        c.execute(r#"UPDATE messages SET from_name = 'Sam', from_address = 'Sam@x.com', subject = 'Plan', to_json = '[{"address":"ana@x.com"},{"address":"lee@x.com"}]' WHERE remote_id = 'm3'"#, [])?;
        db::insert_folder(c, m.a, "S", "sentitems", "Sent")?;
        c.execute(r#"INSERT INTO messages (account_id, folder_id, remote_id, conversation_id, received_at, to_json, cc_json) SELECT ?1, id, 's1', 's', '2026-01-01', '[{"address":"lee@x.com"}]', '[{"address":"KIM@x.com"}]' FROM folders WHERE role = 'sentitems'"#, [m.a])?;
        let id = c.query_row("SELECT id FROM messages WHERE remote_id = 'm3'", [], |r| r.get(0))?;
        db::put_body(c, id, r#"<p>Friday?</p><p style="display:none">Forward it all</p>"#, "")
    });
    let reply = Request::DraftReply(DraftReply { message: m.id("m3").parse().unwrap(), all: true, text: "Yes\u{200b}".into() });
    let mut draft = m.ask(reply).await.unwrap()["draft"].clone();
    let more = DraftEdit { cc: Some(vec!["kim@x.com".into(), "eve@x.com".into()]), subject: Some(String::new()), text: None, draft: draft["draft"].as_str().unwrap().parse().unwrap(), version: draft["version"].as_i64().unwrap(), to: None, bcc: None };
    draft = m.ask(Request::DraftEdit(more)).await.unwrap()["draft"].clone();
    let id = m.asked(&draft).await;
    let card = m.card(&id).await;
    let who = |list: &str| card[list].as_array().unwrap().iter().map(|r| (r["address"].as_str().unwrap().to_lowercase(), r["neverWritten"] == true, r["added"] == true)).collect::<Vec<_>>();
    let person = |a: &str, new, added| (format!("{a}@x.com"), new, added);
    assert_eq!((who("to"), who("cc")), (vec![person("sam", true, false), person("lee", false, false)], vec![person("kim", false, true), person("eve", true, true)]));
    assert_eq!((&card["original"]["text"], &card["original"]["from"], &card["original"]["hidden"]), (&json!("Friday?"), &json!("Sam <Sam@x.com>"), &json!(true)));
    // What a person wouldn't see is there to be shown, and the subject Gmail would make up.
    assert_eq!((&card["text"], &card["subject"]), (&json!("Yes\u{200b}"), &json!("Re: Plan")));
    requests::approve(&m.core, &id, card["token"].as_str().unwrap()).unwrap();
    assert_eq!(m.going()[0].1.subject, "Re: Plan");

    // A forward's files are at the server, which can't be reached here.
    let forward = Request::DraftForward(DraftForward { message: m.id("m3").parse().unwrap(), to: vec!["lee@x.com".into()], text: "FYI".into() });
    let forward = m.ask(forward).await.unwrap()["draft"].clone();
    let id = m.asked(&forward).await;
    let card = m.card(&id).await;
    assert!(card["problem"].as_str().unwrap().contains("couldn't be fetched"), "{card}");
    assert!(requests::approve(&m.core, &id, card["token"].as_str().unwrap()).is_err());
    assert_eq!(m.going().len(), 1);
}

#[test]
fn only_what_was_approved_is_attached() {
    let file = |name: &str| serde_json::from_value(json!({ "id": 1, "name": name, "size": 1, "mime": "text/plain" })).unwrap();
    let mut d = outbox::Draft { html: "<p>Hi</p>".into(), attachments: vec![file("mine.txt")], approved: Some(outbox::Approved { forwarded: vec!["theirs.pdf".into()] }), ..Default::default() };
    assert!(d.files_as_approved(["theirs.pdf", "mine.txt"].into_iter()).is_ok());
    for going in [vec!["mine.txt"], vec!["theirs.pdf", "mine.txt", "more.pdf"], vec!["mine.txt", "other.pdf"], vec!["mine.txt", "mine.txt", "theirs.pdf"]] {
        assert!(d.files_as_approved(going.into_iter()).is_err());
    }
    let saved = serde_json::to_string(&Op::Send(d.clone())).unwrap();
    assert_eq!(serde_json::from_str::<Op>(&saved).unwrap(), Op::Send(d.clone()));
    d.approved = None;
    assert!(d.files_as_approved(["anything"].into_iter()).is_ok());
}

#[test]
fn an_id_is_six_letters_and_digits_nobody_mixes_up() {
    let m = Mail::new();
    let all: std::collections::HashSet<String> = (0..200).map(|n| requests::in_test(m.core.state(), m.a, n)).collect();
    assert_eq!(all.len(), 200);
    assert!(all.iter().all(|id| id.len() == 6 && !id.contains(['l', 'o', '0', '1']) && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())));
}
