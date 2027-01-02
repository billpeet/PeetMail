mod common;

use base64::Engine;
use common::*;
use peetmail_bridge_protocol::file::StoredFile;
use peetmail_bridge_protocol::log::Event;
use peetmail_bridge_protocol::say::Op;
use serde_json::{Value, json};

fn has(all: &[u8], text: &str) -> bool {
    all.windows(text.len()).any(|w| w == text.as_bytes())
}

fn send(at: u64, text: &str) -> Value {
    json!({ "chat": SAM, "at": at, "text": text, "ranges": [], "quote": null, "images": [], "timer": { "lasts": 0, "version": 0 } })
}

#[tokio::test]
async fn a_bridge_is_paired_with_a_code_and_unlocked_after_that() {
    let mut w = paired().await;
    assert!(w.pc.unlocked > 0);
    assert_eq!(w.pc.status.as_ref().unwrap().unlocked_by.as_deref(), Some("desk"));
    // What came in the code is worth nothing any more: it's in the container's settings.
    let code: peetmail_bridge_protocol::say::Code = w.bridge.code().parse().unwrap();
    let url = format!("http://127.0.0.1:{}/v1/bridge/logs", w.server.bridge_port);
    until("the code's token is refused", async || (reqwest::Client::new().get(&url).bearer_auth(&code.token.as_ref().unwrap().0).send().await.ok()?.status() == 401).then_some(())).await;
    // Its stream closed with that, which is no trouble to wait out: a PC couldn't say anything.
    w.pc.meet().await;
    assert!(!w.bridge.log().contains("the live stream"), "{}", w.bridge.log());

    // The code is still in its settings when it's started again.
    for _ in 0..2 {
        let before = w.pc.unlocked;
        w.bridge.kill();
        w.bridge.up();
        w.pc.meet().await;
        assert!(w.pc.unlocked > before);
    }
    // Any other PC can do it, if it has the keys.
    let mut laptop = Pc::new(&w.server, "pmd_laptop").await;
    (laptop.bridge, laptop.keys) = (w.pc.bridge.clone(), w.pc.keys.clone());
    w.bridge.kill();
    w.bridge.up();
    laptop.meet().await;
    assert_eq!(laptop.status.as_ref().unwrap().unlocked_by.as_deref(), Some("laptop"));
}

#[tokio::test]
async fn a_phone_is_linked_and_its_messages_come_along() {
    let mut w = paired().await;
    // Given up first. The program goes.
    w.pc.ask(Op::Link { service: "signal".into(), stop: false }).await.unwrap();
    w.signal.asked("link", 1).await;
    w.pc.ask(Op::Link { service: "signal".into(), stop: true }).await.unwrap();
    until("the program has stopped", async || (w.signal.running() == 0).then_some(())).await;
    // And of two, the first hears that it's over.
    let first = w.pc.command(Op::Link { service: "signal".into(), stop: false }).await;
    w.signal.asked("link", 2).await;
    w.pc.link(&w.signal).await;
    assert!(w.pc.live.iter().any(|(about, e)| *about == first && e["why"] == "elsewhere"), "{:?}", w.pc.live);

    w.signal.say(&json!({ "type": "history", "state": "fetching" }));
    w.pc.until("how the history is", |pc| (pc.now() == ["connected", "history"]).then_some(())).await;
    let said = |at: u64| json!({ "chat": SAM, "from": SAM, "at": at, "said": { "text": format!("past {at}") } });
    w.signal.told(json!({ "type": "people", "people": [{ "id": SAM, "name": "Sam" }] })).await;
    w.signal.told(json!({ "type": "past", "past": { "chat": SAM, "messages": [said(1), said(2)], "last": true, "done": 1, "total": 1 } })).await;
    w.signal.told(json!({ "type": "people", "people": [{ "id": SAM, "name": "Sam" }] })).await;
    w.signal.say(&json!({ "type": "history", "state": "done" }));
    w.pc.until("the history is done", |pc| (pc.now() == ["connected"]).then_some(())).await;
    w.signal.told(message(5, "hello")).await;

    let log = w.pc.log();
    let events = w.pc.read(&log).await;
    let kinds: Vec<String> = events.iter().map(|e| match e {
        Event::Begin { account, after: None, .. } => format!("begin {account}"),
        Event::Service(v) => v["type"].as_str().unwrap().to_string() + if v["more"] == true { "+" } else { "" },
        e => format!("{e:?}"),
    }).collect();
    assert_eq!(kinds, [&format!("begin signal:{}", ME.split('@').next().unwrap()), "linked", "people", "past+", "past+", "past", "message"]);
    let Event::Service(linked) = &events[1] else { unreachable!() };
    assert_eq!((linked["aci"].as_str(), linked["number"].as_str(), linked.get("tell")), (Some(ME), Some(NUMBER), None));
    assert_eq!(w.pc.status.as_ref().unwrap().logs[0].account, format!("signal:{}", ME.split('@').next().unwrap()));
}

