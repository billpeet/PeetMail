//! PCs and a bridge together, with the sync server in between doing its worst.

mod common;

use common::*;
use crate::bridge::{Locked, Running};
use crate::chat_keys::ChatKeys;
use crate::file::StoredFile;
use crate::keys::{Key, Token};
use crate::line::{Heard, Line};
use crate::log::{End, Entry, Event, LogId, Mark, Read, Tail};
use crate::{Error, PROTOCOL};
use crate::say::{Code, FromBridge, Op, Said, Status, ToBridge};
use serde_json::{Value, json};

/// Another log's id with the key of this one.
fn copy_of(id: &LogId, start: &str) -> LogId {
    let text = id.as_str();
    serde_json::from_value(json!(format!("{start}{}", &text[start.len()..]))).unwrap()
}

#[test]
fn what_the_bridge_writes_every_pc_can_read_and_the_bridge_cant() {
    let (pc, mut m) = paired();
    m.write(&says("nobodyshouldseethis"));
    assert!(!m.server[1].blob.contains("nobodyshouldseethis"));

    // A PC that joins later has nothing but the passphrase, and so the master key.
    let master = Key::generate();
    let other = ChatKeys::unwrap("b1", &master, &pc.keys.wrap(&master)).unwrap();
    for keys in [&pc.keys, &other] {
        assert_eq!(read_all(keys, &m.tail.log, &m.server).unwrap().0, [begin(None), says("nobodyshouldseethis")]);
    }
    assert_eq!(ChatKeys::unwrap("b1", &Key::generate(), &pc.keys.wrap(&master)), Err(Error::Forged));
    assert_eq!(ChatKeys::unwrap("b2", &master, &pc.keys.wrap(&master)), Err(Error::Forged));
}

#[test]
fn the_server_cant_change_what_was_written() {
    let (pc, mut m) = paired();
    let begun = read_all(&pc.keys, &m.tail.log, &m.server).unwrap().1;
    m.write(&says("one"));
    m.write(&says("two"));
    let [_, one, two] = m.server.clone().try_into().unwrap();
    let log = m.tail.log.clone();
    let read = |mark: &Mark, e: &Entry| pc.keys.read(&log, mark, e).map(|r| r.0);
    let after_one = pc.keys.read(&log, &begun, &one).unwrap().1;

    assert_eq!(read(&begun, &two), Err(Error::Gap { expected: 2, got: 3 }), "one left out");
    assert_eq!(read(&after_one, &one), Err(Error::Gap { expected: 3, got: 2 }), "one played again");
    assert_eq!(read(&begun, &Entry { seq: 2, ..two.clone() }), Err(Error::Forged), "renumbered");
    assert_eq!(read(&begun, &Entry { removed: true, ..one.clone() }).unwrap_err(), Error::UnknownKey, "said to be removed");
    assert_eq!(pc.keys.read(&copy_of(&log, "AAAA"), &begun, &one), Err(Error::Forged), "from another log of the same bridge");
    // Another bridge's, for other PCs.
    let (_, stranger) = paired();
    assert_eq!(pc.keys.read(&stranger.tail.log, &Mark::default(), &stranger.server[0]), Err(Error::UnknownKey));
    assert_eq!(read(&begun, &Entry { seq: 2, ..stranger.server[0].clone() }), Err(Error::UnknownKey));
}

#[test]
fn the_server_cant_show_one_pc_something_else_than_another() {
    let (pc, mut m) = paired();
    // It says that it failed to store X. A bridge that was put back from a copy, or that wrote
    // it anew against what `Tail` says, signs another record with the same number.
    let before = m.tail.clone();
    m.write(&says("X"));
    let x = m.server.pop().unwrap();
    m.tail = before;
    m.write(&says("Y"));
    let y = m.server.last().unwrap().clone();
    m.write(&says("X"));
    let after = m.server.last().unwrap().clone();

    assert_eq!((x.seq, y.seq), (2, 2));
    assert!(read_all(&pc.keys, &m.tail.log, &m.server).is_ok());
    let forked = [m.server[0].clone(), x.clone(), after.clone()];
    assert_eq!(read_all(&pc.keys, &m.tail.log, &forked), Err(Error::Split), "Y would never have been missed");
    // And not by way of a removal: that's of X, and not of what has its number.
    // Nor when it's the last of a log that has been closed.
    let mut keys = pc.keys.clone();
    keys.close(End { log: m.tail.log.clone(), at: read_all(&pc.keys, &m.tail.log, &m.server[..2]).unwrap().1 });
    assert!(read_all(&keys, &m.tail.log, &m.server[..2]).is_ok());
    assert_eq!(read_all(&keys, &m.tail.log, &[m.server[0].clone(), x.clone()]), Err(Error::Split));
    let forked = [m.server[0].clone(), pc.keys.remove(&m.tail.log, &x).unwrap(), after];
    assert_eq!(read_all(&pc.keys, &m.tail.log, &forked), Err(Error::Split));
}

#[test]
fn what_waits_to_be_sent_is_sent_as_it_was() {
    let (pc, m) = paired();
    let mut tail = m.tail.clone();
    for t in ["a", "b"] {
        m.running().write(&mut tail, &says(t)).unwrap();
    }
    // Saved, and then the bridge was stopped.
    let mut tail: Tail = sent(&tail);
    let waiting = tail.waiting().to_vec();
    assert_eq!(waiting.iter().map(|e| e.seq).collect::<Vec<_>>(), [2, 3]);
    tail.stored(2);
    assert_eq!(tail.waiting(), &waiting[1..]);
    let all = [&m.server[..], &waiting].concat();
    assert_eq!(read_all(&pc.keys, &tail.log, &all).unwrap().1, tail.end().at);
}

#[test]
fn only_a_record_that_accounts_for_all_of_a_gap_can_follow_it() {
    let (pc, mut m) = paired();
    for n in 2..=7 {
        m.write(&says(&n.to_string()));
    }
    let marks: Vec<Mark> = (1..=7).map(|n| read_all(&pc.keys, &m.tail.log, &m.server[..n]).unwrap().1).collect();
    let before = m.tail.clone();
    let mut try_it = |mark: &Mark, event: Event| {
        m.tail = before.clone();
        let record = record(event);
        m.write(&record);
        pc.keys.read(&m.tail.log, mark, m.server.last().unwrap()).map(|r| assert_eq!(r.0, Read::Record(record)))
    };
    for had in 4..=7 {
        assert_eq!(try_it(&marks[had - 1], Event::Missing { from: 5, to: 7 }), Ok(()), "this PC had {had} of them");
    }
    for (had, event) in [(3, Event::Missing { from: 5, to: 7 }), (4, Event::Missing { from: 5, to: 6 }), (4, Event::Missing { from: 5, to: 8 }), (4, says("hi").event)] {
        assert_eq!(try_it(&marks[had - 1], event), Err(Error::Gap { expected: had as u64 + 1, got: 8 }));
    }
}

