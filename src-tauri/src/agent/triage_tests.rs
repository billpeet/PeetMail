//! What agents change, and that it can be taken back: by them, by you, and with each other's
//! changes left alone.

use peetmail_cli::{Code, Label, Messages, Move, Request, Snooze, Undo};
use rusqlite::Connection;
use serde_json::{json, Value};

use super::access::Access;
use super::{answer, steps, Answered};
use crate::actions::Action;
use crate::context::Core;
use crate::db::{self, Db, MessageUpsert};
use crate::ops::triage;
use crate::state::AppState;

/// Three conversations in the inbox of a ticked account (c1 with two messages), one each in Done,
/// Trash, Junk and a folder, and a second account.
pub struct Mail {
    pub core: Core,
    pub a: i64,
    pub b: i64,
}

fn put(c: &Connection, account: i64, folder: i64, id: &str, conversation: &str, at: &str, read: bool) {
    let m = MessageUpsert { remote_id: id.into(), conversation_id: Some(conversation.into()), subject: Some(format!("About {conversation}")), received_at: Some(at.into()), is_read: Some(read), ..MessageUpsert::default() };
    db::upsert_message(c, account, folder, &m).unwrap();
}

impl Mail {
    pub fn new() -> Self {
        Self::with(Db::open_in_memory().unwrap())
    }

    fn with(db: Db) -> Self {
        let (a, b) = db
            .with(|c| {
                let a = db::upsert_account(c, "google", "ana@x.com", None, b"t")?.id;
                let b = db::upsert_account(c, "microsoft", "ana@y.com", None, b"t")?.id;
                for (account, role) in [(a, "inbox"), (a, "archive"), (a, "deleteditems"), (a, db::JUNK_ROLE), (b, "inbox")] {
                    db::insert_folder(c, account, &format!("{role}-{account}"), role, role)?;
                }
                for account in [a, b] {
                    c.execute("INSERT INTO folders (account_id, remote_id, name) VALUES (?1, ?2, 'Travel')", rusqlite::params![account, format!("T{account}")])?;
                    c.execute("INSERT INTO labels (account_id, remote_id, name) VALUES (?1, 'L', 'Clients')", [account])?;
                }
                let at = |role: &str| db::folder_by_role(c, a, role).unwrap().unwrap().id;
                put(c, a, at("inbox"), "m1", "c1", "2026-10-01T10:00:00Z", true);
                put(c, a, at("inbox"), "m2", "c1", "2026-10-02T10:00:00Z", false);
                put(c, a, at("inbox"), "m3", "c2", "2026-10-03T10:00:00Z", false);
                put(c, a, at("inbox"), "m4", "c3", "2026-10-04T10:00:00Z", true);
                put(c, a, at("archive"), "m5", "done", "2026-10-05T10:00:00Z", true);
                put(c, a, at("deleteditems"), "m6", "trash", "2026-10-06T10:00:00Z", true);
                put(c, a, at(db::JUNK_ROLE), "m7", "junk", "2026-10-07T10:00:00Z", true);
                put(c, a, c.query_row("SELECT id FROM folders WHERE account_id = ?1 AND name = 'Travel'", [a], |r| r.get(0))?, "m8", "filed", "2026-10-08T10:00:00Z", true);
                Access::switch(c, true)?;
                Access::let_change(c, true)?;
                Access::tick_mail(c, a, true)?;
                Ok((a, b))
            })
            .unwrap();
        Self { core: Core::headless(AppState::new(db)), a, b }
    }

    pub fn db<T>(&self, f: impl FnOnce(&mut Connection) -> crate::error::Result<T>) -> T {
        self.core.state().db.with(f).unwrap()
    }

    pub fn id(&self, remote: &str) -> String {
        format!("msg:{}", self.db(|c| Ok(c.query_row("SELECT id FROM messages WHERE remote_id = ?1", [remote], |r| r.get::<_, i64>(0))?)))
    }

    fn these(&self, remote: &[&str]) -> Messages {
        Messages { messages: remote.iter().map(|r| self.id(r).parse().unwrap()).collect() }
    }

    fn place(&self, kind: &str, account: i64) -> String {
        let filter = if kind == "folder" { "AND role IS NULL" } else { "" };
        format!("{kind}:{}", self.db(|c| Ok(c.query_row(&format!("SELECT id FROM {kind}s WHERE account_id = ?1 {filter}"), [account], |r| r.get::<_, i64>(0))?)))
    }