#[tokio::test]
async fn nothing_is_confirmed_before_the_server_has_it() {
    let mut w = linked().await;
    w.server.down();
    let n = w.signal.tell(message(1, "while it's away"));
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    assert_eq!(w.signal.answered(n), None);
    w.server.up().await;
    until("it's confirmed", async || w.signal.answered(n)).await;
    w.pc.meet().await;
    assert_eq!(w.pc.texts().await, ["while it's away"]);
}

/// Stopped at any moment, it loses nothing: what wasn't confirmed is told again.
#[tokio::test]
async fn whenever_its_stopped_nothing_is_lost() {
    let mut w = linked().await;
    let (mut next, mut again) = (1, 0);
    for round in 0..8_u64 {
        let mut told = vec![];
        for _ in 0..30 {
            told.push((next, w.signal.tell(message(next, &format!("m{next}")))));
            next += 1;
        }
        // Somewhere in the middle of it.
        until("it's at it", async || w.signal.answered(told[usize::try_from(round).unwrap() * 3].1)).await;
        w.bridge.kill();
        // Signal still has what the program didn't get confirmed.
        let left: Vec<u64> = told.iter().filter(|(_, n)| w.signal.answered(*n) != Some(true)).map(|(at, _)| *at).collect();
        again += left.len();
        w.bridge.up();
        w.pc.meet().await;
        w.pc.until("connected", |pc| (pc.now() == ["connected"]).then_some(())).await;
        for at in left {
            w.signal.told(message(at, &format!("m{at}"))).await;
        }
    }
    assert!(again > 20, "it was stopped in the middle");
    let mut texts = w.pc.texts().await;
    let all = texts.len();
    texts.dedup();
    texts.sort_by_key(|t| t[1..].parse::<u64>().unwrap());
    texts.dedup();
    assert_eq!(texts, (1..next).map(|n| format!("m{n}")).collect::<Vec<_>>());
    // At most what it was at, and what it hadn't told the program yet.
    assert!(all < 240 + 8 * 6, "only what was under way is there twice: {all}");
}

