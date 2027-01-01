//! PCs and a bridge together, with the sync server in between doing its worst.

use peetmail_bridge_protocol::bridge::{Boot, Bridge};
use peetmail_bridge_protocol::chat_keys::{ChatKeys, NewKeys};
use peetmail_bridge_protocol::keys::{Key, new_id};
use peetmail_bridge_protocol::log::{Entry, Event, Log, Read, Record, Writer};
use peetmail_bridge_protocol::pairing::{Code, Hello};
use peetmail_bridge_protocol::say::{Command, Said, Status};
use peetmail_bridge_protocol::unlock::{Locked, Notice};
use peetmail_bridge_protocol::{Error, PROTOCOL};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const NOW: i64 = 1_800_000_000_000;

/// As it arrives at the other end.
fn sent<T: Serialize + DeserializeOwned>(x: &T) -> T {
    serde_json::from_str(&serde_json::to_string(x).unwrap()).unwrap()
}

/// The bridge's disk, and the bridge while it runs.
struct Machine {
    boot: Boot,
    saved: Vec<u8>,
    bridge: Bridge,
}

impl Machine {
    fn status(&self) -> Status {
        Status { protocol: PROTOCOL, version: "1".into(), now: NOW, started: NOW, unlocked_by: None, log_key: self.bridge.log_key(), logs: vec![] }
    }

    /// Starts again with what's on the disk.
    fn restart(&mut self, pc: &ChatKeys) -> Result<(), Error> {
        let locked = Locked::new(&self.boot, Some(&self.saved), NOW)?;
        let key = locked.open(&pc.unlock(&sent(&locked.notice))?)?;
        self.bridge = Bridge::open(&self.boot, &key, &self.saved)?;
        Ok(())
    }
}

/// What a PC does when it hears the bridge's status.
fn hear_status(pc: &mut ChatKeys, m: &Machine) -> bool {
    let Ok(Said::Status(s)) = pc.hear(&m.bridge.say(&Said::Status(m.status())).unwrap()) else { panic!("not a status") };
    pc.settle(&s)
}

fn start(pc: &mut ChatKeys, code: &Code) -> Machine {
    let (bridge, boot, hello) = Bridge::pair(&code.to_string().parse().unwrap());
    pc.greet(&sent(&hello)).unwrap();
    let locked = Locked::new(&boot, None, NOW).unwrap();
    let key = locked.open(&pc.unlock(&sent(&locked.notice)).unwrap()).unwrap();
    Machine { saved: bridge.save(&key), boot, bridge }
}

fn paired() -> (ChatKeys, Machine) {
    let mut pc = ChatKeys::generate("b1");
    let code = pc.pair("token");
    let m = start(&mut pc, &code);
    assert!(hear_status(&mut pc, &m), "that ends the pairing");
    (pc, m)
}

fn log() -> Log {
    Log { id: "l1".into(), writer: Writer::Bridge }
}

fn says(text: &str) -> Record {
    Record { at: NOW, event: Event::Service(json!({ "type": "message", "message": { "chat": "a@signal", "text": text } })) }
}

fn missing(from: u64, to: u64) -> Record {
    Record { at: NOW, event: Event::Missing { from, to } }
}

fn send() -> Command {
    Command::new("send", Some("l1"), json!({ "text": "hi" }), NOW)
}

#[test]
fn what_the_bridge_writes_every_pc_can_read_and_the_bridge_cant() {
    let (pc, m) = paired();
    let entry = m.bridge.write(&log(), 1, &says("hi")).unwrap();
    assert!(!entry.blob.contains("hi") && m.bridge.wrote(&log(), &entry));

    // A PC that joins later has nothing but the passphrase, and so the master key.
    let master = Key::generate();
    let other = ChatKeys::unwrap("b1", &master, &pc.wrap(&master)).unwrap();
    for pc in [&pc, &other] {
        assert_eq!(pc.read(&log(), 1, &sent(&entry)), Ok(Read::Record(says("hi"))));
    }
    assert_eq!(ChatKeys::unwrap("b1", &Key::generate(), &pc.wrap(&master)), Err(Error::Forged));
    assert_eq!(ChatKeys::unwrap("b2", &master, &pc.wrap(&master)), Err(Error::Forged));

    // All the bridge knows, on disk and in memory, has no key to what it wrote.
    let all = serde_json::to_string(&(&m.bridge, &m.boot)).unwrap();
    let pcs: Value = serde_json::to_value(&pc).unwrap();
    assert!(!all.contains(pcs["log"][0].as_str().unwrap()));
    assert!(!all.contains(pcs["command"].as_str().unwrap()));
}

