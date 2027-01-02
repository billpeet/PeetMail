//! What an agent asks for in a chat is done only once the user approves it, and as the card showed it.

use std::time::Duration;

use peetmail_cli::{ChatMarkRead, ChatReact, ChatSend, Code, Request, Requested};
use serde_json::{json, Value};

use super::access::Access;
use super::requests;
use super::triage_tests::Mail;
use crate::chat::live::chat_handed;
use crate::chat::{self, AccountId, Chat, Message};

const ACCT: &str = "ana@y.com";

fn message(id: &str, mine: bool, at: &str, html: &str) -> Message {
    serde_json::from_value(json!({
        "id": id, "fromId": null, "fromName": if mine { "Ana" } else { "Sam" }, "mine": mine, "createdAt": at, "edited": false, "deleted": false,
        "html": html, "editText": null, "event": null, "quotes": [], "attachments": [], "reactions": [],
    }))
    .unwrap()
}

/// The chat as it is when `html` has been written in it last.
fn write(m: &Mail, people: &[&str], id: &str, mine: bool, at: &str, html: &str) {
    let chat: Chat = serde_json::from_value(json!({
        "id": "19:crew", "kind": "group", "title": "The crew", "members": people.iter().map(|p| json!({ "id": p, "name": p, "email": format!("{}@y.com", p.to_lowercase()) })).collect::<Vec<_>>(), "tenantId": null,
        "preview": html, "previewFrom": "Sam", "previewMine": mine, "previewEvent": false, "lastAt": at, "unread": !mine, "done": false, "webUrl": null,
    }))
    .unwrap();
    let chats = &m.core.state().chats;
    chats.save_list(ACCT, std::slice::from_ref(&chat), &[], 0).unwrap();
    chats.save_changes(ACCT, "19:crew", &[message(id, mine, at, html)], None).unwrap();
}

/// Sam asks something, in a ticked account.
fn with_chat() -> Mail {
    let m = Mail::new();
    m.db(|c| Access::tick_chat(c, AccountId::teams(m.b), Some(ACCT)));
    write(&m, &["Sam", "Lee"], "1", false, "2026-12-05T09:00:00Z", "Tuesday <strong>or</strong> Friday?");
    m.core.told();
    m
}

impl Mail {
    fn chat(&self) -> String {
        format!("teams:{}/19:crew", self.b)
    }

    fn last(&self) -> String {
        self.core.state().chats.last(ACCT, "19:crew").unwrap().unwrap()
    }

    fn say(&self, text: &str, answer: Option<&str>) -> Request {
        Request::ChatSend(ChatSend { chat: self.chat().parse().unwrap(), last: self.last(), text: text.into(), answer: answer.map(|a| a.parse().unwrap()) })
    }

    fn react(&self, emoji: &str, off: bool) -> Request {
        Request::ChatReact(ChatReact { chat: self.chat().parse().unwrap(), message: "1".parse().unwrap(), emoji: emoji.into(), off })
    }

    fn mark_read(&self) -> Request {
        Request::ChatMarkRead(ChatMarkRead { chat: self.chat().parse().unwrap(), last: self.last() })
    }

    async fn asks(&self, r: Request) -> String {
        let got = self.ask(r).await.unwrap();
        assert_eq!((&got["state"], got["chat"].as_str(), got.get("draft")), (&json!("waiting"), Some(self.chat().as_str()), None), "{got}");
        got["request"].as_str().unwrap().into()
    }

    async fn is(&self, id: &str) -> Value {
        self.ask(Request::Request(Requested { request: id.parse().unwrap() })).await.unwrap()
    }

    async fn shown(&self, id: &str) -> Value {
        serde_json::to_value(requests::card(&self.core, id).await.unwrap()).unwrap()
    }

    async fn stands_for(&self, id: &str) -> String {
        self.shown(id).await["token"].as_str().unwrap().into()
    }