#[tokio::test]
async fn what_a_pc_does_reaches_signal_once_and_the_other_pcs() {
    let mut w = linked().await;
    let picture = base64::engine::general_purpose::STANDARD.decode(PIXEL).unwrap();
    let file = w.pc.upload(&picture).await;
    let mut what = send(7, "look");
    what["images"] = json!([{ "file": file, "type": "image/png", "width": 1, "height": 1 }]);
    let got = w.pc.service("send", what).await.unwrap();
    assert_eq!(got["files"][0]["pointer"], "sent");
    let sent = &w.signal.of("send")[0];
    assert_eq!((sent["text"].as_str(), sent["images"][0]["data"].as_str(), sent["images"][0].get("file")), (Some("look"), Some(PIXEL), Some(&Value::Null)));
    assert!(sent["within"].as_u64().unwrap() <= 110_000);
    assert!(w.pc.download(&file).await.is_none(), "it's been fetched");

    let target = json!({ "chat": SAM, "at": 9, "target": { "from": ME, "at": 7 }, "text": "look!", "emoji": "👍", "remove": false });
    for op in ["edit", "react", "delete"] {
        w.pc.service(op, target.clone()).await.unwrap();
    }
    // Nobody can be told that it was read. It was all the same.
    w.signal.fail("read", Some("notYet"));
    assert_eq!(w.pc.service("read", json!({ "from": SAM, "at": [3] })).await, Err("notYet".into()));
    w.signal.fail("send", Some("challenge"));
    assert_eq!(w.pc.service("send", send(10, "refused")).await, Err("challenge".into()));
    assert_eq!(w.pc.service("lookUp", json!({ "number": "+61" })).await.unwrap()["id"], SAM);

    let log = w.pc.log();
    let all = w.pc.read(&log).await;
    let of = |k: &str| all.iter().find_map(|e| if let Event::Service(v) = e { Some(v["message"][k].clone()).filter(|v| !v.is_null()) } else { None });
    assert_eq!(of("said").unwrap()["files"][0]["pointer"], "sent");
    assert_eq!((of("edit").unwrap()["new"]["text"].as_str(), of("react").unwrap()["emoji"].as_str(), of("delete").unwrap()["at"].as_u64()), (Some("look!"), Some("👍"), Some(7)));
    let typed = |t: &str| all.iter().filter(|e| matches!(e, Event::Service(v) if v["type"] == t)).count();
    assert_eq!((typed("read"), typed("people")), (1, 1));
    assert!(!format!("{all:?}").contains("refused"));
    // What was sent is a picture too, for PCs that come later.
    until("its picture is stored", async || w.pc.read(&log).await.into_iter().find(|e| matches!(e, Event::Picture(p) if p.message == format!("7.{}", ME.split('@').next().unwrap())))).await;
}

#[tokio::test]
async fn a_command_isnt_done_twice_or_too_late() {
    let mut w = linked().await;
    let log = w.pc.log();
    let op = Op::Service { log: log.clone(), op: "send".into(), what: send(1, "once") };
    let (id, sealed) = w.pc.line.command(&w.pc.keys, op, peetmail_bridge_protocol::clock::now()).unwrap();
    // The server passes it on again and again.
    for _ in 0..3 {
        w.pc.say(&sealed).await;
    }
    w.pc.until("it's done", |pc| pc.answers.remove(&id)).await.unwrap();
    // Two minutes ago.
    let op = Op::Service { log, op: "send".into(), what: send(2, "late") };
    let (_, late) = w.pc.line.command(&w.pc.keys, op, peetmail_bridge_protocol::clock::now() - 120_000).unwrap();
    w.pc.say(&late).await;
    w.pc.service("send", send(3, "after")).await.unwrap();
    // And what was for it before it restarted.
    w.bridge.kill();
    w.bridge.up();
    w.pc.say(&sealed).await;
    w.pc.meet().await;
    w.pc.say(&sealed).await;
    w.pc.until("connected", |pc| (pc.now() == ["connected"]).then_some(())).await;
    w.pc.service("send", send(4, "last")).await.unwrap();
    assert_eq!(w.signal.of("send").iter().map(|c| c["text"].as_str().unwrap().to_string()).collect::<Vec<_>>(), ["once", "after", "last"]);
}