#[test]
fn the_server_cant_change_what_was_written() {
    let (pc, m) = paired();
    let [one, two]: [Entry; 2] = [1, 2].map(|n| m.bridge.write(&log(), n, &says("hi")).unwrap());

    assert_eq!(pc.read(&log(), 1, &two), Err(Error::Gap { expected: 1, got: 2 }), "one left out");
    assert_eq!(pc.read(&log(), 2, &one), Err(Error::Gap { expected: 2, got: 1 }), "one played again");
    assert_eq!(pc.read(&log(), 1, &Entry { seq: 1, ..two.clone() }), Err(Error::Forged), "renumbered");
    let other = Log { id: "l2".into(), ..log() };
    assert_eq!(pc.read(&other, 1, &one), Err(Error::Forged), "from another log");
    let pcs = Log { writer: Writer::Pc, ..log() };
    assert_eq!(pc.read(&pcs, 1, &one), Err(Error::Forged), "said to be a PC's");
    assert_eq!(pc.read(&log(), 1, &Entry { removed: true, ..one.clone() }).unwrap_err(), Error::Forged, "said to be removed");
    // Another bridge's, for the same PCs to read.
    let (_, stranger) = paired();
    assert_eq!(pc.read(&log(), 1, &stranger.bridge.write(&log(), 1, &says("hi")).unwrap()), Err(Error::Forged));
    assert!(!stranger.bridge.wrote(&log(), &one));
}

#[test]
fn only_a_record_that_accounts_for_all_of_a_gap_can_follow_it() {
    let (pc, m) = paired();
    let read = |next, seq, r: &Record| pc.read(&log(), next, &m.bridge.write(&log(), seq, r).unwrap());
    assert_eq!(read(5, 8, &missing(5, 7)), Ok(Read::Record(missing(5, 7))));
    assert_eq!(read(7, 8, &missing(5, 7)), Ok(Read::Record(missing(5, 7))), "this PC had some of them");
    assert_eq!(read(8, 8, &missing(5, 7)), Ok(Read::Record(missing(5, 7))), "this PC had them all");
    for (next, r) in [(4, missing(5, 7)), (5, missing(5, 6)), (5, missing(5, 9)), (5, says("hi"))] {
        assert_eq!(read(next, 8, &r), Err(Error::Gap { expected: next, got: 8 }));
    }
}

#[test]
fn a_removed_record_needs_a_pc_to_have_removed_it() {
    let (pc, m) = paired();
    let gone = pc.remove(&log(), 1);
    assert_eq!(pc.read(&log(), 1, &sent(&gone)), Ok(Read::Removed));
    assert_eq!(pc.read(&log(), 2, &Entry { seq: 2, ..gone.clone() }), Err(Error::Forged), "another record");
    assert_eq!(pc.read(&log(), 1, &pc.remove(&log(), 2)), Err(Error::Gap { expected: 1, got: 2 }));
    assert_eq!(pc.read(&Log { id: "l2".into(), ..log() }, 1, &gone), Err(Error::Forged), "another log");
    assert_eq!(pc.read(&log(), 1, &paired().0.remove(&log(), 1)), Err(Error::Forged), "somebody else's PC");
    assert!(!m.bridge.wrote(&log(), &gone));
}

#[test]
fn a_pc_can_add_a_log_of_its_own_but_not_to_the_bridges() {
    let (pc, m) = paired();
    let mine = Log { id: new_id(), writer: Writer::Pc };
    let entry = pc.write(&mine, 1, &says("old")).unwrap();
    assert_eq!(pc.read(&mine, 1, &entry), Ok(Read::Record(says("old"))));
    assert_eq!(pc.write(&log(), 1, &says("old")), Err(Error::Forged));
    assert_eq!(m.bridge.write(&mine, 1, &says("old")), Err(Error::Forged));
    assert_eq!(pc.read(&Log { writer: Writer::Bridge, ..mine }, 1, &entry), Err(Error::Forged));
}

#[test]
fn a_record_has_a_most_it_can_be() {
    let (_, m) = paired();
    assert!(m.bridge.write(&log(), 1, &says(&"a".repeat(180_000))).is_ok());
    assert_eq!(m.bridge.write(&log(), 1, &says(&"a".repeat(200_000))), Err(Error::TooBig));
}