    /// What's in the chats' outbox, and what's typed in their text boxes.
    fn outbox(&self) -> (Vec<Value>, Value) {
        let start = serde_json::to_value(self.core.state().chats.start(ACCT).unwrap()).unwrap();
        (start["outbox"].as_array().unwrap().clone(), start["drafts"].clone())
    }
}

#[tokio::test]
async fn a_message_goes_as_the_card_showed_it_and_what_youre_typing_stays() {
    let m = with_chat();
    m.core.state().chats.set_draft(ACCT, "19:crew", Some(&json!({ "text": "Half a" }))).unwrap();
    let id = m.asks(m.say(" Friday\r\n<b>works</b> ", Some("1"))).await;
    let toast = m.core.take_toasts();
    assert_eq!((toast.len(), toast[0].title.as_str(), toast[0].body.as_str()), (1, "An agent asks you to send a message", "To The crew on Teams\nFriday\n<b>works</b>"));
    assert!(m.outbox().0.is_empty());

    let card = m.shown(&id).await;
    assert_eq!((&card["what"], &card["act"], &card["chat"], &card["account"], &card["text"]), (&json!("chat"), &json!("send"), &json!("The crew"), &json!(ACCT), &json!("Friday\n<b>works</b>")));
    assert_eq!((&card["people"], &card["peopleCount"], &card["neverWritten"]), (&json!([{ "name": "Sam", "address": "sam@y.com" }, { "name": "Lee", "address": "lee@y.com" }]), &json!(2), &json!(true)));
    assert_eq!((&card["about"]["text"], &card["recent"][0]["from"], &card["writtenSince"]), (&json!("Tuesday or Friday?"), &json!("Sam"), &json!(false)));
    assert!(requests::approve_chat(&m.core, &id, "").await.is_err());
    assert!(m.outbox().0.is_empty());

    m.core.told();
    assert_eq!(requests::approve_chat(&m.core, &id, card["token"].as_str().unwrap()).await.unwrap(), None);
    let (out, typed) = m.outbox();
    assert_eq!((out.len(), &out[0]["out"]["text"], &out[0]["out"]["quote"]), (1, &json!("Friday\n<b>works</b>"), &json!({ "messageId": "1", "from": "Sam", "preview": "Tuesday or Friday?" })));
    assert_eq!(typed["19:crew"]["text"], "Half a");
    let told = m.core.told();
    let queued = told.iter().find(|t| t.0 == "chat-queued").unwrap();
    assert_eq!((&queued.1["pending"]["id"], &queued.1["pending"]["state"]), (&out[0]["id"], &json!("queued")));
    assert!(told.iter().any(|t| t.0 == "chat-kick"));
    assert_eq!((&m.is(&id).await["state"], &m.is(&id).await["delivery"]), (&json!("approved"), &json!("waiting")));
    // Once.
    assert!(requests::approve_chat(&m.core, &id, card["token"].as_str().unwrap()).await.is_err());
    assert_eq!(m.outbox().0.len(), 1);

    // Teams can't be reached from here. The agent hears it, and you do with the window closed.
    m.core.take_toasts();
    chat::drain(&m.core, AccountId::teams(m.b)).await;
    let now = m.is(&id).await;
    assert_eq!(now["delivery"], "failed");
    assert!(!now["problem"].as_str().unwrap().is_empty());
    let toast = m.core.take_toasts();
    assert_eq!((toast.len(), toast[0].title.as_str(), toast[0].always), (1, "Your message to The crew wasn't sent", true));
}