#[test]
fn a_removed_record_needs_a_pc_to_have_removed_it() {
    let (pc, mut m) = paired();
    let begun = read_all(&pc.keys, &m.tail.log, &m.server).unwrap().1;
    m.write(&says("one"));
    m.write(&says("two"));
    let log = m.tail.log.clone();
    let gone = pc.keys.remove(&log, &m.server[1]).unwrap();
    assert_eq!(pc.keys.remove(&log, &gone).unwrap(), gone, "once is enough");
    assert_eq!(pc.keys.read(&log, &begun, &pc.keys.remove(&log, &m.server[2]).unwrap()), Err(Error::Gap { expected: 2, got: 3 }));
    assert_eq!(pc.keys.read(&log, &begun, &Entry { seq: 3, ..gone.clone() }), Err(Error::Forged), "another record");
    assert_eq!(pc.keys.read(&copy_of(&log, "AAAA"), &begun, &gone), Err(Error::Forged), "another log");
    assert_eq!(pc.keys.read(&log, &begun, &paired().0.keys.removals(&log, &m.server[1])[0]), Err(Error::UnknownKey), "somebody else's PC");

    m.server[1] = sent(&gone);
    let (read, at) = read_all(&pc.keys, &log, &m.server).unwrap();
    assert_eq!((read, at), (vec![begin(None), says("two")], m.tail.end().at), "the rest can still be read");
}

#[test]
fn what_doesnt_fit_in_a_record_goes_in_a_file() {
    let (pc, mut m) = paired();
    let before = m.tail.clone();
    // Control characters take six times the room in JSON.
    let big = says(&"\u{1}".repeat(256 * 1024));
    assert_eq!(m.running().write(&mut m.tail.clone(), &big), Err(Error::TooBig));
    assert_eq!(m.tail, before);
    let deep = (0..125).fold(json!(1), |v, _| json!([v]));
    assert_eq!(m.running().write(&mut m.tail.clone(), &record(Event::Service(deep))), Err(Error::TooBig), "it couldn't be read again");
    let (file, pieces) = StoredFile::of(&serde_json::to_vec(&big.event).unwrap());
    m.write(&record(Event::Big(file)));
    let Read::Record(r) = pc.keys.read(&m.tail.log, &read_all(&pc.keys, &m.tail.log, &m.server[..1]).unwrap().1, &m.server[1]).unwrap().0 else { panic!() };
    let Event::Big(file) = r.event else { panic!() };
    let back: Vec<u8> = (0..).zip(&pieces).flat_map(|(n, p)| file.open(n, p).unwrap().to_vec()).collect();
    assert_eq!(serde_json::from_slice::<Event>(&back).unwrap(), big.event);
}

#[test]
fn a_log_from_a_pc_is_only_read_once_its_finished() {
    let (pc, m) = paired();
    let mut tail = pc.keys.log().unwrap();
    for r in [begin(None), says("old")] {
        pc.keys.write(&mut tail, &r).unwrap();
    }
    let server = tail.waiting().to_vec();
    let mut other = pc.keys.clone();
    assert_eq!(read_all(&other, &tail.log, &server), Err(Error::NotClosed));
    let mut keys = pc.keys.clone();
    keys.close(tail.end());
    other.merge(&sent(&keys)).unwrap();
    assert_eq!(read_all(&other, &tail.log, &server).unwrap().0, [begin(None), says("old")]);

    // Whatever comes after isn't read, also when it's genuine.
    let mark = tail.end().at;
    pc.keys.write(&mut tail, &says("more")).unwrap();
    assert_eq!(other.read(&tail.log, &mark, tail.waiting().last().unwrap()), Err(Error::PastEnd));
    // Nobody adds to somebody else's.
    assert_eq!(pc.keys.write(&mut m.tail.clone(), &says("x")), Err(Error::UnknownKey));
    assert_eq!(m.running().write(&mut tail, &says("x")), Err(Error::Replaced));
}

#[test]
fn a_command_is_done_once_and_in_time() {
    let (mut pc, mut m) = paired();
    let (id, sealed) = pc.command(send(&m), 1_000);
    let got = m.running().take(&sent(&sealed), 2_000).unwrap();
    assert_eq!((got.id, got.op), (id, send(&m)));
    assert_eq!(m.running().take(&sealed, 3_000), Err(Error::Again));
    let (_, late) = pc.command(send(&m), 1_000);
    assert_eq!(m.running().take(&late, 121_000), Err(Error::Late), "the app has said that it failed");
    assert_eq!(m.running().take(&sealed, 1_000_000), Err(Error::Late));
    let (mut strange, n) = paired();
    assert_eq!(m.running().take(&strange.command(send(&n), 0).1, 0), Err(Error::UnknownKey), "somebody else's PC");

    // After a restart it's for a session that's over, whatever the clock says.
    let (_, before) = pc.command(send(&m), 0);
    m.restart(&mut pc).unwrap();
    assert_eq!(m.running().take(&before, 0), Err(Error::UnknownKey));
    pc.meet(&mut m).unwrap();
    assert!(m.running().take(&pc.command(send(&m), 0).1, 0).is_ok());
}

#[test]
fn a_clock_thats_wrong_makes_no_difference() {
    let (mut pc, mut m) = paired();
    // The PC has been on for a year, and the bridge for a minute.
    let year = 365 * 86_400_000;
    pc.line = Line::new("Desk");
    pc.meet_at(&mut m, year, 60_000).unwrap();
    let (_, sealed) = pc.command(send(&m), year + 5_000);
    assert!(m.running().take(&sealed, 66_000).is_ok());
    let (_, sealed) = pc.command(send(&m), year + 5_000);
    assert_eq!(m.running().take(&sealed, 65_000 + 111_000), Err(Error::Late));
}

#[test]
fn what_the_bridge_says_cant_be_played_again() {
    let (mut pc, mut m) = paired();
    let live = |n: i32| Said::Live { about: "l1".into(), event: json!({ "type": "code", "code": n }) };
    let [one, two] = [1, 2].map(|n| m.running().say(live(n), None, 0).unwrap());
    assert_eq!(pc.hear(&two), Ok(Heard::Said(live(2))));
    assert_eq!(pc.hear(&one), Err(Error::Again));
    assert_eq!(pc.hear(&two), Err(Error::Again));

    // A PC that has just connected doesn't know how old something is, until it has asked.
    let old = m.answer(&pc.line.ask());
    pc.line = Line::new("Desk");
    for word in &old[1..] {
        assert_eq!(pc.hear(word), Ok(Heard::Ask));
    }
    assert!(pc.line.command(&pc.keys, send(&m), 0).is_err());
    let new = m.answer(&pc.line.ask());
    assert!(matches!(pc.hear(&new[1]), Ok(Heard::Said(Said::Status(_)))));
    // Nor after the bridge has restarted.
    let before = new;
    m.restart(&mut pc).unwrap();
    let new = m.running().say(live(3), None, 0).unwrap();
    assert_eq!(pc.hear(&new), Ok(Heard::Ask));
    pc.meet(&mut m).unwrap();
    for word in [&old[1], &before[1]] {
        assert_eq!(pc.hear(word), Ok(Heard::Ask), "from the session before");
    }

    for said in [Said::Answer { to: "c1".into(), result: Ok(json!({ "files": [] })) }, Said::Answer { to: "c1".into(), result: Err("offline".into()) }] {
        let word = m.running().say(said.clone(), None, 0).unwrap();
        assert_eq!(pc.hear(&sent(&word)), Ok(Heard::Said(said)));
        assert_eq!(paired().0.hear(&word), Err(Error::UnknownKey));
    }
}