#[test]
fn a_command_reaches_the_bridge_once_even_over_a_restart() {
    let (pc, mut m) = paired();
    let blob = pc.command(&send()).unwrap();
    let got = m.bridge.take(&blob, NOW).unwrap();
    assert_eq!((got.op.as_str(), got.log.as_deref(), &got.what), ("send", Some("l1"), &json!({ "text": "hi" })));
    let Value::Object(keys) = serde_json::to_value(&pc).unwrap() else { unreachable!() };
    m.saved = m.bridge.save(&serde_json::from_value(keys["unlock"].clone()).unwrap());
    m.restart(&pc).unwrap();
    assert_eq!(m.bridge.take(&blob, NOW), Err(Error::Again));

    let late = pc.command(&send()).unwrap();
    assert_eq!(m.bridge.take(&late, NOW + 120_000), Err(Error::Late), "after the app said that it failed");
    assert_eq!(m.bridge.take(&paired().0.command(&send()).unwrap(), NOW), Err(Error::Forged), "somebody else's PC");
}

#[test]
fn what_the_bridge_says_is_from_the_bridge() {
    let (pc, m) = paired();
    let all = [
        Said::Answer { to: "c1".into(), result: Ok(json!({ "files": [] })) },
        Said::Answer { to: "c1".into(), result: Err("offline".into()) },
        Said::Live { about: "l1".into(), event: json!({ "type": "code", "code": "sgnl://…" }) },
        Said::Status(m.status()),
    ];
    for said in all {
        assert_eq!(pc.hear(&m.bridge.say(&said).unwrap()), Ok(said.clone()));
        assert_eq!(pc.hear(&paired().1.bridge.say(&said).unwrap()), Err(Error::Forged));
    }
    // A command isn't something the bridge said, whoever can read it.
    assert!(pc.hear(&pc.command(&send()).unwrap()).is_err());
}

#[test]
fn only_who_has_the_code_can_be_the_bridge() {
    let mut pc = ChatKeys::generate("b1");
    assert_eq!(pc.command(&send()), Err(Error::NotPaired));
    let code = pc.pair("token");
    assert_eq!(code.token, "token");

    // The server has seen another code, and the keys of a bridge that had this one.
    let (_, _, strange) = Bridge::pair(&ChatKeys::generate("b1").pair("token"));
    assert_eq!(pc.greet(&strange), Err(Error::Forged));
    let (_, _, hello) = Bridge::pair(&code);
    let mut mixed = serde_json::to_value(&hello).unwrap();
    mixed["keys"]["inbox"] = serde_json::to_value(&strange).unwrap()["keys"]["inbox"].clone();
    assert_eq!(pc.greet(&serde_json::from_value::<Hello>(mixed).unwrap()), Err(Error::Forged));

    // One that stops before it's unlocked has saved nothing, and starts over.
    pc.greet(&hello).unwrap();
    let m = start(&mut pc, &code);
    assert!(hear_status(&mut pc, &m));
    assert!(pc.hear(&m.bridge.say(&Said::Status(m.status())).unwrap()).is_ok());

    // Afterwards the code is worth nothing to whoever finds it.
    assert_eq!(pc.greet(&Bridge::pair(&code).2), Err(Error::NotPaired));
    for bad in ["", "peetmail-bridge-", "peetmail-bridge-AAAA", "hello"] {
        assert_eq!(bad.parse::<Code>(), Err(Error::Garbled));
    }
}