#[tokio::test]
async fn nothing_is_done_in_a_chat_unless_its_approved() {
    for (how, state) in [("decline", "declined"), ("withdraw", "withdrawn"), ("untick", "withdrawn"), ("read only", "withdrawn"), ("gone", "withdrawn")] {
        let m = with_chat();
        let id = m.asks(m.say("Friday", None)).await;
        let token = m.stands_for(&id).await;
        match how {
            "decline" => requests::decline(&m.core, &id).unwrap(),
            "withdraw" => assert_eq!(m.ask(Request::Withdraw(Requested { request: id.parse().unwrap() })).await.unwrap()["state"], "withdrawn"),
            "untick" => m.db(|c| Access::tick_chat(c, AccountId::teams(m.b), None)),
            "read only" => m.db(|c| Access::let_change(c, false)),
            _ => m.core.state().chats.save_list(ACCT, &[], &["19:crew".into()], 0).unwrap(),
        }
        assert!(requests::approve_chat(&m.core, &id, &token).await.is_err(), "{how}");
        assert!(m.outbox().0.is_empty(), "{how}");
        if how == "untick" {
            m.db(|c| Access::tick_chat(c, AccountId::teams(m.b), Some(ACCT)));
        }
        assert_eq!((m.is(&id).await["state"].as_str().unwrap(), requests::list(&m.core).unwrap().len()), (state, 0), "{how}");
    }
    // The number is somebody else's account by now.
    let m = with_chat();
    let id = m.asks(m.say("Friday", None)).await;
    let token = m.stands_for(&id).await;
    m.db(|c| {
        c.execute("UPDATE accounts SET email = 'someone@z.com' WHERE id = ?1", [m.b])?;
        Access::tick_chat(c, AccountId::teams(m.b), Some("someone@z.com"))
    });
    assert!(requests::approve_chat(&m.core, &id, &token).await.is_err() && m.outbox().0.is_empty());
}

#[tokio::test]
async fn editing_it_puts_it_in_the_chats_text_box() {
    let m = with_chat();
    let id = m.asks(m.say("Friday, I think", Some("1"))).await;
    assert_eq!(requests::take_over(&m.core, &id).unwrap(), None);
    assert!(m.core.told().iter().any(|t| t.0 == "chat-handed"));
    let handed = chat_handed().await.unwrap();
    assert_eq!((handed.len(), handed[0].account_id, handed[0].chat_id.as_str(), handed[0].text.as_str(), handed[0].quote.as_ref().unwrap().message_id.as_str()), (1, AccountId::teams(m.b), "19:crew", "Friday, I think", "1"));
    assert!(chat_handed().await.unwrap().is_empty() && m.outbox().0.is_empty());
    assert_eq!(m.is(&id).await["state"], "taken_over");
    // There's nothing to write in the others.
    let id = m.asks(m.mark_read()).await;
    assert!(requests::take_over(&m.core, &id).is_err());
    assert_eq!(m.is(&id).await["state"], "waiting");
}

#[tokio::test]
async fn whoever_joins_has_to_be_seen_first_and_a_new_message_only_to_mark_it_read() {
    let m = with_chat();
    let (say, read) = (m.asks(m.say("Friday", None)).await, m.asks(m.mark_read()).await);
    let (first, seen) = (m.stands_for(&say).await, m.stands_for(&read).await);
    write(&m, &["Sam", "Lee"], "2", false, "2026-12-05T10:00:00Z", "Hello?");
    let card = m.shown(&say).await;
    assert_eq!((&card["token"], &card["writtenSince"], &card["recent"][1]["text"]), (&json!(first), &json!(true), &json!("Hello?")));
    assert!(requests::approve_chat(&m.core, &read, &seen).await.unwrap_err().to_string().contains("changed"));
    assert_ne!(m.stands_for(&read).await, seen);
    write(&m, &["Sam", "Lee", "Eve"], "2", false, "2026-12-05T10:00:00Z", "Hello?");
    assert!(requests::approve_chat(&m.core, &say, &first).await.is_err() && m.outbox().0.is_empty());
    requests::approve_chat(&m.core, &say, &m.stands_for(&say).await).await.unwrap();
    assert_eq!(m.outbox().0.len(), 1);
}