#[test]
fn after_reconnecting_only_an_answer_shows_whats_new() {
    let (mut pc, mut m) = paired();
    pc.meet_at(&mut m, 1000, 1000).unwrap();
    let status = |m: &Machine, seq, now| m.running().say(Said::Status(Status { protocol: PROTOCOL, version: seq, unlocked_by: None, logs: vec![] }), None, now).unwrap();
    let old = status(&m, "old".into(), 2000);
    let held_up = status(&m, "held up".into(), 2100);
    // An hour later the server has only that to say.
    let hour = 3_600_000;
    pc.line.reconnected();
    assert_eq!(pc.line.hear(&mut pc.keys, &old, hour), Ok(Heard::Ask));
    for word in m.answer_at(&pc.line.ask(), hour) {
        pc.line.hear(&mut pc.keys, &word, hour).unwrap();
    }
    assert_eq!(pc.line.hear(&mut pc.keys, &held_up, hour), Err(Error::Again));
    // One that arrives late doesn't make the bridge's clock look slow.
    let late = status(&m, "late".into(), hour);
    assert!(pc.line.hear(&mut pc.keys, &late, hour + 100_000).is_ok());
    assert!(m.running().take(&pc.command(send(&m), hour + 100_000).1, hour + 200_000).is_ok());
}

#[test]
fn only_who_has_the_code_can_be_the_bridge() {
    let mut pc = Pc::new();
    assert_eq!(pc.keys.replace(0), Err(Error::NotPaired));
    assert!(pc.keys.log().is_err());
    let code = pc.keys.pair(Token("token".into()), 0);
    assert_eq!(code.token, Some(Token("token".into())));
    assert_eq!(code.to_string().parse::<Code>().unwrap(), code);

    let strange = Locked::pair(&Pc::new().keys.pair(Token("token".into()), 0));
    assert_eq!(pc.hear(&strange.words()[0]), Err(Error::UnknownKey));
    // The server puts its own keys in.
    let mut mixed = serde_json::to_value(&Locked::pair(&code).words()[0]).unwrap();
    mixed["hello"]["keys"] = serde_json::to_value(&strange.words()[0]).unwrap()["hello"]["keys"].clone();
    assert_eq!(pc.hear(&serde_json::from_value(mixed).unwrap()), Err(Error::Forged));

    // One that's stopped while it's pairing has saved nothing, and starts over. Whatever the
    // server repeats of the one before makes no difference.
    let dead = Locked::pair(&code).words();
    pc.hear(&dead[0]).unwrap();
    let mut m = Machine::start(Locked::pair(&code));
    m.unlock(&mut pc).unwrap();
    pc.hear(&dead[0]).unwrap();
    assert!(matches!(pc.hear(&dead[1]), Ok(Heard::Locked(_))));
    pc.meet(&mut m).unwrap();
    assert!(m.running().take(&pc.command(send(&m), 0).1, 0).is_ok());

    // From then on the code is worth nothing to whoever finds it.
    let thief = Locked::pair(&code).words();
    for words in [thief, dead] {
        assert_eq!(pc.hear(&words[0]), Ok(Heard::Nothing));
        assert_eq!(pc.hear(&words[1]), Err(Error::UnknownKey));
    }
    for bad in ["", "peetmail-bridge-", "peetmail-bridge-AAAA", "hello"] {
        assert_eq!(bad.parse::<Code>(), Err(Error::Garbled));
    }
}

#[test]
fn a_pairing_thats_given_up_changes_nothing() {
    let (mut pc, mut m) = paired();
    let first = pc.keys.pair(Token("2".into()), 0);
    let begun = Locked::pair(&first).words();
    pc.hear(&begun[0]).unwrap();
    assert!(matches!(pc.hear(&begun[1]), Ok(Heard::Locked(_))));
    let works = |pc: &mut Pc, m: &mut Machine| {
        m.restart(pc).unwrap();
        pc.meet(m).unwrap();
        assert!(m.running().take(&pc.command(send(m), 0).1, 0).is_ok());
    };
    works(&mut pc, &mut m);
    let second = pc.keys.pair(Token("3".into()), 0);
    let words = Locked::pair(&first).words();
    assert_eq!((pc.hear(&words[0]), pc.hear(&words[1])), (Ok(Heard::Nothing), Err(Error::Replaced)), "the code before");
    assert_eq!(pc.hear(&begun[1]), Err(Error::Replaced), "also when it had answered already");
    pc.keys.cancel_pairing();
    let words = Locked::pair(&second).words();
    assert_eq!((pc.hear(&words[0]), pc.hear(&words[1])), (Ok(Heard::Nothing), Err(Error::Replaced)), "cancelled");
    works(&mut pc, &mut m);
    pc.keys.replace(0).unwrap();
    replace(&mut pc, &mut m);
    works(&mut pc, &mut m);
}

#[test]
fn a_locked_bridge_gives_nothing_away_and_only_our_pcs_unlock_it() {
    let (mut pc, mut m) = paired();
    let disk = String::from_utf8(m.disk.clone().unwrap()).unwrap();
    for name in ["\"record\":\"", "\"files\"", "\"pcs\""] {
        assert_eq!(disk.matches(name).count(), usize::from(name.contains("record")), "{name}: only the public one, in hello");
    }
    m.restart(&mut pc).unwrap();
    assert!(m.disk.clone().unwrap() != disk.as_bytes(), "each time with another nonce");

    let (mut strange_pc, strange) = paired();
    let mut locked = Locked::load(m.disk.as_ref().unwrap()).unwrap();
    let [_, notice] = locked.words();
    assert_eq!(strange_pc.hear(&notice), Err(Error::UnknownKey), "another bridge's PC");
    assert_eq!(pc.hear(&Locked::load(strange.disk.as_ref().unwrap()).unwrap().words()[1]), Err(Error::UnknownKey), "another bridge");
    // The server can't have it unlocked for a key pair of its own, or as if it were new.
    assert!(strange_pc.hear(&Locked::load(strange.disk.as_ref().unwrap()).unwrap().words()[1]).is_ok());
    for (field, value) in [("session", serde_json::to_value(&Locked::load(m.disk.as_ref().unwrap()).unwrap().words()[1]).unwrap()["locked"]["session"].clone()), ("needs", Value::Null)] {
        let mut changed = serde_json::to_value(&notice).unwrap();
        changed["locked"][field] = value;
        assert_eq!(pc.hear(&serde_json::from_value(changed).unwrap()), Err(Error::Forged), "{field}");
    }
    // What unlocked it once doesn't again.
    let Ok(Heard::Locked(ToBridge::Unlock(blob))) = pc.hear(&notice) else { panic!() };
    assert!(locked.open(&blob).is_ok());
    assert_eq!(locked.open(&blob).err(), Some(Error::Again), "two of it could each take a command");
    assert!(Locked::load(m.disk.as_ref().unwrap()).unwrap().open(&blob).is_err());
}

