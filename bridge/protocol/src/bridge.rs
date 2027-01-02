//! The bridge's side. It starts out `Locked`, and a PC makes it `Running`.
//!
//! All it has to remember is in one file (`Running::save`), to be replaced in one go: what it
//! needs to ask for the unlock key as it is, and the rest encrypted with that key. One file, so
//! that there's no moment at which one half is newer than the other.

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::envelope::{self, Place};
use crate::keys::{BoxSecret, Key, KeyId, SignPublic, SignSecret, Token, decode, encode};
use crate::log::{Record, Tail};
use crate::say::{self, BridgePublic, Code, Command, FromBridge, Hello, NewKeys, Notice, PcsPublic, Said, Saying, ToBridge, Unlock};
use crate::{Error, PROTOCOL, Result, json};

const START: &str = "peetmail-bridge-";
/// No command holds for longer than this, so the bridge needn't remember them for ever.
const MOST_MS: i64 = 10 * 60_000;

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{START}{}", encode(&json::write(self)))
    }
}

impl FromStr for Code {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        json::read(&decode(text.trim().strip_prefix(START).ok_or(Error::Garbled)?)?)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Secrets {
    record: SignSecret,
    pcs: PcsPublic,
    /// For its other files. The newest first: each set of keys brings another.
    files: Vec<Key>,
}

/// Not encrypted. Whoever has it can ask to be unlocked, if they can get at the server as the
/// bridge does.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Boot {
    bridge: String,
    key: SignSecret,
    /// Who may unlock it.
    command: SignPublic,
    hello: Hello,
    token: Option<Token>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    boot: Boot,
    /// The id of the unlock key.
    needs: KeyId,
    secrets: String,
}

enum Rest {
    /// Just made, and not saved anywhere.
    New(Box<Secrets>),
    Saved { needs: KeyId, secrets: String },
}

fn secrets(bridge: &str) -> Place {
    Place::new("bridge secrets").and(bridge.as_bytes())
}

/// The bridge's half of a new set.
fn answer(code: &Code, token: Option<Token>, mut files: Vec<Key>) -> (Boot, Secrets) {
    let (record, boot) = (SignSecret::generate(), SignSecret::generate());
    let keys = BridgePublic { record: record.public(), boot: boot.public() };
    let hello = Hello::new(&code.bridge, code.set(), keys, &code.secret);
    files.insert(0, Key::generate());
    (Boot { bridge: code.bridge.clone(), key: boot, command: code.pcs.command, hello, token }, Secrets { record, pcs: code.pcs, files })
}

/// A bridge that has started. It makes a key pair in memory for as long as it runs, so what the
/// PCs send it is of no use to whoever gets at its disk later.
pub struct Locked {
    boot: Boot,
    rest: Rest,
    session: BoxSecret,
    open: bool,
}

impl Locked {
    /// A bridge without a file, with the code the user gave it. If it's stopped before it's
    /// unlocked and saved, it does this again.
    pub fn pair(code: &Code) -> Self {
        let (boot, new) = answer(code, code.token.clone(), vec![]);
        Self { boot, rest: Rest::New(Box::new(new)), session: BoxSecret::generate(), open: false }
    }

    /// `saved` is what `Running::save` made.
    pub fn load(saved: &[u8]) -> Result<Self> {
        Self::with(saved, BoxSecret::generate())
    }

    pub(crate) fn with(saved: &[u8], session: BoxSecret) -> Result<Self> {
        let Saved { boot, needs, secrets } = json::read(saved)?;
        Ok(Self { boot, rest: Rest::Saved { needs, secrets }, session, open: false })
    }

    /// What gets it in at the server.
    pub fn token(&self) -> Option<&Token> {
        self.boot.token.as_ref()
    }

    /// What it says when it starts and whenever it's asked.
    pub fn words(&self) -> [FromBridge; 2] {
        let needs = match &self.rest {
            Rest::New(_) => None,
            Rest::Saved { needs, .. } => Some(*needs),
        };
        let session = self.session.public();
        let signature = encode(&self.boot.key.sign(say::locked(&self.boot.bridge, &session, needs, PROTOCOL).bytes()));
        [FromBridge::Hello(self.boot.hello.clone()), FromBridge::Locked(Notice { by: self.boot.key.public().id(), session, needs, protocol: PROTOCOL, signature })]
    }

    /// Takes a PC's answer. After an error, go on waiting for another. `save` it before it says
    /// or does anything. It opens once: a second answer is `Again`.
    pub fn open(&mut self, unlock: &str) -> Result<Running> {
        if self.open {
            return Err(Error::Again);
        }
        let session = self.session.public();
        let text = envelope::open(&say::unlock(&self.boot.bridge, &session), &self.session, &self.boot.command, unlock)?;
        let Unlock { key, by } = json::read(&text)?;
        let secrets = match &self.rest {
            Rest::New(new) => (**new).clone(),
            Rest::Saved { needs, .. } if *needs != key.id() => return Err(Error::UnknownKey),
            Rest::Saved { secrets: blob, .. } => json::read(&envelope::unlock(&secrets(&self.boot.bridge), &key, &decode(blob)?)?)?,
        };
        self.open = true;
        Ok(Running { boot: self.boot.clone(), secrets, unlock: key, unlocked_by: by, session: self.session.clone(), n: 0, had: HashMap::new() })
    }
}