#[tokio::test]
async fn what_makes_no_sense_isnt_asked() {
    let m = with_chat();
    let refused = async |r: Request| {
        let e = m.ask(r).await.unwrap_err();
        assert_eq!(requests::list(&m.core).unwrap().len(), 0);
        e.code
    };
    let old = ChatSend { chat: m.chat().parse().unwrap(), last: m.last(), text: "Friday".into(), answer: None };
    let old_read = ChatMarkRead { chat: m.chat().parse().unwrap(), last: m.last() };
    write(&m, &["Sam", "Lee"], "2", false, "2026-12-05T10:00:00Z", "Never mind");
    assert_eq!(refused(Request::ChatSend(old)).await, Code::Changed);
    assert_eq!(refused(Request::ChatMarkRead(old_read)).await, Code::Changed);
    assert_eq!(refused(m.say(" \n", None)).await, Code::Usage);
    assert_eq!(refused(m.say("Hi", Some("77"))).await, Code::NotFound);
    for bad in ["", ":)", "ok", "да", "👍 yes", "👍\u{7}", &"👍".repeat(13)] {
        assert_eq!(refused(m.react(bad, false)).await, Code::Usage, "{bad}");
    }
    assert_eq!(refused(m.react("👍", true)).await, Code::Usage, "it isn't on there");
    write(&m, &["Sam", "Lee"], "3", true, "2026-12-05T11:00:00Z", "Ok");
    assert_eq!(refused(m.mark_read()).await, Code::Usage, "it's read already");
    for fine in ["👍", "❤️", "1️⃣", "👨‍👩‍👧‍👦", "🏳️‍🌈"] {
        m.asks(m.react(fine, false)).await;
    }
}

#[tokio::test]
async fn the_same_is_asked_once_and_not_when_its_been_done() {
    let m = with_chat();
    let id = m.asks(m.say("Friday", None)).await;
    m.core.take_toasts();
    write(&m, &["Sam", "Lee"], "2", false, "2026-12-05T10:00:00Z", "Hello?");
    assert_eq!(m.asks(m.say("Friday", None)).await, id);
    assert!(m.core.take_toasts().is_empty());
    assert_ne!(m.asks(m.say("Friday!", None)).await, id);
    assert_ne!(m.asks(m.say("Friday", Some("1"))).await, id);
    // You read it, and react, yourself.
    let (read, react) = (m.asks(m.mark_read()).await, m.asks(m.react("👍", false)).await);
    let chats = &m.core.state().chats;
    chats.set_unread(ACCT, "19:crew", false).unwrap();
    chats.edit_message(ACCT, "19:crew", "1", |m| m.reactions = serde_json::from_value(json!([{ "emoji": "👍", "names": ["You"], "count": 1, "mine": true }])).unwrap()).unwrap();
    for id in [read, react] {
        let now = m.is(&id).await;
        assert_eq!(now["state"], "withdrawn");
        assert!(now["why"].as_str().unwrap().contains("already"));
    }
}

#[tokio::test]
async fn an_agent_hears_how_a_reaction_went_and_so_do_you() {
    let m = with_chat();
    let id = m.asks(m.react("👍", false)).await;
    let card = m.shown(&id).await;
    assert_eq!((&card["act"], &card["emoji"], &card["on"], &card["about"]["text"]), (&json!("react"), &json!("👍"), &json!(true), &json!("Tuesday or Friday?")));
    let approve = async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        requests::approve_chat(&m.core, &id, card["token"].as_str().unwrap()).await.unwrap()
    };
    // Teams can't be reached from here.
    let (got, failed) = tokio::join!(m.ask(Request::Wait(Requested { request: id.parse().unwrap() })), approve);
    let got = got.unwrap();
    assert_eq!((&got["state"], &got["delivery"], got["problem"].as_str()), (&json!("approved"), &json!("failed"), failed.as_deref()));
    assert!(failed.is_some() && requests::list(&m.core).unwrap().is_empty());
}