#[test]
fn a_bridge_we_know_is_never_unlocked_as_if_it_were_new() {
    // While it's pairing it has no file, and any key will do. Somebody with its boot key could
    // say the same later, to get a key that's newer than what they have.
    let (mut pc, m) = paired();
    let words = m.locked.as_ref().unwrap().words();
    assert_eq!(pc.hear(&words[1]), Err(Error::Forged));

    // One that needs a key that isn't here: another PC has made new ones.
    let mut disk: Value = serde_json::from_slice(m.disk.as_ref().unwrap()).unwrap();
    disk["is"]["needs"] = json!("AAAAAAAAAAAAAAAAAAAAAA");
    let words = Locked::load(&serde_json::to_vec(&disk).unwrap()).unwrap().words();
    assert_eq!(pc.hear(&words[1]), Err(Error::UnknownKey));
}

#[test]
fn the_bridges_other_files_are_its_own() {
    let (mut pc, mut m) = paired();
    let blob = m.running().lock_file("signal", b"session");
    assert_eq!(&m.running().unlock_file("signal", &blob).unwrap()[..], b"session");
    assert!(m.running().unlock_file("whatsapp", &blob).is_err());
    assert!(paired().1.running().unlock_file("signal", &blob).is_err());

    pc.keys.replace(0).unwrap();
    replace(&mut pc, &mut m);
    assert!(m.running().unlock_file("signal", &blob).is_ok(), "until it has been locked again");
    let again = m.running().lock_file("signal", b"session");
    m.running().forget_old_files();
    assert!(m.running().unlock_file("signal", &blob).is_err());
    assert!(m.running().unlock_file("signal", &again).is_ok());
}

#[test]
fn a_lost_pc_and_an_old_disk_are_worth_nothing_once_the_keys_are_replaced() {
    let (mut pc, mut m) = paired();
    m.write(&says("before"));
    let (mut lost, old_disk) = (pc.clone(), m.disk.clone().unwrap());
    let old_log = (m.tail.log.clone(), m.server.clone());

    pc.keys.replace(0).unwrap();
    let told = pc.command(Op::Replace(pc.keys.new_keys().unwrap()), 0).1;
    replace(&mut pc, &mut m);
    m.write(&says("after"));
    let order = pc.command(send(&m), 0).1;

    // The lost PC by itself.
    assert_eq!(read_all(&lost.keys, &m.tail.log, &m.server), Err(Error::UnknownKey));
    assert_eq!(lost.hear(&m.running().hello()), Err(Error::UnknownKey));
    assert_eq!(lost.hear(&Locked::load(m.disk.as_ref().unwrap()).unwrap().words()[1]), Err(Error::UnknownKey));
    let fake = lost.keys.removals(&m.tail.log, &m.server[1])[0].clone();
    let begun = read_all(&pc.keys, &m.tail.log, &m.server[..1]).unwrap().1;
    assert_eq!(pc.keys.read(&m.tail.log, &begun, &fake), Err(Error::Forged), "it has no say in what came later");
    let mut made_up = lost.keys.log().unwrap();
    lost.keys.write(&mut made_up, &says("I never said this")).unwrap();
    assert_eq!(pc.keys.read(&made_up.log, &Mark::default(), &made_up.waiting()[0]), Err(Error::NotClosed));

    // With the old disk as well: the thief's own copy of the bridge, as it was.
    let mut locked = Locked::load(&old_disk).unwrap();
    let Ok(Heard::Locked(ToBridge::Unlock(blob))) = lost.hear(&locked.words()[1]) else { panic!() };
    let mut thief = locked.open(&blob).unwrap();
    assert_eq!(pc.hear(&locked.words()[1]), Err(Error::Replaced), "our PCs don't unlock it");
    for sealed in [told, order] {
        assert_eq!(thief.take(&sealed, 0), Err(Error::UnknownKey), "what went over the line before");
    }
    assert_eq!(pc.hear(&thief.say(Said::Live { about: String::new(), event: Value::Null }, None, 0).unwrap()), Err(Error::Replaced));
    let file = m.running().lock_file("signal", b"session");
    assert!(thief.unlock_file("signal", &file).is_err());
    let mut tail = tail_of(&old_log.0, m.ended);
    thief.write(&mut tail, &says("forged")).unwrap();
    assert_eq!(pc.keys.read(&old_log.0, &m.ended, tail.waiting().last().unwrap()), Err(Error::PastEnd));

    // What was there before can still be read.
    assert_eq!(read_all(&pc.keys, &old_log.0, &old_log.1).unwrap().0, [begin(None), says("before")]);
}

#[test]
fn a_bridge_that_was_broken_into_is_out_once_another_is_paired() {
    let (mut pc, mut old) = paired();
    old.write(&says("before"));
    let mark = read_all(&pc.keys, &old.tail.log, &old.server).unwrap().1;
    let m = pair(&mut pc);
    pc.keys.close(End { log: old.tail.log.clone(), at: mark });
    assert_eq!(read_all(&pc.keys, &old.tail.log, &old.server).unwrap().0, [begin(None), says("before")]);
    old.write(&says("forged"));
    assert_eq!(pc.keys.read(&old.tail.log, &mark, old.server.last().unwrap()), Err(Error::PastEnd));
    let mut another = old.running().log();
    old.running().write(&mut another, &says("forged")).unwrap();
    assert_eq!(pc.keys.read(&another.log, &Mark::default(), &another.waiting()[0]), Err(Error::NotClosed));
    assert_eq!(pc.hear(&old.running().say(Said::Live { about: String::new(), event: Value::Null }, None, 0).unwrap()), Err(Error::Replaced));
    assert_eq!(pc.hear(&Locked::load(old.disk.as_ref().unwrap()).unwrap().words()[1]), Err(Error::Replaced));
    assert!(m.running().take(&pc.command(send(&m), 0).1, 0).is_ok());
}

#[test]
fn keys_can_be_replaced_wherever_that_stops() {
    for saved in [false, true] {
        let (mut pc, mut m) = paired();
        pc.keys.replace(0).unwrap();
        // Until the bridge has heard, everything goes on as before.
        pc.meet(&mut m).unwrap();
        assert!(m.running().take(&pc.command(send(&m), 0).1, 0).is_ok());

        let new = pc.keys.new_keys().unwrap();
        m.running().renew(&new).unwrap();
        if saved {
            m.save();
        }
        // Stopped before anybody heard that it has.
        m.restart(&mut pc).unwrap();
        pc.meet(&mut m).unwrap();
        assert_eq!(pc.keys.new_keys().is_none(), saved);
        if !saved {
            replace(&mut pc, &mut m);
        }
        assert!(pc.keys.new_keys().is_none());
        m.restart(&mut pc).unwrap();
        pc.meet(&mut m).unwrap();
        assert!(m.running().take(&pc.command(send(&m), 0).1, 0).is_ok());
    }
    let (_, m) = paired();
    let mut other = ChatKeys::new("b2");
    let mut n = Machine::start(Locked::pair(&other.pair(Token("t".into()), 0)));
    let mut pc = Pc { keys: other, line: Line::new("Desk") };
    n.unlock(&mut pc).unwrap();
    pc.meet(&mut n).unwrap();
    pc.keys.replace(0).unwrap();
    assert_eq!(m.running().renew(&pc.keys.new_keys().unwrap()), Err(Error::Forged), "another bridge's");
}

