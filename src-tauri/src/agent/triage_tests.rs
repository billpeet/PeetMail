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
    let shown = serde_json::to_value(steps::list(m.core.state(), 50).unwrap()).unwrap()["steps"].clone();
    assert_eq!((&shown[0]["label"], &shown[0]["subjects"], &shown[0]["undone"]), (&json!("Archived 2 conversations"), &json!(["About c1", "About c2"]), &json!(false)));
    assert_eq!((&m.undo(&step).await["undone"], m.now()), (&json!(2), before));
    assert_eq!(serde_json::to_value(steps::list(m.core.state(), 50).unwrap()).unwrap()["steps"][0]["undone"], true);
    m.db(|c| db::delete_account(c, a));
    assert_eq!(serde_json::to_value(steps::list(m.core.state(), 50).unwrap()).unwrap()["steps"], json!([]));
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
    let failed: Result<(), _> = super::triage::in_one(m.core.state(), &access, |tx, _| {
        crate::actions::apply_in(tx, m.a, "c1", Action::Archive, None)?;
        Err(super::access::not_found("folder"))
    });
    assert_eq!((failed.unwrap_err().code, m.now(), m.count("outbox")), (Code::NotFound, before, 0));
}

#[tokio::test]
async fn to_the_inbox_goes_what_the_agent_was_shown() {
    let travel = |m: &Mail| m.place("folder", m.a).split_once(':').unwrap().1.parse::<i64>().unwrap();
    let to = |m: &Mail, remote: &str, role: &str| {
        m.db(|c| Ok(c.execute("UPDATE messages SET folder_id = (SELECT id FROM folders WHERE account_id = ?1 AND role = ?2) WHERE remote_id = ?3", rusqlite::params![m.a, role, remote])?));
    };
    // Its newest message is snoozed or in a folder, and an older one in Done.
    for snoozed in [true, false] {
        let m = Mail::new();
        to(&m, "m1", "archive");
        if snoozed {
            triage::snooze(&m.core, &[(m.a, "c1".into())], "2098-01-01T09:00:00Z".parse().unwrap(), None, false).unwrap();
        } else {
            let travel = travel(&m);
            m.db(|c| Ok(c.execute("UPDATE messages SET folder_id = ?1 WHERE remote_id = 'm2'", [travel])?));
        }
        let before = m.now();
        let step = m.step(Request::Inbox(m.these(&["m2"]))).await;
        assert_eq!(m.where_is("m2"), "inbox:u", "snoozed: {snoozed}");
        assert_eq!((&m.undo(&step).await["undone"], m.now()), (&json!(1), before));
    }
    // One that came since is in Trash, where the agent hasn't looked.
    for r in ["inbox", "read", "flag", "trash"] {
        let m = Mail::new();
        to(&m, "m1", "archive");
        to(&m, "m2", "deleteditems");
        m.db(|c| Ok(c.execute("UPDATE messages SET is_read = 0 WHERE remote_id = 'm1'", [])?));
        let these = m.these(&["m1"]);
        m.step(match r { "inbox" => Request::Inbox(these), "read" => Request::Read(these), "flag" => Request::Flag(these), _ => Request::Trash(these) }).await;
        assert_eq!(m.where_is("m2"), "deleteditems:u", "{r}");
    }
    // It's there already, and stays filed or done as it was.
    let m = Mail::new();
    to(&m, "m1", "archive");
    assert_eq!(m.ask(Request::Inbox(m.these(&["m2"]))).await.unwrap()["changed"], 0);
}

#[tokio::test]
async fn whats_unread_already_gets_nothing_else_marked() {
    let m = Mail::new();
    // m1 before it was read.
    let got = m.ask(Request::Unread(m.these(&["m2", "m4"]))).await.unwrap();
    assert_eq!((&got["changed"], &got["unchanged"]), (&json!(1), &json!([m.id("m2")])));
    assert_eq!((m.where_is("m1"), m.where_is("m4")), ("inbox".into(), "inbox:u".into()));
}

#[tokio::test]
async fn all_of_a_conversation_is_undone_or_nothing_of_it() {
    let labels = |m: &Mail| m.count("message_labels");
    let label = |m: &Mail| m.place("label", m.a);
    // The agent gives it a label and takes it out of the inbox, and you delete it.
    let m = Mail::new();
    let step = m.step(Request::Move(Move { messages: m.these(&["m3"]).messages, to: label(&m).parse().unwrap() })).await;
    m.yours("c2", Action::Trash);
    let (before, had) = (m.now(), labels(&m));
    let undone = m.undo(&step).await;
    assert_eq!((&undone["undone"], &undone["leftAlone"]), (&json!(0), &json!([m.id("m3")])), "{undone}");
    assert_eq!((m.now(), labels(&m), had), (before, 1, 1));
    // You take that back, and then it can be undone. It doesn't say it was left alone any more.
    triage::undo(&m.core).unwrap();
    assert_eq!((&m.undo(&step).await["undone"], m.where_is("m3"), labels(&m)), (&json!(1), "inbox:u".into(), 0));
    assert_eq!(serde_json::to_value(steps::list(m.core.state(), 50).unwrap()).unwrap()["steps"][0]["kept"], 0);
    // The other way round.
    let m = Mail::new();
    triage::label(&m.core, &[(m.a, "c2".into())], label(&m).split_once(':').unwrap().1.parse().unwrap(), true, true, None).unwrap();
    m.step(Request::Trash(m.these(&["m3"]))).await;
    assert_eq!(triage::undo(&m.core).unwrap().unwrap().kept, 1);
    assert_eq!((m.where_is("m3"), labels(&m)), ("deleteditems:u:l".into(), 1));
}