#[tokio::test]
async fn pictures_are_stored_as_they_come_and_files_when_theyre_wanted() {
    let mut w = linked().await;
    w.signal.fail("download", Some("offline"));
    let with = |at: u64, pointer: &str| json!({ "type": "message", "message": { "chat": SAM, "from": SAM, "at": at, "said": { "files": [{ "kind": "image", "type": "image/png", "pointer": pointer, "size": 70 }] } } });
    w.signal.told(with(1, "a")).await;
    w.signal.told(with(2, "b")).await;
    w.signal.asked("download", 1).await;
    // Stopped before it has any, it still knows which it wants.
    w.bridge.kill();
    w.signal.fail("download", None);
    w.bridge.up();
    w.pc.meet().await;
    let log = w.pc.log();
    let pictures = until("both are there", async || {
        let all: Vec<_> = w.pc.read(&log).await.into_iter().filter_map(|e| if let Event::Picture(p) = e { Some(p) } else { None }).collect();
        (all.len() == 2).then_some(all)
    })
    .await;
    assert_eq!(pictures.iter().map(|p| (p.message.split('.').next().unwrap(), p.n, p.kind.as_str())).collect::<Vec<_>>(), [("1", 0, "image/png"), ("2", 0, "image/png")]);
    let pixel = base64::engine::general_purpose::STANDARD.decode(PIXEL).unwrap();
    assert_eq!(w.pc.download(&pictures[0].file).await.unwrap(), pixel);

    // Started again, it doesn't get them once more.
    let asked = w.signal.of("download").len();
    w.bridge.kill();
    w.bridge.up();
    w.pc.meet().await;
    w.pc.until("connected", |pc| (pc.now() == ["connected"]).then_some(())).await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert_eq!(w.signal.of("download").len(), asked);

    let got = w.pc.service("download", json!({ "file": { "kind": "file", "pointer": "z" } })).await.unwrap();
    let file: StoredFile = serde_json::from_value(got["file"].clone()).unwrap();
    assert_eq!(w.pc.download(&file).await.unwrap(), pixel);
    assert_eq!(w.signal.of("download").last().unwrap()["file"]["pointer"], "z");
    w.signal.fail("download", Some("gone"));
    assert_eq!(w.pc.service("download", json!({ "file": { "kind": "file", "pointer": "z" } })).await, Err("gone".into()));
}

#[tokio::test]
async fn a_message_too_long_for_a_record_gets_through() {
    let mut w = linked().await;
    let long = "long ".repeat(60_000);
    w.signal.told(message(1, &long)).await;
    w.signal.told(message(2, "short")).await;
    let log = w.pc.log();
    let all = w.pc.read(&log).await;
    let Event::Big(file) = &all[2] else { panic!("{:?}", all[2]) };
    let Event::Service(v) = serde_json::from_slice(&w.pc.download(file).await.unwrap()).unwrap() else { panic!() };
    assert_eq!(v["message"]["said"]["text"], long);
    assert_eq!(all.len(), 4);
}

#[tokio::test]
async fn it_goes_on_in_another_log_with_other_keys() {
    let mut w = linked().await;
    w.signal.told(message(1, "before")).await;
    let people = json!({ "type": "people", "people": [{ "id": SAM, "name": "Sam" }] });
    w.signal.told(people.clone()).await;
    let old = w.pc.log();
    w.pc.keys.replace(2).unwrap();
    let new = w.pc.keys.new_keys().unwrap();
    w.pc.ask(Op::Replace(new)).await.unwrap();
    assert!(w.pc.keys.new_keys().is_none());
    w.signal.told(message(2, "after")).await;
    w.pc.meet().await;
    let log = w.pc.log();
    assert_ne!(log, old);
    let all = w.pc.read(&log).await;
    let Event::Begin { after: Some(end), .. } = &all[0] else { panic!("{:?}", all[0]) };
    assert_eq!((&end.log, end.at.seq), (&old, 4));
    w.pc.keys.begun(&log, &all[0]).unwrap();
    assert_eq!(w.pc.read(&old).await.len(), 4);
    assert_eq!(w.pc.texts().await, ["after"]);
    // Its files are for the new keys too.
    w.bridge.kill();
    w.bridge.up();
    w.pc.meet().await;
    w.pc.until("connected", |pc| (pc.now() == ["connected"]).then_some(())).await;
    // It still knows what it has said of whom.
    w.signal.told(people).await;
    w.signal.told(message(3, "later")).await;
    assert_eq!(w.pc.texts().await, ["after", "later"]);
    assert_eq!(w.pc.read(&log).await.len(), 4);
}