#[test]
fn losing_another_pc_meanwhile_takes_other_keys_again() {
    for heard_of_the_first in [false, true] {
        let (mut pc, mut m) = paired();
        pc.keys.replace(0).unwrap();
        let second = pc.clone();
        let first = pc.keys.new_keys().unwrap();
        if heard_of_the_first {
            m.running().renew(&first).unwrap();
            m.save();
        }
        pc.keys.replace(0).unwrap();
        assert_ne!(pc.keys.new_keys().unwrap(), first);
        pc.meet(&mut m).unwrap();
        replace(&mut pc, &mut m);
        m.write(&says("after"));
        assert!(pc.keys.new_keys().is_none());
        assert!(read_all(&pc.keys, &m.tail.log, &m.server).is_ok());
        assert_eq!(read_all(&second.keys, &m.tail.log, &m.server), Err(Error::UnknownKey));
    }
}

#[test]
fn copies_of_the_keys_can_always_be_put_together() {
    let (pc, mut m) = paired();
    let old = pc.keys.clone();
    // Two PCs make new keys at the same time, and a third starts pairing.
    let [mut a, mut b, mut c] = [pc.clone(), pc.clone(), pc.clone()];
    a.keys.replace(0).unwrap();
    b.keys.replace(0).unwrap();
    c.keys.pair(Token("t".into()), 0);
    c.keys.close(m.tail.end());
    let all = [&a.keys, &b.keys, &c.keys, &old];
    let mut results = vec![];
    for order in [[0, 1, 2, 3], [3, 2, 1, 0], [1, 3, 0, 2], [2, 0, 3, 1]] {
        let mut k = all[order[0]].clone();
        for i in &order[1..] {
            k.merge(&sent(all[*i])).unwrap();
        }
        results.push(k);
    }
    assert!(results.windows(2).all(|w| w[0] == w[1]), "in whatever order");
    let mut again = results[0].clone();
    again.merge(&results[0]).unwrap();
    assert_eq!(again, results[0]);
    assert!(again.merge(&ChatKeys::new("b2")).is_err());

    // The bridge heard of one before they were. Nothing's lost: what it writes can be read.
    m.running().renew(&a.keys.new_keys().unwrap()).unwrap();
    m.save();
    b.keys = results[0].clone();
    b.meet(&mut m).unwrap();
    m.begin_after(Some(m.tail.end()));
    assert!(read_all(&b.keys, &m.tail.log, &m.server).is_ok());

    // An old copy from the server takes nothing away.
    let now = b.keys.clone();
    b.keys.merge(&old).unwrap();
    assert_eq!(b.keys, now);
}

#[test]
fn what_a_newer_version_added_is_kept() {
    let (pc, _) = paired();
    let mut v = serde_json::to_value(&pc.keys).unwrap();
    v["added"] = json!("later");
    v["sets"][0]["added"] = json!({ "a": 1 });
    let newer: ChatKeys = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(serde_json::to_value(&newer).unwrap(), v);
    let mut old = pc.keys.clone();
    old.merge(&newer).unwrap();
    assert_eq!(old, newer);
    // Of two that each added something, both.
    v["sets"][0]["added"] = json!({ "b": 2 });
    old.merge(&serde_json::from_value(v).unwrap()).unwrap();
    assert_eq!(serde_json::to_value(&old).unwrap()["sets"][0]["added"], json!({ "a": 1, "b": 2 }));
}

#[test]
fn secrets_dont_show_in_debug_output() {
    let (mut pc, m) = paired();
    pc.keys.replace(0).unwrap();
    let new = pc.keys.new_keys().unwrap();
    let c = m.running().take(&pc.command(Op::Replace(new.clone()), 0).1, 0).unwrap();
    let code = pc.keys.pair(Token("TOKEN".into()), 0);
    let shown = format!("{c:?} {code:?} {:?}", pc.keys);
    let v = serde_json::to_value(&new).unwrap();
    for secret in [v["unlock"].as_str().unwrap(), v["code"]["secret"].as_str().unwrap(), "TOKEN"] {
        assert!(!shown.contains(secret));
    }
}

/// What somebody can do who has the keys of a PC that was lost, and the server. `now` are the
/// PCs' keys after they were replaced, and `m` is the bridge that goes by them.
fn a_thief_gets_nowhere(lost: &ChatKeys, now: &ChatKeys, m: &Machine, logs: &[End]) {
    for code in lost.codes() {
        // Poses as a bridge that had that code, and asks to be unlocked.
        for word in Locked::pair(&code).words() {
            let mut pc = Pc { keys: now.clone(), line: Line::new("Desk") };
            assert!(!matches!(pc.hear(&word), Ok(Heard::Locked(_))));
        }
        // Or needs no unlocking, and answers what the server passes on.
        let mut thief = Running::forged(&code);
        let mut pc = Pc { keys: now.clone(), line: Line::new("Desk") };
        let _ = pc.hear(&thief.hello());
        let ToBridge::Ask(asked) = pc.line.ask() else { unreachable!() };
        let word = thief.say(Said::Live { about: String::new(), event: Value::Null }, Some(&asked), 0).unwrap();
        assert!(pc.hear(&word).is_err());
        assert_eq!(pc.line.command(&pc.keys, send(m), 0), Err(Error::Away));
        let mut tail = thief.log();
        thief.write(&mut tail, &begin(Some(m.tail.end()))).unwrap();
        assert!(pc.keys.read(&tail.log, &Mark::default(), &tail.waiting()[0]).is_err());
        assert!(pc.keys.begun(&tail.log, &begin(Some(m.tail.end())).event).is_err());
        // Nor does it end a log from before somewhere else.
        for old in logs {
            assert!(pc.keys.begun(&tail.log, &begin(Some(old.clone())).event).is_err());
        }
    }
    let last = m.server.last().unwrap();
    let before = read_all(now, &m.tail.log, &m.server[..m.server.len() - 1]).unwrap().1;
    for removal in lost.removals(&m.tail.log, last) {
        assert!(now.read(&m.tail.log, &before, &removal).is_err());
    }
}

#[test]
fn keys_that_nobody_used_are_dead_once_others_are_in_use() {
    // Two PCs make keys at once, and a third is lost that knows them all.
    let (mut pc, mut m) = paired();
    let mut other = pc.clone();
    pc.keys.replace(1).unwrap();
    other.keys.replace(1).unwrap();
    pc.keys.merge(&other.keys).unwrap();
    pc.keys.pair(Token("t".into()), 2);
    let lost = pc.keys.clone();
    let before = m.tail.end();
    // Only the newest goes to the bridge.
    pc.keys.replace(3).unwrap();
    replace(&mut pc, &mut m);
    assert!(pc.keys.new_keys().is_none());
    a_thief_gets_nowhere(&lost, &pc.keys, &m, &[before]);
    // Nor when the PCs have only heard `hello`, and the server holds back the rest.
    let mut behind = pc.clone();
    pc.keys.replace(4).unwrap();
    behind.keys.merge(&pc.keys).unwrap();
    replace(&mut pc, &mut m);
    behind.hear(&m.running().hello()).unwrap();
    assert_eq!(read_all(&behind.keys, &m.tail.log, &m.server).unwrap().0.len(), 1);
    for removal in lost.removals(&m.tail.log, &m.server[0]) {
        assert!(behind.keys.read(&m.tail.log, &Mark::default(), &removal).is_err());
    }
    // And it doesn't remove anything itself that nobody would believe.
    assert_eq!(behind.keys.remove(&m.tail.log, &m.server[0]), Err(Error::Away));
}

