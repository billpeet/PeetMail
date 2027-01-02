//! What the tests with PCs and a bridge share.

use std::cell::{RefCell, RefMut};

use crate::bridge::{Locked, Running};
use crate::chat_keys::ChatKeys;
use crate::keys::Token;
use crate::line::{Heard, Line};
use crate::log::{End, Entry, Event, LogId, Mark, Read, Record, Tail};
use crate::say::{Command, FromBridge, Op, Said, Status, ToBridge};
use crate::{PROTOCOL, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;

/// As it arrives at the other end.
pub fn sent<T: Serialize + DeserializeOwned>(x: &T) -> T {
    serde_json::from_str(&serde_json::to_string(x).unwrap()).unwrap()
}

pub struct Pc {
    pub keys: ChatKeys,
    pub line: Line,
}

/// Another PC with the same keys. It has a line of its own.
impl Clone for Pc {
    fn clone(&self) -> Self {
        Self { keys: self.keys.clone(), line: Line::new("Desk") }
    }
}

impl Pc {
    pub fn new() -> Self {
        Self { keys: ChatKeys::new("b1"), line: Line::new("Desk") }
    }

    pub fn hear(&mut self, word: &FromBridge) -> Result<Heard> {
        self.line.hear(&mut self.keys, &sent(word), 0)
    }

    pub fn meet(&mut self, m: &mut Machine) -> Result<()> {
        self.meet_at(m, 0, 0)
    }

    /// Connects, when it's `here` on this PC and `there` at the bridge.
    pub fn meet_at(&mut self, m: &mut Machine, here: i64, there: i64) -> Result<()> {
        if !m.runs() {
            return Ok(());
        }
        for word in m.answer_at(&self.line.ask(), there) {
            self.line.hear(&mut self.keys, &word, here)?;
        }
        Ok(())
    }

    pub fn command(&mut self, op: Op, now: i64) -> (String, ToBridge) {
        self.line.command(&self.keys, op, now).unwrap()
    }
}

/// The machine the bridge runs on, and what the server has of its log.
pub struct Machine {
    pub disk: Option<Vec<u8>>,
    pub locked: Option<Locked>,
    run: RefCell<Option<Running>>,
    pub tail: Tail,
    pub server: Vec<Entry>,
    /// Where the log before this one ended.
    pub ended: Mark,
}

impl Machine {
    pub fn start(locked: Locked) -> Self {
        let none = tail_of(&serde_json::from_value(json!("")).unwrap(), Mark::default());
        Self { disk: None, locked: Some(locked), run: RefCell::new(None), tail: none, server: vec![], ended: Mark::default() }
    }

    pub fn running(&self) -> RefMut<'_, Running> {
        RefMut::map(self.run.borrow_mut(), |r| r.as_mut().expect("it's running"))
    }

    pub fn runs(&self) -> bool {
        self.run.borrow().is_some()
    }

    pub fn stop(&mut self) {
        self.run.replace(None);
    }

    /// A PC answers that it's locked. Then it's saved, before anything else.
    pub fn unlock(&mut self, pc: &mut Pc) -> Result<()> {
        let locked = self.locked.as_mut().expect("it's locked");
        for word in locked.words() {
            if let Heard::Locked(ToBridge::Unlock(blob)) = pc.hear(&word)? {
                self.run.replace(Some(locked.open(&blob)?));
            }
        }
        self.save();
        Ok(())
    }

    pub fn save(&mut self) {
        let saved = self.running().save();
        self.disk = Some(saved);
    }

    /// What the server keeps with its logs.
    pub fn hello(&self) -> FromBridge {
        let [hello, _] = Locked::load(self.disk.as_ref().unwrap()).unwrap().words();
        hello
    }

    /// Starts again with what's on the disk. It stays locked when the PC doesn't know it.
    pub fn restart(&mut self, pc: &mut Pc) -> Result<()> {
        self.stop();
        self.locked = Some(Locked::load(self.disk.as_ref().unwrap())?);
        self.unlock(pc)
    }

    pub fn take(&self, command: &ToBridge) -> Result<Command> {
        self.running().take(command, 0)
    }

    pub fn answer(&self, ask: &ToBridge) -> Vec<FromBridge> {
        self.answer_at(ask, 0)
    }

    pub fn answer_at(&self, ask: &ToBridge, now: i64) -> Vec<FromBridge> {
        let ToBridge::Ask(asked) = ask else { panic!("not a question") };
        let status = Status { protocol: PROTOCOL, version: "1".into(), unlocked_by: None, logs: vec![] };
        let hello = self.running().hello();
        vec![hello, self.running().say(Said::Status(status), Some(asked), now).unwrap()]
    }

    /// Writes a record, and the server has it.
    pub fn write(&mut self, record: &Record) {
        let mut tail = self.tail.clone();
        self.running().write(&mut tail, record).unwrap();
        self.server.extend(tail.waiting().iter().cloned());
        tail.stored(tail.seq());
        self.tail = tail;
    }

    /// Starts a log that goes on after another.
    pub fn begin_after(&mut self, after: Option<End>) {
        let tail = self.running().log();
        self.tail = tail;
        self.server.clear();
        self.write(&begin(after));
    }
}