    pub async fn ask(&self, r: Request) -> Answered {
        answer(&self.core, &r).await
    }

    /// Has it done, and gives its step.
    pub async fn step(&self, r: Request) -> String {
        let got = self.ask(r).await.unwrap();
        got["step"].as_str().unwrap_or_else(|| panic!("{got}")).into()
    }

    pub async fn undo(&self, step: &str) -> Value {
        self.ask(Request::Undo(Undo { step: step.parse().unwrap() })).await.unwrap()
    }

    /// Where each message is, whether it's unread (u) and flagged (f), and its labels.
    fn now(&self) -> String {
        self.db(|c| {
            let all = "SELECT group_concat(t, ' ') FROM (SELECT m.remote_id || ':' || COALESCE(f.role, f.name) || CASE m.is_read WHEN 0 THEN ':u' ELSE '' END || CASE m.is_flagged WHEN 1 THEN ':f' ELSE '' END
                         || CASE WHEN EXISTS (SELECT 1 FROM message_labels l WHERE l.message_id = m.id) THEN ':l' ELSE '' END AS t
                       FROM messages m JOIN folders f ON f.id = m.folder_id ORDER BY m.remote_id)";
            Ok(c.query_row(all, [], |r| r.get(0))?)
        })
    }

    fn count(&self, table: &str) -> i64 {
        self.db(|c| Ok(c.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?))
    }

    fn where_is(&self, remote: &str) -> String {
        let now = self.now();
        now.split(' ').find_map(|m| m.strip_prefix(&format!("{remote}:"))).unwrap().into()
    }

    fn yours(&self, conversation: &str, action: Action) {
        triage::apply(&self.core, &[(self.a, conversation.into())], action, None).unwrap();
    }
}

/// Everything that can be undone, on these.
fn all(m: &Mail, remote: &[&str]) -> Vec<Request> {
    let these = || m.these(remote);
    vec![
        Request::Archive(these()),
        Request::Inbox(these()),
        Request::Read(these()),
        Request::Unread(these()),
        Request::Flag(these()),
        Request::Unflag(these()),
        Request::Trash(these()),
        Request::Snooze(Snooze { messages: these().messages, until: "2099-01-01T09:00".into() }),
        Request::Move(Move { messages: these().messages, to: m.place("folder", m.a).parse().unwrap() }),
        Request::Move(Move { messages: these().messages, to: m.place("label", m.a).parse().unwrap() }),
        Request::Label(Label { messages: these().messages, label: m.place("label", m.a).parse().unwrap() }),
        Request::Unlabel(Label { messages: these().messages, label: m.place("label", m.a).parse().unwrap() }),
    ]
}

#[tokio::test]
async fn whatever_an_agent_does_undoing_it_leaves_everything_as_it_was() {
    let every = ["m2", "m3", "m4", "m5", "m6", "m7", "m8"];
    // What's sorted already, so that each of them has something to do.
    type Prepare = fn(&Mail);
    let prepare: [(&str, Prepare); 3] = [
        ("as it comes", |_| {}),
        ("flagged and labelled", |m| {
            m.db(|c| Ok(c.execute_batch("UPDATE messages SET is_flagged = 1; INSERT INTO message_labels (message_id, label) SELECT id, 'L' FROM messages")?));
        }),
        ("snoozed", |m| {
            triage::snooze(&m.core, &[(m.a, "c1".into()), (m.a, "c2".into())], "2098-01-01T09:00:00Z".parse().unwrap(), None, false).unwrap();
        }),
    ];
    let mut did = std::collections::HashSet::new();
    for (how, prepare) in prepare {
        for i in 0..all(&Mail::new(), &every).len() {
            let m = Mail::new();
            prepare(&m);
            m.db(|c| Ok(c.execute("DELETE FROM outbox", [])?));
            let r = all(&m, &every).swap_remove(i);
            let (before, snoozes) = (m.now(), m.db(|c| Ok(c.query_row("SELECT group_concat(conversation_id || until) FROM snoozes", [], |r| r.get::<_, Option<String>>(0))?)));
            let got = m.ask(r.clone()).await.unwrap();
            let Some(step) = got["step"].as_str() else {
                assert_eq!((got["changed"].as_i64(), m.now()), (Some(0), before), "{how}, {r:?}");
                continue;
            };
            assert!(m.now() != before || snoozes.is_some(), "{how}, {r:?} did nothing");
            assert!(m.count("outbox") > 0 || matches!(r, Request::Snooze(_)), "the server hears of it");
            did.insert(r.name());
            let undone = m.undo(step).await;
            assert_eq!((&undone["undone"], undone.get("leftAlone")), (&got["changed"], None), "{how}, {r:?}: {undone}");
            assert_eq!(m.now(), before, "{how}, {r:?}");
            assert_eq!(m.db(|c| Ok(c.query_row("SELECT group_concat(conversation_id || until) FROM snoozes", [], |r| r.get::<_, Option<String>>(0))?)), snoozes, "{how}, {r:?}");
            assert_eq!(m.count("outbox"), 0, "{how}, {r:?}: nothing had gone to the server yet, and nothing does");
            // Once.
            assert_eq!((m.undo(step).await["undone"].as_i64(), m.now()), (Some(0), before));
        }
    }
    for r in all(&Mail::new(), &every) {
        assert!(did.contains(r.name()), "{} was never undone", r.name());
    }
}