#[test]
fn keys_made_for_one_bridge_never_go_to_another() {
    let (mut pc, old) = paired();
    let code = pc.keys.pair(Token("t".into()), 1);
    let mut other = pc.clone();
    other.keys.merge(&pc.keys).unwrap();
    // Both the old bridge and the new one could have got these.
    pc.keys.replace(2).unwrap();
    let meant_for_old = pc.keys.new_keys().unwrap();
    assert_eq!(pc.hear(&Locked::pair(&code).words()[1]), Err(Error::UnknownKey));
    let mut m = Machine::start(Locked::pair(&code));
    assert_eq!(m.unlock(&mut pc).err(), Some(Error::Replaced), "whoever knew the keys before knew this code too");
    // One that's made after it is good, and then those are dead.
    let mut m = { let code = pc.keys.pair(Token("t".into()), 3); m = Machine::start(Locked::pair(&code)); m.unlock(&mut pc).unwrap(); m };
    pc.meet(&mut m).unwrap();
    assert!(pc.keys.new_keys().is_none());
    old.running().renew(&meant_for_old).unwrap();
    assert_eq!(pc.hear(&old.running().hello()), Ok(Heard::Nothing));
    let ToBridge::Ask(asked) = pc.line.ask() else { unreachable!() };
    let word = old.running().say(Said::Live { about: String::new(), event: Value::Null }, Some(&asked), 0).unwrap();
    assert_eq!(pc.hear(&word), Err(Error::Replaced));
    // A PC that hadn't heard of any of that went along with the code. It doesn't matter.
    let mut stale = Machine::start(Locked::pair(&code));
    stale.unlock(&mut other).unwrap();
    other.meet(&mut stale).unwrap();
    other.keys.merge(&pc.keys).unwrap();
    assert!(other.keys.stands(pc.keys.codes()[0].set()) && other.keys.fingerprint() == pc.keys.fingerprint());
}

#[test]
fn a_code_thats_void_stays_so_even_if_a_pc_went_along_with_it() {
    let (mut pc, mut m) = paired();
    let code = pc.keys.pair(Token("t".into()), 1);
    let mut stale = pc.clone();
    pc.keys.replace(2).unwrap();
    replace(&mut pc, &mut m);
    let mut thief = Machine::start(Locked::pair(&code));
    thief.unlock(&mut stale).unwrap();
    stale.meet(&mut thief).unwrap();
    stale.keys.merge(&pc.keys).unwrap();
    pc.keys.merge(&stale.keys).unwrap();
    assert_eq!(stale.keys, pc.keys);
    stale.meet(&mut m).unwrap();
    assert!(m.take(&stale.command(send(&m), 0).1).is_ok());
    assert_eq!(thief.restart(&mut stale), Err(Error::Replaced));
}

/// A bridge that's in use is only ever replaced by another that's paired later: not by keys that a
/// PC which hadn't heard of it makes for the one before.
#[test]
fn a_replaced_bridge_cant_come_back() {
    for replaced_too in [false, true] {
        let (mut pc, mut old) = paired();
        let mut stale = pc.clone();
        let mut m = pair(&mut pc);
        let mark = read_all(&stale.keys, &old.tail.log, &old.server).unwrap().1;
        pc.keys.close(End { log: old.tail.log.clone(), at: mark });
        if replaced_too {
            pc.keys.replace(5).unwrap();
        }
        stale.meet(&mut old).unwrap();
        let theirs = stale.keys.replace(3_600_000).unwrap();
        replace(&mut stale, &mut old);
        pc.keys.merge(&stale.keys).unwrap();
        stale.keys.merge(&pc.keys).unwrap();
        assert!(!stale.keys.stands(theirs), "it's told to make them again");
        assert_eq!(old.restart(&mut pc), Err(Error::Replaced));
        for pc in [&mut pc, &mut stale] {
            m.restart(pc).unwrap();
            pc.meet(&mut m).unwrap();
            assert!(m.take(&pc.command(send(&m), 0).1).is_ok());
            assert_eq!(pc.keys.new_keys().is_some(), replaced_too);
        }
        if replaced_too {
            // It has restarted since.
            pc.meet(&mut m).unwrap();
            replace(&mut pc, &mut m);
            m.restart(&mut pc).unwrap();
        }
    }
}

#[test]
fn a_cancelled_code_is_never_any_good_again() {
    let (mut pc, mut old) = paired();
    let code = pc.keys.pair(Token("t".into()), 1);
    assert!(pc.keys.waits(code.set()));
    let mut stale = pc.clone();
    pc.keys.cancel_pairing();
    assert!(!pc.keys.waits(code.set()) && !pc.keys.stands(code.set()));
    // The very first as well, with no bridge there to compare it with.
    let mut first = Pc::new();
    let given_up = first.keys.pair(Token("t".into()), 1);
    first.keys.cancel_pairing();
    assert_eq!(Machine::start(Locked::pair(&given_up)).unlock(&mut first), Err(Error::Replaced));
    let mut m = Machine::start(Locked::pair(&code));
    m.unlock(&mut stale).unwrap();
    stale.meet(&mut m).unwrap();
    // What it removes meanwhile isn't believed, but doesn't keep anybody from what came after.
    old.write(&says("after"));
    let gone = stale.keys.remove(&old.tail.log, &old.server[0]).unwrap();
    stale.keys.merge(&pc.keys).unwrap();
    pc.keys.merge(&stale.keys).unwrap();
    assert_eq!(m.restart(&mut pc), Err(Error::Replaced));
    for pc in [&mut pc, &mut stale] {
        old.restart(pc).unwrap();
        pc.meet(&mut old).unwrap();
        let (log, none) = (&old.tail.log, Mark::default());
        assert_eq!(pc.keys.read(log, &none, &gone), Err(Error::Forged));
        let mark = pc.keys.skip_removed(&none, &gone).unwrap();
        assert_eq!(pc.keys.read(log, &mark, &old.server[1]).unwrap().0, Read::Record(says("after")));
        assert!(pc.keys.skip_removed(&none, &old.server[0]).is_err(), "it wasn't removed");
        assert_eq!(pc.keys.skip_removed(&mark, &gone), Err(Error::Gap { expected: 2, got: 1 }));
    }
}

/// Two PCs at the same moment: one sees the new bridge, and one, that only knows its code, makes
/// other keys. Whoever was lost may have known the code, so the keys count.
#[test]
fn keys_that_were_replaced_count_also_when_a_pairing_just_finished() {
    let (mut pc, mut old) = paired();
    let code = pc.keys.pair(Token("t".into()), 1);
    let mut other = pc.clone();
    other.meet(&mut old).unwrap();
    let mine = other.keys.replace(2).unwrap();
    let mut m = Machine::start(Locked::pair(&code));
    m.unlock(&mut pc).unwrap();
    pc.meet(&mut m).unwrap();
    other.keys.merge(&pc.keys).unwrap();
    assert!(other.keys.stands(mine) && other.keys.new_keys().is_some());
    replace(&mut other, &mut old);
    assert_eq!(m.restart(&mut other), Err(Error::Replaced), "it has to be paired again");
}