/// The writer's end of a log, somewhere else than where it is.
pub fn tail_of(log: &LogId, at: Mark) -> Tail {
    serde_json::from_value(json!({ "log": log, "at": at, "waiting": [] })).unwrap()
}

pub fn record(event: Event) -> Record {
    Record { at: 1_800_000_000_000, event }
}

pub fn says(text: &str) -> Record {
    record(Event::Service(json!({ "type": "message", "message": { "chat": "a@signal", "text": text } })))
}

pub fn begin(after: Option<End>) -> Record {
    record(Event::Begin { service: "signal".into(), account: "signal:me".into(), after })
}

pub fn send(m: &Machine) -> Op {
    Op::Service { log: m.tail.log.clone(), op: "send".into(), what: json!({ "text": "hi" }) }
}

/// Pairs a bridge from nothing to where a PC has heard how it is, and starts a log.
pub fn pair(pc: &mut Pc) -> Machine {
    let code = pc.keys.pair(Token("token".into()), 0);
    let mut m = Machine::start(Locked::pair(&code.to_string().parse().unwrap()));
    m.unlock(pc).unwrap();
    pc.meet(&mut m).unwrap();
    m.begin_after(None);
    m
}

pub fn paired() -> (Pc, Machine) {
    let mut pc = Pc::new();
    let m = pair(&mut pc);
    (pc, m)
}

/// The bridge goes over to the newest keys, with everything that belongs to it.
pub fn replace(pc: &mut Pc, m: &mut Machine) {
    let (_, sealed) = pc.command(Op::Replace(pc.keys.new_keys().unwrap()), 0);
    let Op::Replace(new) = m.running().take(&sent(&sealed), 0).unwrap().op else { panic!() };
    m.running().renew(&new).unwrap();
    m.save();
    pc.meet(m).unwrap();
    let end = m.tail.end();
    m.ended = end.at;
    let begun = begin(Some(end));
    m.begin_after(begun_after(&begun));
    pc.keys.begun(&m.tail.log, &begun.event).unwrap();
}

fn begun_after(r: &Record) -> Option<End> {
    let Event::Begin { after, .. } = &r.event else { return None };
    after.clone()
}

/// Everything that's in a log, without what was removed.
pub fn read_all(keys: &ChatKeys, log: &LogId, server: &[Entry]) -> Result<(Vec<Record>, Mark)> {
    read_with(|mark, entry| keys.read(log, mark, entry), server)
}

pub fn read_with(read: impl Fn(&Mark, &Entry) -> Result<(Read, Mark)>, server: &[Entry]) -> Result<(Vec<Record>, Mark)> {
    let (mut all, mut mark) = (vec![], Mark::default());
    for entry in server {
        let (read, after) = read(&mark, &sent(entry))?;
        mark = after;
        if let Read::Record(r) = read {
            all.push(r);
        }
    }
    Ok((all, mark))
}

/// Numbers that look random and are the same each time.
pub struct Dice(pub u64);

impl Dice {
    pub fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % sides as u64) as usize
    }
}
