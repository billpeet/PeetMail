//! Something of every kind, as version 1 wrote it (`tests/v1.json`). Logs are kept for years, and
//! the bridge and the PCs aren't updated at the same moment. So whatever changes, this has to
//! open. The keys in it are made up and used for nothing else.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::bridge::{Locked, Running};
use crate::chat_keys::ChatKeys;
use crate::envelope;
use crate::file::StoredFile;
use crate::keys::{BoxSecret, Key, Token};
use crate::line::{Heard, Line};
use crate::log::{End, Entry, Event, Mark, Picture, Read, Record, Tail};
use crate::say::{self, Command, FromBridge, Head, Op, Said, Saying, Status, ToBridge, Unlock};
use crate::{PROTOCOL, json};

const PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/v1.json");

#[derive(Serialize, Deserialize)]
struct Sample {
    master: Key,
    chat_keys: String,
    /// The same, to compare.
    inside: ChatKeys,
    /// A log of the bridge's that was closed, its last one, and one a PC wrote.
    logs: Vec<(End, Vec<Entry>)>,
    records: Vec<Vec<Option<Record>>>,
    file: StoredFile,
    piece: Vec<u8>,
    /// The bridge, and the key pair that it had in memory.
    disk: String,
    session: BoxSecret,
    other_file: Vec<u8>,
    code: String,
    hello: FromBridge,
    locked: FromBridge,
    unlock: String,
    asked: String,
    said: Vec<(FromBridge, Said)>,
    commands: Vec<(ToBridge, Op)>,
}

fn record(event: Event) -> Record {
    Record { at: 1_800_000_000_000, event }
}

fn answer(keys: &mut ChatKeys, line: &mut Line, r: &mut Running) {
    let ToBridge::Ask(asked) = line.ask() else { unreachable!() };
    let status = Status { protocol: PROTOCOL, version: "1".into(), unlocked_by: None, logs: vec![] };
    line.hear(keys, &r.hello(), 0).unwrap();
    line.hear(keys, &r.say(Said::Status(status), Some(&asked), 0).unwrap(), 0).unwrap();
}

fn read_all(keys: &ChatKeys, end: &End, entries: &[Entry]) -> Vec<Option<Record>> {
    let mut mark = Mark::default();
    let read = entries.iter().map(|e| {
        let (read, after) = keys.read(&end.log, &mark, e).unwrap();
        mark = after;
        match read {
            Read::Record(r) => Some(r),
            Read::Removed => None,
        }
    });
    let read = read.collect();
    assert_eq!(mark, end.at);
    read
}

/// Only for a new version, which gets a file of its own.
#[test]
#[ignore = "writes the sample"]
fn write_the_sample() {
    assert!(!std::fs::exists(PATH).unwrap(), "what's there has to stay as it is");
    let (mut keys, mut line) = (ChatKeys::new("b1"), Line::new("Desk"));
    let code = keys.pair(Token("token".into()), 0);
    let mut locked = Locked::pair(&code);
    let [hello, notice] = locked.words();
    line.hear(&mut keys, &hello, 0).unwrap();
    let Heard::Locked(ToBridge::Unlock(unlock)) = line.hear(&mut keys, &notice, 0).unwrap() else { unreachable!() };
    let mut r = locked.open(&unlock).unwrap();
    answer(&mut keys, &mut line, &mut r);

    let mut logs = vec![];
    let begin = |after| record(Event::Begin { service: "signal".into(), account: "signal:me".into(), after });
    let (file, pieces) = StoredFile::of(b"a picture");
    let mut first = r.log();
    for e in [
        begin(None),
        record(Event::Service(json!({ "type": "message", "message": { "chat": "a@signal", "text": "hi" } }))),
        record(Event::Service(json!("removed later"))),
        record(Event::Picture(Picture { chat: "a@signal".into(), message: "1.a".into(), n: 0, kind: "image/jpeg".into(), file: file.clone() })),
        record(Event::Big(file.clone())),
    ] {
        r.write(&mut first, &e).unwrap();
    }
    let mut entries = first.waiting().to_vec();
    entries[2] = keys.remove(&first.log, &entries[2]).unwrap();
    logs.push((first.end(), entries));
    let mut older = keys.log().unwrap();
    for e in [begin(None), record(Event::Service(json!("older")))] {
        keys.write(&mut older, &e).unwrap();
    }

    // Another set, one that nobody has used yet, and a pairing that was given up.
    keys.replace(0).unwrap();
    r.renew(&keys.new_keys().unwrap()).unwrap();
    answer(&mut keys, &mut line, &mut r);
    let mut second: Tail = r.log();
    for e in [begin(Some(first.end())), record(Event::Missing { from: 2, to: 2 })] {
        r.write(&mut second, &e).unwrap();
    }
    keys.begun(&second.log, &begin(Some(first.end())).event).unwrap();
    keys.close(older.end());
    logs.push((second.end(), second.waiting().to_vec()));
    logs.push((older.end(), older.waiting().to_vec()));
    let given_up = keys.pair(Token("token".into()), 0);
    line.hear(&mut keys, &Locked::pair(&given_up).words()[0], 0).unwrap();
    keys.cancel_pairing();
    keys.replace(0).unwrap();

    let ops = [
        Op::Service { log: second.log.clone(), op: "send".into(), what: json!({ "text": "hi" }) },
        Op::Link { service: "signal".into(), stop: false },
        Op::Replace(keys.new_keys().unwrap()),
    ];
    let commands = ops.map(|op| (line.command(&keys, op.clone(), 0).unwrap().1, op)).to_vec();
    let status = Status {
        protocol: 1,
        version: "1.0.0".into(),
        unlocked_by: Some("PC".into()),
        logs: vec![Head { log: second.log.clone(), service: "signal".into(), account: "signal:me".into(), seq: 2, now: vec![] }],
    };
    let all = [
        Said::Status(status),
        Said::Answer { to: "c1".into(), result: Ok(Value::Null) },
        Said::Answer { to: "c1".into(), result: Err("offline".into()) },
        Said::Live { about: "c1".into(), event: json!({ "code": "x" }) },
    ];
    let master = Key::generate();
    let sample = Sample {
        chat_keys: keys.wrap(&master),
        records: logs.iter().map(|(end, entries)| read_all(&keys, end, entries)).collect(),
        inside: keys,
        logs,
        piece: pieces[0].clone(),
        file,
        disk: String::from_utf8(r.save()).unwrap(),
        session: r.session().clone(),
        other_file: r.lock_file("signal", b"session"),
        code: code.to_string(),
        hello,
        locked: notice,
        unlock,
        said: all.map(|s| (r.say(s.clone(), Some("me"), 5).unwrap(), s)).to_vec(),
        asked: "me".into(),
        commands,
        master,
    };
    std::fs::write(PATH, serde_json::to_string_pretty(&sample).unwrap() + "\n").unwrap();
}