#[tokio::test]
async fn yours_undone_after_an_agents_was_doesnt_bring_the_agents_back() {
    let m = Mail::new();
    let step = m.step(Request::Archive(m.these(&["m3"]))).await;
    m.yours("c2", Action::Flag);
    assert_eq!(m.where_is("m3"), "archive:u:f");
    m.undo(&step).await;
    triage::undo(&m.core).unwrap();
    assert_eq!(m.where_is("m3"), "inbox:u");
}

#[tokio::test]
async fn mail_thats_gone_since_is_left_to_whoever_took_it() {
    let requests = |m: &Mail| {
        let label = || Label { messages: m.these(&["m3"]).messages, label: m.place("label", m.a).parse().unwrap() };
        [Request::Archive(m.these(&["m3"])), Request::Label(label()), Request::Unlabel(label())]
    };
    for i in 0..3 {
        let m = Mail::new();
        if i == 2 {
            m.step(requests(&m)[1].clone()).await;
        }
        let step = m.step(requests(&m)[i].clone()).await;
        m.db(|c| {
            c.execute("DELETE FROM outbox", [])?;
            Ok(c.execute("DELETE FROM messages WHERE remote_id = 'm3'", [])?)
        });
        assert_eq!((&m.undo(&step).await["undone"], m.count("outbox")), (&json!(0), 0), "{i}");
    }
}