#[test]
fn a_log_is_closed_where_it_was_read_to_once_another_bridge_is_paired() {
    let (mut pc, mut old) = paired();
    old.write(&says("a"));
    let mut behind = pc.clone();
    assert!(!pc.keys.should_close(&old.tail.log));
    let m = pair(&mut pc);
    assert!(pc.keys.should_close(&old.tail.log) && !pc.keys.should_close(&m.tail.log));
    behind.keys.merge(&pc.keys).unwrap();
    let (_, half) = read_with(|m, e| behind.keys.read_unclosed(&old.tail.log, m, e), &old.server[..1]).unwrap();
    behind.keys.close(End { log: old.tail.log.clone(), at: half });
    assert_eq!(read_all(&behind.keys, &old.tail.log, &old.server), Err(Error::PastEnd));
    pc.keys.close(old.tail.end());
    behind.keys.merge(&pc.keys).unwrap();
    assert_eq!(read_all(&behind.keys, &old.tail.log, &old.server).unwrap().0.len(), 2);

    // Not one that the same bridge has gone on from: it says itself where that ended.
    let (mut pc, mut m) = paired();
    let first = m.tail.log.clone();
    pc.keys.replace(1).unwrap();
    replace(&mut pc, &mut m);
    assert!(!pc.keys.should_close(&first));
    // Nor that of one that's only said hello so far, in favour of the one before.
    let new = Running::forged(&pc.keys.pair(Token("t".into()), 2));
    pc.hear(&new.hello()).unwrap();
    assert!(!pc.keys.should_close(&new.log().log));
}

#[test]
fn keys_that_dont_count_say_so() {
    let (pc, _) = paired();
    // The other PC's clock is ahead.
    let [mut a, mut b] = [pc.clone(), pc.clone()];
    let theirs = b.keys.replace(3_600_000).unwrap();
    let mine = a.keys.replace(0).unwrap();
    assert!(a.keys.stands(mine));
    a.keys.merge(&b.keys).unwrap();
    assert!(!a.keys.stands(mine) && a.keys.stands(theirs));
    let again = a.keys.replace(0).unwrap();
    assert!(a.keys.stands(again), "made after all it knows of");
    assert_eq!(a.keys.new_keys().unwrap(), { b.keys.merge(&a.keys).unwrap(); b.keys.new_keys().unwrap() });
    let code = a.keys.pair(Token("t".into()), 0);
    assert!(a.keys.stands(code.set()));
}

#[test]
fn a_command_only_goes_to_the_bridge_that_counts() {
    let (mut pc, mut old) = paired();
    let mut other = pc.clone();
    other.meet(&mut old).unwrap();
    let m = pair(&mut pc);
    other.keys.merge(&pc.keys).unwrap();
    assert_eq!(other.line.command(&other.keys, send(&m), 0), Err(Error::Away), "the old one could read it");
    let mut m = m;
    other.line = Line::new("Laptop");
    other.meet(&mut m).unwrap();
    assert!(m.take(&other.command(send(&m), 0).1).is_ok());
}

#[test]
fn a_bridge_cant_keep_its_log_open() {
    let (mut pc, mut old) = paired();
    let mark = read_all(&pc.keys, &old.tail.log, &old.server).unwrap().1;
    // While it's still believed, it says that its log ends far from here.
    let far: Mark = serde_json::from_value(json!({ "seq": u64::MAX, "last": serde_json::to_value(mark).unwrap()["last"] })).unwrap();
    let mut another = old.running().log();
    let lie = begin(Some(End { log: old.tail.log.clone(), at: far }));
    old.running().write(&mut another, &lie).unwrap();
    assert_eq!(pc.keys.begun(&another.log, &lie.event), Err(Error::Forged), "the one it's on");
    // Or that of the log it had before, which it can: until another is paired.
    let first = old.tail.log.clone();
    pc.keys.replace(0).unwrap();
    replace(&mut pc, &mut old);
    pc.keys.begun(&old.tail.log, &lie.event).unwrap();
    pair(&mut pc);
    let beyond = Entry { seq: mark.seq + 1, removed: false, blob: "AA".into() };
    assert_eq!(pc.keys.read(&first, &mark, &beyond), Err(Error::NotClosed), "what it said counts for nothing now");
    pc.keys.close(End { log: first.clone(), at: mark });
    let mut tail = tail_of(&first, mark);
    assert_eq!(pc.keys.read(&first, &mark, &beyond), Err(Error::PastEnd));
    assert!(old.running().write(&mut tail, &says("x")).is_err());
    // It can't finish what a PC began either.
    let (mut pc, mut m) = paired();
    let pcs = pc.keys.log().unwrap();
    pc.keys.replace(0).unwrap();
    replace(&mut pc, &mut m);
    assert_eq!(pc.keys.begun(&m.tail.log, &begin(Some(pcs.end())).event), Err(Error::Forged));
}

#[test]
fn what_came_before_a_bridge_was_lost_can_still_be_read() {
    let (mut pc, mut old) = paired();
    old.write(&says("overnight"));
    pair(&mut pc);
    // The PC was stopped before it had closed the old log.
    assert_eq!(read_all(&pc.keys, &old.tail.log, &old.server), Err(Error::NotClosed));
    let (read, end) = read_with(|m, e| pc.keys.read_unclosed(&old.tail.log, m, e), &old.server).unwrap();
    assert_eq!(read, [begin(None), says("overnight")]);
    pc.keys.close(End { log: old.tail.log.clone(), at: end });
    assert_eq!(read_all(&pc.keys, &old.tail.log, &old.server).unwrap().0, read);
    // That's for a bridge's. What a PC wrote has to be finished.
    let mut tail = pc.keys.log().unwrap();
    pc.keys.write(&mut tail, &says("x")).unwrap();
    assert_eq!(pc.keys.read_unclosed(&tail.log, &Mark::default(), &tail.waiting()[0]), Err(Error::NotClosed));
    assert!(pc.keys.goes_on(&tail) && pc.keys.by_pc(&tail.log) && pc.keys.finished(&tail.log).is_none());
    // Other keys: what there is of it can still be finished, and the rest goes in another.
    pair(&mut pc);
    assert!(!pc.keys.goes_on(&tail) && pc.keys.goes_on(&pc.keys.log().unwrap()));
    pc.keys.close(tail.end());
    assert_eq!(pc.keys.finished(&tail.log), Some(1));
    // One of a bridge's that's closed isn't a PC's, whatever the server says.
    assert!(!pc.keys.by_pc(&old.tail.log) && pc.keys.finished(&old.tail.log).is_none());
    assert_eq!(read_all(&pc.keys, &tail.log, tail.waiting()).unwrap().0, [says("x")]);
}

#[test]
fn a_bridge_that_keeps_stopping_while_its_pairing_doesnt_fill_up_the_keys() {
    let mut pc = Pc::new();
    let code = pc.keys.pair(Token("t".into()), 0);
    let all = (0..40).filter(|_| pc.hear(&Locked::pair(&code).words()[0]).is_ok()).count();
    assert_eq!(all, 30);
    // Another code helps.
    pair(&mut pc);
}