#[test]
fn what_version_1_wrote_still_opens() {
    let s: Sample = serde_json::from_str(&std::fs::read_to_string(PATH).unwrap()).unwrap();
    let keys = ChatKeys::unwrap("b1", &s.master, &s.chat_keys).unwrap();
    assert_eq!(keys, s.inside);
    assert_eq!(s.logs.iter().map(|(end, entries)| read_all(&keys, end, entries)).collect::<Vec<_>>(), s.records);
    let kinds: BTreeMap<String, ()> = s.records.iter().flatten().flatten().map(|r| (serde_json::to_value(&r.event).unwrap().as_object().unwrap().keys().next().unwrap().clone(), ())).collect();
    assert_eq!(kinds.keys().collect::<Vec<_>>(), ["begin", "big", "missing", "picture", "service"]);
    assert_eq!(&s.file.open(0, &s.piece).unwrap()[..], b"a picture");

    // The code makes the same keys' hello, and that of the first set is still theirs.
    let code: say::Code = s.code.parse().unwrap();
    assert_eq!(code.token, Some(Token("token".into())));
    let FromBridge::Hello(hello) = &s.hello else { panic!() };
    hello.check("b1", &code.secret).unwrap();
    let FromBridge::Locked(notice) = &s.locked else { panic!() };
    hello.keys.boot.check(say::locked("b1", &notice.session, notice.needs, notice.protocol).bytes(), &crate::keys::decode(&notice.signature).unwrap()).unwrap();

    // A bridge with this key pair in memory.
    let text = envelope::open(&say::unlock("b1", &s.session.public()), &s.session, &code.pcs.command, &s.unlock).unwrap();
    let _: Unlock = json::read(&text).unwrap();
    let mut locked = Locked::with(s.disk.as_bytes(), s.session.clone()).unwrap();
    let mut pc = keys.clone();
    let Heard::Locked(ToBridge::Unlock(unlock)) = Line::new("Desk").hear(&mut pc, &locked.words()[1], 0).unwrap() else { panic!() };
    let mut r = locked.open(&unlock).unwrap();
    assert_eq!(&r.unlock_file("signal", &s.other_file).unwrap()[..], b"session");
    for (sealed, op) in &s.commands {
        let c: Command = r.take(sealed, 0).unwrap();
        assert_eq!(c.op, *op);
    }
    for (word, said) in &s.said {
        let FromBridge::Said(blob) = word else { panic!() };
        let (saying, _): (Saying, _) = keys.open_said(blob).unwrap();
        assert_eq!((&saying.said, saying.asked.as_ref(), saying.session, saying.now), (said, Some(&s.asked), s.session.public(), 5));
    }
}