#[tokio::test]
async fn whats_said_while_the_keys_change_is_done_once() {
    let mut w = linked().await;
    let log = w.pc.log();
    let op = |at: u64, text: &str| Op::Service { log: log.clone(), op: "send".into(), what: send(at, text) };
    let now = peetmail_bridge_protocol::clock::now;
    // One it has just before, and one it gets just after, signed with the old keys.
    let before = w.pc.line.make(&w.pc.keys, op(1, "before"), now()).unwrap();
    let after = w.pc.line.make(&w.pc.keys, op(2, "after"), now()).unwrap();
    let old = w.pc.line.seal(&w.pc.keys, &after).unwrap();
    w.pc.say(&w.pc.line.seal(&w.pc.keys, &before).unwrap()).await;
    w.pc.until("it's done", |pc| pc.answers.remove(&before.id)).await.unwrap();
    w.pc.keys.replace(2).unwrap();
    let new = w.pc.keys.new_keys().unwrap();
    w.pc.ask(Op::Replace(new)).await.unwrap();
    w.pc.say(&old).await;
    // So the PC says both again, as it doesn't know which the bridge had.
    for c in [&before, &after] {
        w.pc.say(&w.pc.line.seal(&w.pc.keys, c).unwrap()).await;
    }
    w.pc.until("it's done", |pc| pc.answers.remove(&after.id)).await.unwrap();
    assert_eq!(w.signal.of("send").iter().map(|c| c["text"].as_str().unwrap().to_string()).collect::<Vec<_>>(), ["before", "after"]);
}

#[tokio::test]
async fn a_server_put_back_to_an_older_copy_is_told_whats_missing() {
    for from_before_the_log in [false, true] {
        let mut w = if from_before_the_log { paired().await } else { linked().await };
        // Wait for its own token: the one from the code is gone after that.
        w.pc.meet().await;
        if !from_before_the_log {
            w.signal.told(message(1, "kept")).await;
        }
        w.server.down();
        let copy = w.server.copy();
        w.server.up().await;
        w.pc.meet().await;
        if from_before_the_log {
            w.pc.link(&w.signal).await;
        }
        w.signal.told(message(2, "lost")).await;
        w.signal.told(message(3, "lost")).await;
        w.server.down();
        let n = w.signal.tell(message(4, "waiting"));
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        // And it's stopped with that on its way.
        w.bridge.kill();
        w.server.put_back(&copy);
        w.server.up().await;
        w.bridge.up();
        w.pc.meet().await;
        assert_eq!(w.signal.answered(n), None);
        // It says so as soon as it's connected, and not with the next message.
        let log = w.pc.log();
        until("it's said what's missing", async || w.pc.read(&log).await.iter().any(|e| matches!(e, Event::Missing { .. })).then_some(())).await;
        w.signal.told(message(5, "after")).await;
        let all = w.pc.read(&log).await;
        assert!(all.iter().any(|e| matches!(e, Event::Missing { .. })), "{all:?}");
        let texts = w.pc.texts().await;
        assert_eq!(texts.iter().filter(|t| *t != "waiting").collect::<Vec<_>>(), if from_before_the_log { vec!["after"] } else { vec!["kept", "after"] });
        assert!(texts.contains(&"waiting".into()), "what hadn't arrived is written again: {texts:?}");
        if from_before_the_log {
            assert!(all.iter().any(|e| matches!(e, Event::Begin { .. })) && all.iter().any(|e| matches!(e, Event::Service(v) if v["type"] == "linked")));
        }
    }
}

#[tokio::test]
async fn a_server_put_back_with_a_record_on_its_way_gets_that_too() {
    let mut w = linked().await;
    w.signal.told(message(1, "kept")).await;
    w.server.down();
    let copy = w.server.copy();
    w.server.up().await;
    w.signal.told(message(2, "lost")).await;
    w.server.down();
    let n = w.signal.tell(message(3, "waiting"));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    w.server.put_back(&copy);
    w.server.up().await;
    until("it's confirmed", async || w.signal.answered(n).filter(|ok| *ok)).await;
    w.pc.meet().await;
    assert_eq!(w.pc.texts().await, ["kept", "waiting"]);

    // Once more, with nothing on its way: it says what's missing all the same.
    w.server.down();
    w.server.put_back(&copy);
    w.server.up().await;
    let log = w.pc.log();
    until("it's said what's missing", async || w.pc.read(&log).await.iter().any(|e| matches!(e, Event::Missing { .. })).then_some(())).await;
}