#[tokio::test]
async fn a_sender_you_blocked_is_blocked_as_before_once_its_undone() {
    let m = Mail::new();
    let rule = || m.db(|c| db::get_setting(c, "blocked_sender:spam@x.com"));
    m.db(|c| {
        c.execute("UPDATE messages SET from_address = 'spam@x.com' WHERE remote_id = 'm7'", [])?;
        db::set_setting(c, "blocked_sender:spam@x.com", r#"{"since":"2026-10-01T00:00:00.000Z"}"#)
    });
    let before = rule();
    let step = m.step(Request::Inbox(m.these(&["m7"]))).await;
    assert_ne!(rule(), before, "or it would go back to Junk on another PC");
    m.undo(&step).await;
    assert_eq!((rule(), m.where_is("m7")), (before, "junkemail".into()));
}

#[tokio::test]
async fn every_step_of_the_last_thirty_days_is_there_to_undo() {
    let m = Mail::new();
    let first = m.step(Request::Archive(m.these(&["m2"]))).await;
    m.db(|c| {
        for _ in 0..600 {
            c.execute("INSERT INTO agent_steps (label) VALUES ('Flagged')", [])?;
            c.execute("INSERT INTO agent_step_parts (step_id, account_id, part) SELECT MAX(s.id), ?1, (SELECT part FROM agent_step_parts LIMIT 1) FROM agent_steps s", [m.a])?;
        }
        Ok(())
    });
    m.step(Request::Flag(m.these(&["m3"]))).await;
    let listed = |most| serde_json::to_value(steps::list(m.core.state(), most).unwrap()).unwrap();
    let (some, all) = (listed(50), listed(602));
    assert_eq!((some["steps"].as_array().unwrap().len(), &some["more"]), (50, &json!(true)));
    assert_eq!((all["steps"].as_array().unwrap().len(), &all["more"]), (602, &json!(false)));
    assert_eq!(m.undo(&first).await["undone"], 1);
    // And none that's older, whether anything has cleaned up since or not.
    let old = m.step(Request::Archive(m.these(&["m2"]))).await;
    m.db(|c| Ok(c.execute("UPDATE agent_steps SET at = '2020-01-01T00:00:00.000Z'", [])?));
    assert_eq!(m.ask(Request::Undo(Undo { step: old.parse().unwrap() })).await.unwrap_err().code, Code::NotFound);
    assert_eq!(listed(50)["steps"], json!([]));
    m.db(|c| steps::forget_old(c));
    assert_eq!((m.count("agent_steps"), m.count("agent_step_parts")), (0, 0));
}

#[tokio::test]
async fn a_step_isnt_undone_if_its_mail_was_moved_and_the_folder_it_went_to_has_gone() {
    let m = Mail::new();
    let step = m.step(Request::Move(Move { messages: m.these(&["m3"]).messages, to: m.place("folder", m.a).parse().unwrap() })).await;
    m.yours("c2", Action::Trash);
    m.db(|c| Ok(c.execute("DELETE FROM folders WHERE account_id = ?1 AND name = 'Travel'", [m.a])?));
    let before = m.count("outbox");
    assert_eq!((&m.undo(&step).await["undone"], m.where_is("m3"), m.count("outbox")), (&json!(0), "deleteditems:u".into(), before));
}

#[tokio::test]
async fn what_an_agent_does_just_after_you_isnt_undone_with_yours() {
    let m = Mail::new();
    // Yours is done, and not yet noted for `z`, when the agent's comes.
    let agents = triage::agents_so_far(m.core.state());
    let yours = m.db(|c| crate::actions::apply_many(c, &[(m.a, "c2".into())], Action::Flag, None));
    m.step(Request::Archive(m.these(&["m3"]))).await;
    triage::push_undo(m.core.state(), agents, crate::actions::UndoGroup { label: "Flagged".into(), entries: yours, rules: vec![] });
    triage::undo(&m.core).unwrap();
    assert_eq!(m.where_is("m3"), "archive:u");
}

#[tokio::test]
async fn a_conversation_is_one_also_if_its_label_and_its_move_were_of_different_messages() {
    let m = Mail::new();
    let label: i64 = m.place("label", m.a).split_once(':').unwrap().1.parse().unwrap();
    // One is in Done without the label, and one in the inbox with it.
    m.db(|c| {
        c.execute("UPDATE messages SET folder_id = (SELECT id FROM folders WHERE account_id = ?1 AND role = 'archive') WHERE remote_id = 'm1'", [m.a])?;
        Ok(c.execute("INSERT INTO message_labels (message_id, label) SELECT id, 'L' FROM messages WHERE remote_id = 'm2'", [])?)
    });
    triage::label(&m.core, &[(m.a, "c1".into())], label, true, true, None).unwrap();
    assert_eq!((m.where_is("m1"), m.where_is("m2")), ("archive:l".into(), "archive:u:l".into()));
    m.step(Request::Trash(m.these(&["m2"]))).await;
    let before = m.now();
    assert_eq!((triage::undo(&m.core).unwrap().unwrap().kept, m.now()), (1, before));
}

#[tokio::test]
async fn a_rule_is_as_it_was_whichever_is_undone_first() {
    let rule = |m: &Mail| m.db(|c| db::get_setting(c, "blocked_sender:spam@x.com"));
    let two_in_junk = || {
        let m = Mail::new();
        m.db(|c| {
            let junk = db::folder_by_role(c, m.a, db::JUNK_ROLE)?.unwrap().id;
            put(c, m.a, junk, "m9", "junk2", "2026-10-09T10:00:00Z", true);
            c.execute("UPDATE messages SET from_address = 'spam@x.com' WHERE remote_id IN ('m7', 'm9')", [])?;
            db::set_setting(c, "blocked_sender:spam@x.com", r#"{"since":"2026-10-01T00:00:00.000Z"}"#)
        });
        m
    };
    let m = two_in_junk();
    let before = (rule(&m), m.now());
    let first = m.step(Request::Inbox(m.these(&["m7"]))).await;
    let second = m.step(Request::Inbox(m.these(&["m9"]))).await;
    // The rule is the second one's now, so that has to go back first.
    let undone = m.undo(&first).await;
    assert_eq!((&undone["undone"], &undone["leftAlone"], m.where_is("m7")), (&json!(0), &json!([m.id("m7")]), "inbox".into()));
    for step in [&second, &first] {
        assert_eq!(m.undo(step).await["undone"], 1);
    }
    assert_eq!((rule(&m), m.now()), before);
    // Both in one step.
    let m = two_in_junk();
    let step = m.step(Request::Inbox(m.these(&["m7", "m9"]))).await;
    assert_eq!(m.undo(&step).await["undone"], 2);
    assert_eq!((rule(&m), m.now()), before);
}

#[tokio::test]
async fn old_mail_an_agent_changed_stays_here_as_long_as_that_can_be_undone() {
    let m = Mail::new();
    let here = || m.db(|c| Ok(c.query_row("SELECT group_concat(remote_id, ' ') FROM (SELECT remote_id FROM messages WHERE remote_id IN ('m3', 'm5') ORDER BY 1)", [], |r| r.get::<_, Option<String>>(0))?)).unwrap_or_default();
    // m3 is here for a search only, and the mail window has passed both.
    let clean_up = |m: &Mail| {
        m.db(|c| {
            c.execute("INSERT INTO search_cache (message_id, added) SELECT id, 1 FROM messages WHERE remote_id IN ('m3', 'm5')", [])?;
            db::clear_search_cache(c)?;
            for folder in ["archive", "deleteditems", "inbox"] {
                let id = db::folder_by_role(c, m.a, folder)?.unwrap().id;
                db::prune_older_than(c, id, "2027-01-01T00:00:00Z")?;
            }
            Ok(())
        })
    };
    let step = m.step(Request::Trash(m.these(&["m3"]))).await;
    m.db(|c| Ok(c.execute("DELETE FROM outbox", [])?));
    clean_up(&m);
    assert_eq!(here(), "m3");
    assert_eq!((&m.undo(&step).await["undone"], m.where_is("m3")), (&json!(1), "inbox:u".into()));
    m.db(|c| Ok(c.execute("DELETE FROM outbox", [])?));
    clean_up(&m);
    assert_eq!(here(), "");
}
