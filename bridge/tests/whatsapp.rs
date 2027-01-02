//! WhatsApp through the bridge, beside Signal: what's different about it.

mod common;

use base64::Engine;
use common::*;
use peetmail_bridge_protocol::log::{Event, LogId};
use peetmail_bridge_protocol::say::Op;
use serde_json::{Value, json};

const ROSA: &str = "61400000002@s.whatsapp.net";
const CREW: &str = "120363000000000001@g.us";

fn message(id: &str, text: &str, more: Value) -> Value {
    let mut m = json!({ "chat": ROSA, "sender": ROSA, "id": id, "at": 5, "message": text });
    m.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    json!({ "type": "message", "message": m })
}

fn log(w: &World) -> LogId {
    w.pc.status.as_ref().unwrap().logs.iter().find(|l| l.service == "whatsapp").unwrap().log.clone()
}

async fn link(w: &mut World) {
    let before = w.whatsapp.of("link").len();
    w.pc.ask(Op::Link { service: "whatsapp".into(), stop: false }).await.unwrap();
    w.whatsapp.asked("link", before + 1).await;
    w.whatsapp.scan_as(json!({ "type": "linked", "pn": "61400000001@s.whatsapp.net", "lid": "900@lid" })).await;
    w.pc.until("WhatsApp is linked", |pc| pc.status.as_ref()?.logs.iter().find(|l| l.account == "whatsapp:61400000001" && l.now[0]["type"] == "connected").map(|_| ())).await;
}

fn now(w: &World) -> Vec<Value> {
    w.pc.status.iter().flat_map(|s| &s.logs).find(|l| l.service == "whatsapp").unwrap().now.clone()
}

async fn service(w: &mut World, op: &str, what: Value) -> Result<Value, String> {
    let log = log(w);
    w.pc.ask(Op::Service { log, op: op.into(), what }).await
}

/// What the log says, but for how it begins.
async fn events(w: &mut World) -> Vec<Event> {
    let log = log(w);
    w.pc.read(&log).await.split_off(2)
}

fn kinds(all: &[Event]) -> Vec<String> {
    all.iter().map(|e| if let Event::Service(v) = e { v["type"].as_str().unwrap().to_string() + if v["more"] == true { "+" } else { "" } } else { format!("{e:?}").split(['(', ' ']).next().unwrap().to_string() }).collect()
}

#[tokio::test]
async fn both_services_go_through_it_each_in_a_log_of_its_own() {
    let mut w = linked().await;
    link(&mut w).await;
    assert_eq!(w.pc.status.as_ref().unwrap().logs.iter().map(|l| l.service.as_str()).collect::<Vec<_>>(), ["signal", "whatsapp"]);
    w.signal.told(common::message(1, "on Signal")).await;
    w.whatsapp.told(message("A", "on WhatsApp", json!({}))).await;
    // A chat's history, in two parts.
    let m = |id: &str| json!({ "chat": CREW, "id": id, "message": "AA==" });
    w.whatsapp.told(json!({ "type": "past", "more": true, "past": { "chat": CREW, "messages": [m("3"), m("2")] } })).await;
    w.whatsapp.told(json!({ "type": "past", "more": false, "past": { "chat": CREW, "conversation": "BB==", "messages": [m("1")] } })).await;
    assert_eq!(kinds(&events(&mut w).await), ["message", "past+", "past+", "past+", "past"]);
    assert_eq!(w.pc.texts().await, ["on Signal"], "that's the first log");

    // Started again, each program gets its own file.
    w.bridge.kill();
    w.bridge.up();
    w.pc.meet().await;
    w.pc.until("both are connected", |pc| (pc.now() == ["connected", "connected"]).then_some(())).await;
    let path = |f: &FakeSignal| f.of("open").last().unwrap()["path"].as_str().unwrap().to_string();
    assert!(path(&w.signal).contains("signal-") && path(&w.whatsapp).contains("whatsapp-"), "{} {}", path(&w.signal), path(&w.whatsapp));
    w.whatsapp.told(message("B", "after that", json!({}))).await;
    assert_eq!(events(&mut w).await.len(), 6);
}