#[test]
fn a_locked_bridge_gives_nothing_away_and_only_our_pcs_unlock_it() {
    let (pc, mut m) = paired();
    // Not a secret in it, nor even a name.
    let Value::Object(secrets) = serde_json::to_value(&m.bridge).unwrap() else { unreachable!() };
    let disk = [m.saved.clone(), serde_json::to_vec(&m.boot).unwrap()].concat();
    let disk = String::from_utf8_lossy(&disk);
    for name in ["record", "inbox", "files"] {
        assert!(!disk.contains(secrets[name].as_str().unwrap()), "{name}");
    }
    assert!(!String::from_utf8_lossy(&m.saved).contains("inbox"));

    let before = m.bridge.clone();
    m.restart(&pc).unwrap();
    assert!(m.bridge == before);

    let (strange_pc, strange) = paired();
    let locked = Locked::new(&m.boot, Some(&m.saved), NOW).unwrap();
    assert_eq!(strange_pc.unlock(&locked.notice), Err(Error::Forged), "another bridge's PC");
    assert_eq!(pc.unlock(&Locked::new(&strange.boot, None, NOW).unwrap().notice), Err(Error::Forged), "another bridge");
    // The server can't say when it started, or have it unlocked for a key pair of its own.
    for (field, value) in [("started", json!(NOW + 1)), ("session", serde_json::to_value(strange_pc.public().log).unwrap()), ("needs", Value::Null)] {
        let mut notice = serde_json::to_value(&locked.notice).unwrap();
        notice[field] = value;
        assert_eq!(pc.unlock(&serde_json::from_value::<Notice>(notice).unwrap()), Err(Error::Forged), "{field}");
    }
    // What unlocked it once doesn't again.
    let blob = pc.unlock(&locked.notice).unwrap();
    assert!(locked.open(&blob).is_ok());
    assert!(Locked::new(&m.boot, Some(&m.saved), NOW).unwrap().open(&blob).is_err());
}

#[test]
fn the_bridges_other_files_are_its_own() {
    let (_, m) = paired();
    let blob = m.bridge.lock_file("signal", b"session");
    assert_eq!(&m.bridge.unlock_file("signal", &blob).unwrap()[..], b"session");
    assert!(m.bridge.unlock_file("whatsapp", &blob).is_err());
    assert!(paired().1.bridge.unlock_file("signal", &blob).is_err());
}

/// What the bridge does with a "keys" command, up to `steps` of its three writes to disk.
fn switch(m: &mut Machine, blob: &str, steps: usize) {
    let c = m.bridge.take(blob, NOW).unwrap();
    let new: NewKeys = serde_json::from_value(c.what).unwrap();
    let boot = m.bridge.switch(&m.boot, &new);
    if steps > 0 {
        m.boot = boot;
    }
    if steps > 1 {
        m.saved = m.bridge.save(&new.unlock);
    }
    if steps > 2 {
        m.boot = m.boot.settled(&m.bridge);
    }
}

fn keys_command(pc: &ChatKeys) -> String {
    pc.command(&Command::new("keys", None, serde_json::to_value(pc.new_keys().unwrap()).unwrap(), NOW)).unwrap()
}

#[test]
fn keys_can_be_replaced_wherever_that_stops() {
    for steps in 0..=3 {
        let (mut pc, mut m) = paired();
        let lost = pc.clone();
        let old = m.bridge.write(&log(), 1, &says("before")).unwrap();
        let removed = pc.remove(&log(), 2);
        let (mine, own) = (Log { id: "mine".into(), writer: Writer::Pc }, pc.clone());
        let uploaded = own.write(&mine, 1, &says("older")).unwrap();

        pc.replace().unwrap();
        assert!(pc.rev > lost.rev);
        // Until the bridge has heard, everything goes on as before.
        assert!(!hear_status(&mut pc, &m));
        assert!(m.bridge.take(&pc.command(&send()).unwrap(), NOW).is_ok());

        switch(&mut m, &keys_command(&pc), steps);
        m.restart(&pc).unwrap();
        if steps < 2 {
            assert!(!hear_status(&mut pc, &m), "it didn't get that far: {steps}");
            switch(&mut m, &keys_command(&pc), 3);
        }
        assert!(hear_status(&mut pc, &m));
        assert!(pc.new_keys().is_none());
        m.boot = m.boot.settled(&m.bridge);
        assert_eq!(serde_json::to_value(&m.boot).unwrap()["commands"], json!([pc.public().command]), "nobody else may unlock it");
        m.restart(&pc).unwrap();

        // The PC that was lost can do nothing any more, and reads nothing new.
        let new = m.bridge.write(&log(), 3, &says("after")).unwrap();
        assert_eq!(lost.read(&log(), 3, &new), Err(Error::UnknownKey));
        assert_eq!(m.bridge.take(&lost.command(&send()).unwrap(), NOW), Err(Error::Forged));
        assert_eq!(m.restart(&lost), Err(Error::UnknownKey));
        // The others read everything.
        assert_eq!(pc.read(&log(), 1, &old), Ok(Read::Record(says("before"))));
        assert_eq!(pc.read(&log(), 2, &removed), Ok(Read::Removed));
        assert_eq!(pc.read(&log(), 3, &new), Ok(Read::Record(says("after"))));
        assert_eq!(pc.read(&mine, 1, &uploaded), Ok(Read::Record(says("older"))));
        assert!(m.bridge.take(&pc.command(&send()).unwrap(), NOW).is_ok());
    }
}