#[tokio::test]
async fn unlinked_or_refused_it_stops_until_the_user_does_something() {
    let mut w = linked().await;
    w.signal.say(&json!({ "type": "refused" }));
    w.pc.until("refused", |pc| (pc.now() == ["refused"]).then_some(())).await;
    let runs = w.signal.of("open").len();
    w.bridge.kill();
    w.bridge.up();
    w.pc.meet().await;
    assert_eq!(w.pc.now(), ["refused"]);
    assert_eq!(w.pc.service("send", send(1, "x")).await, Err("offline".into()));
    assert_eq!(w.signal.of("open").len(), runs, "it doesn't try by itself");
    w.pc.service("connect", json!({})).await.unwrap();
    w.pc.until("connected", |pc| (pc.now() == ["connected"]).then_some(())).await;

    // A program that stops is started again.
    w.signal.crash();
    w.pc.until("disconnected", |pc| (pc.now() == ["disconnected"]).then_some(())).await;
    w.pc.until("connected", |pc| (pc.now() == ["connected"]).then_some(())).await;

    w.pc.service("unlink", json!({})).await.unwrap();
    w.pc.until("unlinked", |pc| (pc.now() == ["loggedOut"]).then_some(())).await;
    assert_eq!(w.signal.of("unlink").len(), 1);
    // The same phone again: its log goes on.
    let log = w.pc.log();
    w.pc.link(&w.signal).await;
    assert_eq!((w.pc.log(), w.pc.status.as_ref().unwrap().logs.len()), (log, 1));
    w.signal.told(message(2, "back")).await;
    assert_eq!(w.pc.texts().await, ["back"]);
}

#[tokio::test]
async fn another_code_starts_over_and_one_that_was_signed_out_stops() {
    let mut w = linked().await;
    let first = w.pc.status.clone().unwrap();
    w.bridge.kill();
    let code = w.pc.code().await;
    w.bridge.set_code(&code);
    w.bridge.up();
    w.pc.line = peetmail_bridge_protocol::line::Line::new("desk");
    w.pc.meet().await;
    assert!(w.pc.status.as_ref().unwrap().logs.is_empty() && !first.logs.is_empty());
    assert!(w.pc.keys.should_close(&first.logs[0].log));
    w.pc.link(&w.signal).await;

    let (_, bridges) = w.pc.call("GET", "/v1/bridges", None).await;
    for d in bridges[0]["devices"].as_array().unwrap() {
        assert_eq!(w.pc.call("DELETE", &format!("/v1/devices/{}", d["id"]), None).await.0, 204);
    }
    until("it ends", async || w.bridge.ended()).await;
    assert!(w.bridge.log().contains("doesn't let this bridge in"));
}

#[tokio::test]
async fn nobody_can_be_read_in_what_it_leaves_behind() {
    let mut w = linked().await;
    let marker = "xylophone-canary";
    w.signal.told(json!({ "type": "people", "people": [{ "id": SAM, "name": marker, "number": "+61499999999" }] })).await;
    w.signal.told(json!({ "type": "message", "message": { "chat": SAM, "from": SAM, "at": 1, "said": { "text": marker, "files": [{ "kind": "image", "pointer": marker, "type": "image/png" }] } } })).await;
    w.pc.service("send", send(5, marker)).await.unwrap();
    w.signal.fail("send", Some("other"));
    let _ = w.pc.service("send", send(6, marker)).await;
    until("its picture is there", async || {
        let log = w.pc.log();
        w.pc.read(&log).await.into_iter().find(|e| matches!(e, Event::Picture(_)))
    })
    .await;
    let aci = SAM.split('@').next().unwrap();
    for (what, all) in [("the server", w.server.bytes()), ("the bridge's folder", all_bytes(&w.bridge.data())), ("its log", w.bridge.log().into_bytes())] {
        assert!(!all.is_empty());
        for secret in [marker, "+61499999999", NUMBER, aci, "iVBORw0KGgo"] {
            assert!(!has(&all, secret), "{secret} in {what}");
        }
    }
}