#[tokio::test]
async fn several_are_one_step_and_the_answer_says_what_changed() {
    let m = Mail::new();
    m.core.told();
    let got = m.ask(Request::Archive(m.these(&["m2", "m3", "m3", "m5"]))).await.unwrap();
    assert_eq!(got, json!({ "step": got["step"], "did": "Archived 2 conversations", "changed": 2, "unchanged": [m.id("m5")] }));
    let told = m.core.told();
    assert!(told.iter().any(|t| t.0 == "agent-step" && t.1["label"] == "Archived 2 conversations") && told.iter().any(|t| t.0 == "kick"), "{told:?}");
    assert_eq!((m.where_is("m1"), m.where_is("m2"), m.where_is("m4")), ("archive".into(), "archive:u".into(), "inbox".into()));
    let did = async |r| m.ask(r).await.unwrap()["did"].clone();
    assert_eq!(did(Request::Move(Move { messages: m.these(&["m4"]).messages, to: m.place("folder", m.a).parse().unwrap() })).await, "Moved to Travel");
    assert_eq!(did(Request::Label(Label { messages: m.these(&["m4", "m5"]).messages, label: m.place("label", m.a).parse().unwrap() })).await, "Added Clients to 2 conversations");
    assert_eq!(did(Request::Inbox(m.these(&["m2", "m7", "m8"]))).await, "Moved 3 conversations to Inbox");
    assert_eq!((m.where_is("m2"), m.where_is("m7"), m.where_is("m8")), ("inbox:u".into(), "inbox".into(), "inbox".into()));
}

#[tokio::test]
async fn nothing_is_changed_if_something_came_that_the_agent_hasnt_seen() {
    let m = Mail::new();
    let (r, before) = (Request::Archive(m.these(&["m3", "m2"])), m.now());
    m.db(|c| {
        let inbox = db::folder_by_role(c, m.a, "inbox")?.unwrap().id;
        put(c, m.a, inbox, "m9", "c1", "2026-10-09T10:00:00Z", false);
        Ok(())
    });
    let e = m.ask(r).await.unwrap_err();
    assert_eq!(e.code, Code::Changed);
    assert!(e.message.contains(&m.id("m2")), "{}", e.message);
    assert_eq!((m.now(), m.count("agent_steps"), m.count("outbox")), (format!("{before} m9:inbox:u"), 0, 0), "not the other one either");
    // An older message of it isn't good enough.
    assert_eq!(m.ask(Request::Read(m.these(&["m1"]))).await.unwrap_err().code, Code::Changed);
    assert!(m.ask(Request::Archive(m.these(&["m9"]))).await.is_ok());
}

#[tokio::test]
async fn what_makes_no_sense_changes_nothing() {
    let m = Mail::new();
    let before = m.now();
    let code = async |r| m.ask(r).await.unwrap_err().code;
    let (here, there) = (|kind: &str| m.place(kind, m.a).parse().unwrap(), |kind: &str| m.place(kind, m.b).parse().unwrap());
    let messages = || m.these(&["m3"]).messages;
    // In an account that isn't ticked, a folder isn't there. Once it is, it's the wrong account's.
    assert_eq!(code(Request::Move(Move { messages: messages(), to: there("folder") })).await, Code::NotFound);
    m.db(|c| Access::tick_mail(c, m.b, true));
    assert_eq!(code(Request::Move(Move { messages: messages(), to: there("folder") })).await, Code::Usage);
    assert_eq!(code(Request::Label(Label { messages: messages(), label: there("label") })).await, Code::Usage);
    assert_eq!(code(Request::Label(Label { messages: messages(), label: here("folder") })).await, Code::Usage);
    for until in ["tomorrow", "2020-01-01T09:00", "2020-01-01T09:00:00Z", "", "2099-13-01T09:00"] {
        assert_eq!(code(Request::Snooze(Snooze { messages: messages(), until: until.into() })).await, Code::Usage, "{until}");
    }
    assert_eq!(code(Request::Archive(Messages { messages: (0..201).map(|_| m.id("m3").parse().unwrap()).collect() })).await, Code::Usage);
    assert_eq!(code(Request::Undo(Undo { step: "step:1".parse().unwrap() })).await, Code::NotFound);
    assert_eq!((m.now(), m.count("agent_steps")), (before, 0));
}