/// A bridge that's unlocked.
///
/// `now` is the same everywhere: milliseconds since it started, from a clock that nobody can
/// put forward or back, and that goes on while the machine sleeps (Linux: `CLOCK_BOOTTIME`).
#[derive(Clone)]
pub struct Running {
    boot: Boot,
    secrets: Secrets,
    unlock: Key,
    unlocked_by: String,
    session: BoxSecret,
    n: u64,
    /// The commands it has had, until they're over. Not saved: after a restart nobody can play
    /// them again, as they were for another session.
    had: HashMap<String, i64>,
}

impl Running {
    /// Everything it has to remember. Put it where the last one was in one go.
    pub fn save(&self) -> Vec<u8> {
        let secrets = encode(&envelope::lock(&secrets(&self.boot.bridge), &self.unlock, &json::write(&self.secrets)));
        json::write(&Saved { boot: self.boot.clone(), needs: self.unlock.id(), secrets }).to_vec()
    }

    /// What somebody does who has a code, and asks nobody.
    #[cfg(test)]
    pub(crate) fn forged(code: &Code) -> Self {
        let (boot, secrets) = answer(code, None, vec![]);
        Self { boot, secrets, unlock: Key::generate(), unlocked_by: String::new(), session: BoxSecret::generate(), n: 0, had: HashMap::new() }
    }

    #[cfg(test)]
    pub(crate) fn session(&self) -> &BoxSecret {
        &self.session
    }

    pub fn token(&self) -> Option<&Token> {
        self.boot.token.as_ref()
    }

    /// `save` it before using the new one.
    pub fn set_token(&mut self, token: Token) {
        self.boot.token = Some(token);
    }

    /// For `Status`: what the PC that unlocked it is called.
    pub fn unlocked_by(&self) -> &str {
        &self.unlocked_by
    }

    /// Encrypts another of its files. `name` is part of it, so they can't be swapped.
    pub fn lock_file(&self, name: &str, data: &[u8]) -> Vec<u8> {
        envelope::lock(&self.file(name), &self.secrets.files[0], data)
    }

    pub fn unlock_file(&self, name: &str, blob: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        let all = self.secrets.files.iter().map(|k| envelope::unlock(&self.file(name), k, blob));
        all.reduce(|a, b| a.or(b)).unwrap_or(Err(Error::UnknownKey))
    }

    /// Lets go of the keys to files from before the last `renew`, once all have been locked again.
    pub fn forget_old_files(&mut self) {
        self.secrets.files.truncate(1);
    }

    fn file(&self, name: &str) -> Place {
        Place::new("bridge file").and(self.boot.bridge.as_bytes()).and(name.as_bytes())
    }

    /// Starts a log. Its first record has to be `Event::Begin`. When the server has lost that, it
    /// has to be written again after the `Event::Missing`, or nobody knows where the log before
    /// it ended.
    pub fn log(&self) -> Tail {
        Tail::new(&self.secrets.record.public())
    }

    /// Whether it may go on with this log. When the keys have been replaced since, it has to begin
    /// another.
    pub fn goes_on(&self, tail: &Tail) -> bool {
        tail.log.by().is_ok_and(|by| by == self.secrets.record.public().id())
    }

    /// Adds to a log it started with the keys it has now. See `Tail` for what to do next.
    pub fn write(&self, tail: &mut Tail, record: &Record) -> Result<()> {
        if !self.goes_on(tail) {
            return Err(Error::Replaced);
        }
        tail.write(record, &self.secrets.pcs.log, &self.secrets.record)
    }

    /// `asked` is what came with `ToBridge::Ask`, which a status answers.
    pub fn say(&mut self, said: Said, asked: Option<&str>, now: i64) -> Result<FromBridge> {
        self.n += 1;
        let saying = Saying { session: self.session.public(), n: self.n, now, asked: asked.map(Into::into), said };
        envelope::seal(&say::said(&self.boot.bridge), &self.secrets.pcs.log, &self.secrets.record, &json::write(&saying)).map(FromBridge::Said)
    }

    /// Goes before a status: a PC that has never heard of this bridge's keys learns them by it.
    pub fn hello(&self) -> FromBridge {
        FromBridge::Hello(self.boot.hello.clone())
    }

    /// A command to carry out.
    pub fn take(&mut self, command: &ToBridge, now: i64) -> Result<Command> {
        let ToBridge::Command(blob) = command else { return Err(Error::Garbled) };
        let c: Command = json::read(&envelope::open(&say::command(&self.boot.bridge), &self.session, &self.secrets.pcs.command, blob)?)?;
        // One that holds too long is as wrong as one that's over.
        if !c.holds(now) || c.until > now.saturating_add(MOST_MS) {
            return Err(Error::Late);
        }
        self.had.retain(|_, until| *until >= now);
        match self.had.insert(c.id.clone(), c.until) {
            Some(_) => Err(Error::Again),
            None => Ok(c),
        }
    }

    /// Goes over to another set of keys, all its own included. Then, in this order: `save` it,
    /// say `hello` and a status, and go on in a new log for every account, which begins with the
    /// `end` of the one before. If it stops before it's saved, nothing has happened.
    pub fn renew(&mut self, new: &NewKeys) -> Result<()> {
        if new.code.bridge != self.boot.bridge {
            return Err(Error::Forged);
        }
        (self.boot, self.secrets) = answer(&new.code, self.boot.token.clone(), self.secrets.files.clone());
        self.unlock = new.unlock.clone();
        Ok(())
    }
}