#[tokio::test]
async fn what_it_cant_save_isnt_confirmed() {
    let mut w = linked().await;
    // As if its disk were full.
    let lock = rusqlite::Connection::open(w.bridge.data().join("state.db")).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    let n = w.signal.tell(message(1, "once"));
    assert!(!until("it answers", async || w.signal.answered(n)).await);
    lock.execute_batch("ROLLBACK").unwrap();
    w.signal.told(message(1, "once")).await;
    assert_eq!(w.pc.texts().await, ["once"]);
}

#[tokio::test]
async fn linked_again_the_old_device_goes() {
    let mut w = linked().await;
    w.pc.link(&w.signal).await;
    w.signal.asked("unlink", 1).await;
    until("only one runs", async || (w.signal.running() == 1).then_some(())).await;
    assert_eq!(w.pc.now(), ["connected"]);
    w.signal.told(message(1, "here")).await;
    assert_eq!(w.pc.texts().await, ["here"]);
}

#[tokio::test]
async fn a_history_that_didnt_come_is_asked_for_again() {
    let mut w = linked().await;
    let runs = w.signal.of("open").len();
    w.signal.say(&json!({ "type": "history", "state": "failed" }));
    w.signal.asked("open", runs + 1).await;
    w.pc.until("connected", |pc| (pc.now() == ["connected"]).then_some(())).await;
    w.signal.told(message(1, "here")).await;
}

#[tokio::test]
async fn names_the_server_has_lost_are_said_again() {
    let mut w = linked().await;
    w.server.down();
    let copy = w.server.copy();
    w.server.up().await;
    let people = json!({ "type": "people", "people": [{ "id": SAM, "name": "Sam" }] });
    w.signal.told(people.clone()).await;
    w.server.down();
    w.server.put_back(&copy);
    w.server.up().await;
    let log = w.pc.log();
    let named = async |pc: &mut Pc| pc.read(&log).await.iter().any(|e| matches!(e, Event::Service(v) if v["type"] == "people"));
    until("it's said what's missing", async || w.pc.read(&log).await.iter().any(|e| matches!(e, Event::Missing { .. })).then_some(())).await;
    assert!(!named(&mut w.pc).await);
    // As the helper does when it starts, which it does for this.
    w.signal.asked("open", 2).await;
    w.signal.told(people).await;
    assert!(named(&mut w.pc).await);
}

#[tokio::test]
async fn while_the_server_cant_store_anything_it_says_so() {
    let mut w = linked().await;
    // As if its disk were full.
    let lock = w.server.db();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    let n = w.signal.tell(message(1, "waiting"));
    w.pc.until("it says so", |pc| (pc.now() == ["notStored"]).then_some(())).await;
    // Asked, it answers, and nothing is done that couldn't be kept.
    w.pc.meet().await;
    assert_eq!(w.pc.now(), ["notStored"]);
    assert_eq!(w.pc.service("send", send(2, "no")).await, Err("server".into()));
    assert_eq!(w.signal.answered(n), None);
    lock.execute_batch("ROLLBACK").unwrap();
    until("it's confirmed", async || w.signal.answered(n)).await;
    w.pc.until("connected", |pc| (pc.now() == ["connected"]).then_some(())).await;
    assert_eq!(w.pc.texts().await, ["waiting"]);
    assert!(w.signal.of("send").is_empty());
}

/// The phone's history is a file of gigabytes, and a container's /tmp is memory.
#[cfg(unix)]
#[tokio::test]
async fn the_helpers_temporary_files_are_on_the_disk_and_dont_stay() {
    use std::os::unix::fs::PermissionsExt;
    let server = SyncServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let (program, said) = (dir.path().join("helper"), dir.path().join("said"));
    std::fs::write(&program, format!("#!/bin/sh\ntouch \"$TMPDIR/archive\"\necho \"$TMPDIR $PAIRING_CODE\" >> {}\ncat >/dev/null\n", said.display())).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut signal = FakeSignal::start().await;
    signal.addr = program.to_string_lossy().into_owned();
    let mut pc = Pc::new(&server, "pmd_desk").await;
    let code = pc.code().await;
    let mut bridge = Bridge::new(&server, &signal, &signal, &code);
    pc.meet().await;
    pc.ask(Op::Link { service: "signal".into(), stop: false }).await.unwrap();
    let tmp = until("it runs", async || std::fs::read_to_string(&said).ok().filter(|t| t.ends_with('\n'))).await;
    let tmp = std::path::PathBuf::from(tmp.trim_end());
    assert!(tmp.starts_with(bridge.data()) && tmp.join("archive").exists(), "{tmp:?}");
    pc.ask(Op::Link { service: "signal".into(), stop: true }).await.unwrap();
    until("they're gone", async || (!tmp.exists()).then_some(())).await;
    // Also when it was stopped in the middle.
    std::fs::create_dir_all(&tmp).unwrap();
    bridge.kill();
    bridge.up();
    pc.meet().await;
    assert!(!tmp.exists());
}