#[tokio::test]
async fn what_a_pc_does_is_written_down_as_the_program_says_it() {
    let mut w = paired().await;
    link(&mut w).await;
    let heard = message("C", "hi", json!({ "fromMe": true }));
    w.whatsapp.reply("send", json!({ "at": 7, "event": heard }));
    let got = service(&mut w, "send", json!({ "chat": ROSA, "messageId": "C", "message": "hi", "vanish": 0 })).await.unwrap();
    assert_eq!((&got["at"], &got["event"]), (&json!(7), &Value::Null));
    assert_eq!(w.whatsapp.of("send")[0]["messageId"], "C");
    // Nobody can be told that it was read, and it was all the same.
    w.whatsapp.fail("read", Some("failed"));
    assert_eq!(service(&mut w, "read", json!({ "chat": ROSA, "author": ROSA, "messages": ["A"] })).await, Err("failed".into()));
    // Nothing comes of what only asks.
    w.whatsapp.reply("hides", json!({ "hides": true }));
    assert_eq!(service(&mut w, "hides", json!({ "chat": CREW })).await.unwrap()["hides"], true);
    let all = events(&mut w).await;
    assert_eq!(all, [Event::Service(heard), Event::Service(json!({ "type": "read", "chat": ROSA, "messages": ["A"] }))]);
    // A picture to send goes by way of the server.
    let file = w.pc.upload(b"a jpeg").await;
    w.whatsapp.reply("upload", json!({ "uploaded": { "url": "u" } }));
    assert_eq!(service(&mut w, "upload", json!({ "images": [{ "file": file }] })).await.unwrap()["uploaded"]["url"], "u");
    assert_eq!(w.whatsapp.of("upload")[0]["images"][0]["data"], base64::engine::general_purpose::STANDARD.encode(b"a jpeg"));
}

#[tokio::test]
async fn pictures_are_stored_and_go_with_their_message() {
    let mut w = paired().await;
    link(&mut w).await;
    w.whatsapp.told(message("P", "a picture's message", json!({ "picture": { "type": "image/png", "size": 70 } }))).await;
    let asked = w.whatsapp.asked("download", 1).await;
    assert_eq!(asked[0]["file"], json!({ "type": "image/png", "message": "a picture's message", "id": "P" }));
    let picture = until("the picture is in the log", async || events(&mut w).await.into_iter().find_map(|e| if let Event::Picture(p) = e { Some(p) } else { None })).await;
    assert_eq!((picture.chat.as_str(), picture.message.as_str(), picture.kind.as_str()), (ROSA, "P", "image/png"));
    assert_eq!(base64::engine::general_purpose::STANDARD.encode(w.pc.download(&picture.file).await.unwrap()), PIXEL);
}

#[tokio::test]
async fn refused_it_says_why_and_waits_for_the_user() {
    let mut w = paired().await;
    link(&mut w).await;
    w.whatsapp.say(&json!({ "type": "restricted", "until": 9 }));
    w.pc.until("the restriction", |pc| (pc.now() == ["connected", "restricted"]).then_some(())).await;
    w.whatsapp.say(&json!({ "type": "restricted", "until": null }));
    w.pc.until("it's over", |pc| (pc.now() == ["connected"]).then_some(())).await;

    w.whatsapp.say(&json!({ "type": "refused", "why": "banned", "until": 1_900_000_000_000_i64 }));
    w.pc.until("it's refused", |pc| (pc.now() == ["refused"]).then_some(())).await;
    // And that's kept.
    w.bridge.kill();
    w.bridge.up();
    w.pc.meet().await;
    assert_eq!(now(&w), [json!({ "type": "refused", "why": "banned", "until": 1_900_000_000_000_i64 })]);
    assert_eq!(w.whatsapp.running(), 0, "it stays away until the user says so");
    service(&mut w, "connect", json!({})).await.unwrap();
    w.pc.until("it's connected", |pc| (pc.now() == ["connected"]).then_some(())).await;
}

/// The program only says what somebody is called when that changes.
#[tokio::test]
async fn names_the_server_has_lost_are_written_again() {
    let mut w = paired().await;
    link(&mut w).await;
    w.pc.meet().await;
    w.server.down();
    let old = w.server.copy();
    w.server.up().await;
    w.pc.meet().await;
    w.whatsapp.told(json!({ "type": "people", "people": [{ "id": ROSA, "saved": "Rosa" }] })).await;
    w.whatsapp.told(json!({ "type": "group", "group": { "id": CREW, "subject": "Crew", "people": [ROSA], "vanish": 0 } })).await;
    w.server.down();
    w.server.put_back(&old);
    w.server.up().await;
    w.pc.meet().await;
    w.whatsapp.told(message("A", "hello", json!({}))).await;
    let all = events(&mut w).await;
    assert_eq!(kinds(&all), ["Missing", "people", "group", "message"], "{all:?}");
}