#[tokio::test]
async fn they_change_nothing_unless_thats_turned_on_as_well() {
    let m = Mail::new();
    let step = m.step(Request::Archive(m.these(&["m3"]))).await;
    m.db(|c| Access::let_change(c, false));
    let before = m.now();
    for r in all(&m, &["m2"]).into_iter().chain([Request::Undo(Undo { step: step.parse().unwrap() })]) {
        assert_eq!(m.ask(r.clone()).await.unwrap_err().code, Code::ReadOnly, "{r:?}");
    }
    assert_eq!((m.now(), m.count("agent_steps")), (before, 1));
    assert_eq!(m.ask(Request::Accounts).await.unwrap()["mayChange"], false);
    // Turned off, or an account unticked, just as it was about to.
    let access = Access::granted(m.core.state()).unwrap();
    m.db(|c| {
        assert_eq!(access.still(c).unwrap_err().code, Code::TryAgain);
        Access::let_change(c, true)?;
        let access = Access::granted_in_test(c, m.a);
        assert!(access.still(c).is_ok());
        Access::tick_mail(c, m.a, false)?;
        assert_eq!(access.still(c).unwrap_err().code, Code::TryAgain);
        Access::tick_mail(c, m.a, true)?;
        Access::switch(c, false)?;
        assert_eq!(access.still(c).unwrap_err().code, Code::TryAgain);
        Ok(())
    });
}

#[tokio::test]
async fn you_and_an_agent_each_take_back_your_own() {
    let m = Mail::new();
    m.yours("c1", Action::Archive);
    let step = m.step(Request::Archive(m.these(&["m3", "m4"]))).await;
    // `z` is yours, though the agent's came later.
    assert_eq!(triage::undo(&m.core).unwrap(), Some(triage::Undone { label: "Archived".into(), kept: 0 }));
    assert_eq!((m.where_is("m2"), m.where_is("m3"), m.where_is("m4")), ("inbox:u".into(), "archive:u".into(), "archive".into()));
    assert_eq!(triage::undo(&m.core).unwrap(), None);
    m.yours("c1", Action::Trash);
    assert_eq!(m.undo(&step).await["undone"], 2);
    assert_eq!((m.where_is("m2"), m.where_is("m3")), ("deleteditems:u".into(), "inbox:u".into()));
}

#[tokio::test]
async fn whichever_of_you_was_last_that_stays() {
    // The agent, then you.
    let m = Mail::new();
    let step = m.step(Request::Archive(m.these(&["m2", "m3"]))).await;
    let travel: i64 = m.place("folder", m.a).split_once(':').unwrap().1.parse().unwrap();
    triage::move_to(&m.core, &[(m.a, "c1".into())], travel, None).unwrap();
    let undone = m.undo(&step).await;
    assert_eq!((&undone["undone"], &undone["leftAlone"]), (&json!(1), &json!([m.id("m2")])), "{undone}");
    assert_eq!((m.where_is("m1"), m.where_is("m2"), m.where_is("m3")), ("Travel".into(), "Travel:u".into(), "inbox:u".into()));
    // You, then the agent.
    let m = Mail::new();
    triage::apply(&m.core, &[(m.a, "c1".into()), (m.a, "c2".into())], Action::Archive, None).unwrap();
    m.step(Request::Trash(m.these(&["m3"]))).await;
    assert_eq!(triage::undo(&m.core).unwrap(), Some(triage::Undone { label: "Archived 2 conversations".into(), kept: 1 }));
    assert_eq!((m.where_is("m2"), m.where_is("m3")), ("inbox:u".into(), "deleteditems:u".into()));
    // All of it changed: it isn't undone, and can be once that's taken back.
    let m = Mail::new();
    let step = m.step(Request::Snooze(Snooze { messages: m.these(&["m3"]).messages, until: "2099-01-01T09:00".into() })).await;
    triage::snooze(&m.core, &[(m.a, "c2".into())], "2098-01-01T09:00:00Z".parse().unwrap(), None, false).unwrap();
    assert_eq!(m.undo(&step).await["undone"], 0);
    triage::undo(&m.core).unwrap();
    assert_eq!((&m.undo(&step).await["undone"], m.where_is("m3"), m.count("snoozes")), (&json!(1), "inbox:u".into(), 0));
}