/// One that doesn't fit in a record has a file, which belongs to the log: and that's lost as well.
#[tokio::test]
async fn a_long_message_waits_for_a_log_thats_lost_too() {
    let mut w = paired().await;
    w.pc.meet().await;
    w.server.down();
    let copy = w.server.copy();
    w.server.up().await;
    w.pc.meet().await;
    w.pc.link(&w.signal).await;
    w.server.down();
    let long = "long ".repeat(60_000);
    let n = w.signal.tell(message(1, "first"));
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    w.server.put_back(&copy);
    w.server.up().await;
    until("it's confirmed", async || w.signal.answered(n).filter(|ok| *ok)).await;
    w.pc.meet().await;
    assert_eq!(w.pc.texts().await, ["first"]);

    // And with that one on its way.
    w.server.down();
    w.server.put_back(&copy);
    let n = w.signal.tell(message(2, &long));
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    w.server.up().await;
    until("it gets an answer", async || w.signal.answered(n)).await;
    w.signal.told(message(2, &long)).await;
    w.signal.told(message(3, "after")).await;
    w.pc.meet().await;
    let log = w.pc.log();
    let all = w.pc.read(&log).await;
    assert!(all.iter().any(|e| matches!(e, Event::Big(_))) && all.iter().any(|e| matches!(e, Event::Begin { .. })), "{all:?}");
    assert_eq!(w.pc.texts().await, ["after"]);

    // And with that one the last it had written when it was stopped.
    w.signal.told(message(4, &long)).await;
    w.bridge.kill();
    w.server.down();
    w.server.put_back(&copy);
    w.server.up().await;
    w.bridge.up();
    w.pc.meet().await;
    w.signal.told(message(5, "last")).await;
    w.pc.meet().await;
    let all = w.pc.read(&log).await;
    assert!(all.iter().any(|e| matches!(e, Event::Big(_))) && all.iter().any(|e| matches!(e, Event::Begin { .. })), "{all:?}");
    assert_eq!(w.pc.texts().await, ["last"]);
}

#[tokio::test]
async fn a_bridge_put_back_to_an_older_copy_says_so_and_goes_on_once_its_linked_again() {
    let mut w = linked().await;
    w.bridge.kill();
    let copy: Vec<_> = std::fs::read_dir(w.bridge.data()).unwrap().flatten().filter(|f| f.path().is_file()).map(|f| (f.path(), std::fs::read(f.path()).unwrap())).collect();
    w.bridge.up();
    w.pc.meet().await;
    w.pc.until("connected", |pc| (pc.now() == ["connected"]).then_some(())).await;
    w.signal.told(message(1, "one")).await;
    let old = w.pc.log();
    w.bridge.kill();
    std::fs::read_dir(w.bridge.data()).unwrap().flatten().filter(|f| f.path().is_file()).for_each(|f| std::fs::remove_file(f.path()).unwrap());
    copy.iter().for_each(|(path, data)| std::fs::write(path, data).unwrap());
    w.bridge.up();
    w.pc.meet().await;
    w.pc.until("it says so", |pc| (pc.now() == ["oldCopy"]).then_some(())).await;
    w.pc.link(&w.signal).await;
    w.signal.told(message(2, "two")).await;
    assert_eq!(w.pc.texts().await, ["two"]);
    assert_ne!(w.pc.log(), old);
    assert_eq!(w.pc.read(&old).await.len(), 3, "what there was can still be read");
}