#[test]
fn a_bridge_that_lost_its_disk_can_be_paired_again() {
    // Also half way through replacing the keys.
    for replacing in [false, true] {
        let (mut pc, old) = paired();
        let before = old.bridge.write(&log(), 1, &says("before")).unwrap();
        if replacing {
            pc.replace().unwrap();
        }
        let code = pc.pair("token 2");
        assert_eq!(pc.replace(), Err(Error::NotPaired), "the code has the keys in it");
        let mut m = start(&mut pc, &code);
        assert!(m.bridge.take(&pc.command(&send()).unwrap(), NOW).is_ok(), "before its first status");
        assert!(hear_status(&mut pc, &m));
        assert!(m.bridge.take(&pc.command(&send()).unwrap(), NOW).is_ok());
        m.restart(&pc).unwrap();
        assert_eq!(pc.read(&log(), 1, &before), Ok(Read::Record(says("before"))));
        assert_eq!(pc.hear(&old.bridge.say(&Said::Status(old.status())).unwrap()), Err(Error::Forged), "the old one");
    }
}

#[test]
fn pairing_can_be_started_over() {
    let mut pc = ChatKeys::generate("b1");
    let first = pc.pair("token");
    pc.greet(&Bridge::pair(&first).2).unwrap();
    let second = pc.pair("token 2");
    assert_eq!(pc.greet(&Bridge::pair(&first).2), Err(Error::Forged), "the code before");
    let m = start(&mut pc, &second);
    assert!(hear_status(&mut pc, &m));
    assert_eq!(serde_json::to_value(&pc).unwrap()["bridges"].as_array().unwrap().len(), 1);
}

/// Something of every kind, as version 1 wrote it. Logs are kept for years, so whatever changes,
/// this has to open. The keys in it are made up and used for nothing else.
#[derive(serde::Serialize, serde::Deserialize)]
struct Sample {
    master: Key,
    chat_keys: String,
    record: Entry,
    removed: Entry,
    unlock: Key,
    boot: Boot,
    saved: String,
    command: String,
    said: String,
}

const SAMPLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/v1.json");

/// Only for a new version, which gets a file of its own: `cargo test -- --ignored`.
#[test]
#[ignore = "writes the sample"]
fn write_the_sample() {
    assert!(!std::fs::exists(SAMPLE).unwrap(), "what's there has to stay as it is");
    let (pc, m) = paired();
    let master = Key::generate();
    let sample = Sample {
        chat_keys: pc.wrap(&master),
        record: m.bridge.write(&log(), 1, &says("hi")).unwrap(),
        removed: pc.remove(&log(), 2),
        unlock: serde_json::from_value(serde_json::to_value(&pc).unwrap()["unlock"].clone()).unwrap(),
        saved: serde_json::to_string(&m.saved).unwrap(),
        command: pc.command(&send()).unwrap(),
        said: m.bridge.say(&Said::Answer { to: "c1".into(), result: Err("offline".into()) }).unwrap(),
        boot: m.boot,
        master,
    };
    std::fs::write(SAMPLE, serde_json::to_string_pretty(&sample).unwrap() + "\n").unwrap();
}

#[test]
fn what_version_1_wrote_still_opens() {
    let s: Sample = serde_json::from_str(&std::fs::read_to_string(SAMPLE).unwrap()).unwrap();
    let pc = ChatKeys::unwrap("b1", &s.master, &s.chat_keys).unwrap();
    assert_eq!(pc.read(&log(), 1, &s.record), Ok(Read::Record(says("hi"))));
    assert_eq!(pc.read(&log(), 2, &s.removed), Ok(Read::Removed));
    assert_eq!(pc.hear(&s.said), Ok(Said::Answer { to: "c1".into(), result: Err("offline".into()) }));
    let mut bridge = Bridge::open(&s.boot, &s.unlock, &serde_json::from_str::<Vec<u8>>(&s.saved).unwrap()).unwrap();
    assert_eq!(bridge.take(&s.command, NOW).unwrap().op, "send");
}