/// Everything at random, with a server that loses messages and puts back old copies of the keys,
/// a bridge that's stopped at any moment, clocks that are wrong, and PCs that make new keys
/// whenever they like. In the end they have to get along, everything that was written has to be
/// there, and somebody with the keys of a lost PC has to be out.
fn whatever_happens(seeds: std::ops::RangeInclusive<u64>) {
    struct Old {
        hello: FromBridge,
        log: LogId,
        server: Vec<Entry>,
        count: usize,
    }
    for seed in seeds {
        let mut dice = Dice(seed);
        let (first, mut m) = paired();
        let mut pcs = [first.clone(), first.clone(), first.clone()];
        let ahead = [0, 30, -30];
        let mut copies = vec![first.keys.clone()];
        let mut codes: Vec<Code> = vec![];
        let mut logs: Vec<Old> = vec![];
        let mut lost: Option<ChatKeys> = None;
        let mut count = 1;
        for now in 0..60 {
            let i = dice.roll(3);
            let clock = now + ahead[i];
            match dice.roll(10) {
                0 => drop(pcs[i].keys.replace(clock).unwrap()),
                1 => codes.push(pcs[i].keys.pair(Token("t".into()), clock)),
                // The server has its copy, or an older one. New keys go there before they're used.
                2 | 3 => {
                    let from = if dice.roll(4) == 0 { dice.roll(copies.len()) } else { copies.len() - 1 };
                    sync(&mut pcs[i], &mut copies, from);
                }
                4 => drop(m.restart(&mut pcs[i])),
                5 => drop(pcs[i].meet(&mut m)),
                6 => {
                    sync(&mut pcs[i], &mut copies, usize::MAX);
                    if let Some(new) = pcs[i].keys.new_keys()
                        && let Ok((_, sealed)) = pcs[i].line.command(&pcs[i].keys, Op::Replace(new), 0)
                        && m.runs()
                        && let Ok(c) = m.take(&sealed)
                        && let Op::Replace(new) = c.op
                    {
                        m.running().renew(&new).unwrap();
                        // Stopped before it was saved, now and then.
                        if dice.roll(3) > 0 {
                            let hello = m.hello();
                            m.save();
                            let ended = m.tail.end();
                            logs.push(Old { hello, log: ended.log.clone(), server: std::mem::take(&mut m.server), count });
                            m.begin_after(Some(ended));
                            count = 1;
                        } else {
                            m.stop();
                        }
                    }
                }
                // The bridge has lost its disk, and the user has a code that's still good there.
                7 if !codes.is_empty() => {
                    let code = codes.swap_remove(dice.roll(codes.len()));
                    sync(&mut pcs[i], &mut copies, usize::MAX);
                    if pcs[i].keys.stands(code.set()) {
                        logs.push(Old { hello: m.hello(), log: m.tail.log.clone(), server: std::mem::take(&mut m.server), count });
                        m = Machine::start(Locked::pair(&code));
                        m.unlock(&mut pcs[i]).unwrap_or_else(|e| panic!("seed {seed}: a code that stands is refused: {e}"));
                        pcs[i].meet(&mut m).unwrap();
                        m.begin_after(None);
                        count = 1;
                    }
                }
                8 if lost.is_none() => lost = Some(pcs[i].keys.clone()),
                _ if m.runs() => {
                    m.write(&says("x"));
                    count += 1;
                }
                _ => {}
            }
        }
        let sync_all = |pcs: &mut [Pc; 3], copies: &mut Vec<ChatKeys>| {
            for _ in 0..2 {
                pcs.iter_mut().for_each(|pc| sync(pc, copies, usize::MAX));
            }
            assert!(pcs.windows(2).all(|w| w[0].keys == w[1].keys), "seed {seed}");
        };
        sync_all(&mut pcs, &mut copies);
        // The only way to be locked out is that somebody made a later code, or later keys for the
        // bridge from before, without knowing that this one had been paired. Then it says so, and
        // pairing it again helps.
        if let Err(e) = m.restart(&mut pcs[0]) {
            assert_eq!(e, Error::Replaced, "seed {seed}");
            logs.push(Old { hello: m.hello(), log: m.tail.log.clone(), server: std::mem::take(&mut m.server), count });
            m = pair(&mut pcs[0]);
            count = 1;
        }
        // After losing a PC, the keys are replaced.
        pcs[0].meet(&mut m).unwrap();
        sync_all(&mut pcs, &mut copies);
        let id = pcs[0].keys.replace(0).unwrap();
        assert!(pcs[0].keys.stands(id));
        logs.push(Old { hello: m.hello(), log: m.tail.log.clone(), server: m.server.clone(), count });
        replace(&mut pcs[0], &mut m);
        sync_all(&mut pcs, &mut copies);
        for pc in &mut pcs {
            m.restart(pc).unwrap_or_else(|e| panic!("seed {seed}: locked out: {e}"));
            pc.meet(&mut m).unwrap_or_else(|e| panic!("seed {seed}: can't talk: {e}"));
            assert!(m.take(&pc.command(send(&m), 0).1).is_ok(), "seed {seed}");
        }
        let ends: Vec<End> = logs.iter().map(|o| End { log: o.log.clone(), at: m.tail.end().at }).collect();
        a_thief_gets_nowhere(&lost.unwrap_or(first.keys), &pcs[1].keys, &m, &ends);

        let pc = &mut pcs[2];
        logs.push(Old { hello: m.hello(), log: m.tail.log.clone(), server: m.server.clone(), count: 1 });
        for Old { hello, log, server, count } in logs.iter().rev() {
            pc.hear(hello).unwrap();
            let read = match read_all(&pc.keys, log, server) {
                // Nobody closed it when its bridge was replaced.
                Err(Error::NotClosed) => {
                    let (_, at) = read_with(|m, e| pc.keys.read_unclosed(log, m, e), server).unwrap_or_else(|e| panic!("seed {seed}: unreadable: {e}"));
                    pc.keys.close(End { log: log.clone(), at });
                    read_all(&pc.keys, log, server)
                }
                read => read,
            };
            let (read, _) = read.unwrap_or_else(|e| panic!("seed {seed}: unreadable: {e}"));
            assert_eq!(read.len(), *count, "seed {seed}");
            pc.keys.begun(log, &read[0].event).unwrap();
        }
    }
}

#[test]
fn whatever_happens_nobody_is_locked_out_and_nothing_is_lost() {
    // Side by side, as they take a while. More of them after a change: `SEEDS=4000 cargo test`.
    let each = std::env::var("SEEDS").ok().and_then(|n| n.parse::<u64>().ok()).unwrap_or(200) / 4;
    std::thread::scope(|all| {
        for n in 0..4 {
            all.spawn(move || whatever_happens(n * each + 1..=(n + 1) * each));
        }
    });
}

/// Merge with the server's copy and upload the result.
fn sync(pc: &mut Pc, copies: &mut Vec<ChatKeys>, from: usize) {
    let from = from.min(copies.len() - 1);
    pc.keys.merge(&copies[from]).unwrap();
    if pc.keys != copies[from] {
        copies.push(pc.keys.clone());
    }
}