#[tokio::test]
async fn undoing_puts_back_only_what_the_step_changed() {
    let m = Mail::new();
    let step = m.step(Request::Archive(m.these(&["m3"]))).await;
    m.yours("c2", Action::Flag);
    m.yours("c2", Action::MarkRead);
    assert_eq!((&m.undo(&step).await["undone"], m.where_is("m3")), (&json!(1), "inbox:f".into()), "the flag stays, and so does that it was read");
    // A label taken off since.
    let label = m.place("label", m.a);
    let step = m.step(Request::Label(Label { messages: m.these(&["m3"]).messages, label: label.parse().unwrap() })).await;
    let id = label.split_once(':').unwrap().1.parse().unwrap();
    triage::label(&m.core, &[(m.a, "c2".into())], id, false, false, None).unwrap();
    assert_eq!(m.undo(&step).await["undone"], 0);
}

#[tokio::test]
async fn what_had_gone_to_the_server_is_taken_back_there_too() {
    let m = Mail::new();
    let step = m.step(Request::Archive(m.these(&["m3"]))).await;
    m.db(|c| Ok(c.execute("DELETE FROM outbox", [])?));
    m.undo(&step).await;
    let op: String = m.db(|c| Ok(c.query_row("SELECT op FROM outbox WHERE remote_id = 'm3'", [], |r| r.get(0))?));
    assert!(op.contains(r#""destination":"inbox""#), "{op}");
}

#[tokio::test]
async fn a_step_can_be_undone_after_a_restart_and_goes_with_its_account() {
    let dir = std::env::temp_dir().join(format!("peetmail-steps-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("peetmail.db");
    let m = Mail::with(Db::open(&file).unwrap());
    let (before, a, b) = (m.now(), m.a, m.b);
    let step = m.step(Request::Archive(m.these(&["m2", "m3"]))).await;
    drop(m);
    let m = Mail { core: Core::headless(AppState::new(Db::open(&file).unwrap())), a, b };
    let shown = serde_json::to_value(steps::list(m.core.state()).unwrap()).unwrap();
    assert_eq!((&shown[0]["label"], &shown[0]["subjects"], &shown[0]["undone"]), (&json!("Archived 2 conversations"), &json!(["About c1", "About c2"]), &json!(false)));
    assert_eq!((&m.undo(&step).await["undone"], m.now()), (&json!(2), before));
    assert_eq!(serde_json::to_value(steps::list(m.core.state()).unwrap()).unwrap()[0]["undone"], true);
    m.db(|c| db::delete_account(c, a));
    assert!(steps::list(m.core.state()).unwrap().is_empty());
    drop(m);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn old_steps_go_and_their_numbers_are_never_used_again() {
    let m = Mail::new();
    let first = m.step(Request::Flag(m.these(&["m3"]))).await;
    m.db(|c| Ok(c.execute("UPDATE agent_steps SET at = '2020-01-01T00:00:00.000Z'", [])?));
    let second = m.step(Request::Flag(m.these(&["m4"]))).await;
    assert_eq!((m.count("agent_steps"), m.count("agent_step_parts")), (1, 1));
    m.db(|c| Ok(c.execute("DELETE FROM agent_steps", [])?));
    let third = m.step(Request::Flag(m.these(&["m2"]))).await;
    assert!(first != second && second != third && first != third);
}

#[test]
fn what_fails_halfway_leaves_nothing_behind() {
    let m = Mail::new();
    let access = Access::granted(m.core.state()).unwrap();
    let before = m.now();
    let failed: Result<(), _> = super::triage::in_one(m.core.state(), &access, |tx| {
        crate::actions::apply_in(tx, m.a, "c1", Action::Archive, None)?;
        Err(super::access::not_found("folder"))
    });
    assert_eq!((failed.unwrap_err().code, m.now(), m.count("outbox")), (Code::NotFound, before, 0));
}
