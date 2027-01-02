//! Messages from before the bridge was linked. WhatsApp's phone only sends recent months to a new
//! device, so a PC that was linked for long has more than the bridge. It can add them for the
//! user's other PCs: in a log of its own, which they read once it's finished.
//!
//! What's missing on the server is whatever's in no log that this PC has read. So an upload that
//! was cut off goes on by itself, and one from another PC adds only what the first didn't have.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Mutex;
use std::time::Duration;

use peetmail_bridge_protocol::file::StoredFile;
use peetmail_bridge_protocol::log::{Entry, Event, LogId, Picture, Record, Tail};
use peetmail_bridge_protocol::Error;
use peetmail_whatsapp::say;
use serde::Serialize;
use tauri::{AppHandle, Emitter};

use super::{bridged, now, odd, other, Engine, Opened, Reader, AWAY};
use crate::chat::bridge::db::{About, Named, Noted};
use crate::chat::bridge::service;
use crate::chat::kept::{Linked, DROPPED};
use crate::chat::live;
use crate::chat::provider::{AccountId, Provider};
use crate::chat::whatsapp::older::Cursor;
use crate::chat::whatsapp::parse;
use crate::error::Result;
use crate::state::AppState;

/// What there is to say of them, whenever it changes.
const EVENT: &str = "chat-bridge-older";
/// Messages written at once, and about how many characters: the server takes 4 MB in one go.
const STEP: usize = 200;
const MOST: usize = 2 * 1024 * 1024;
/// Records read at once, and stored in one go.
const PAGE: usize = 300;
/// Until it's tried again when something's in the way.
const AGAIN: Duration = Duration::from_secs(30);

/// How long the phone's history has to have been quiet: until it's over, the bridge may still get
/// what seems to be missing.
fn settled() -> Duration {
    Duration::from_secs(crate::testenv::get("PEETMAIL_CHAT_SETTLE_SECS").and_then(|s| s.parse().ok()).unwrap_or(600))
}

/// Older messages of one account.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Older {
    pub account_id: AccountId,
    /// Its phone number.
    pub name: String,
    /// What this PC has and the sync server doesn't.
    pub messages: u32,
    pub pictures: u32,
    pub state: State,
    /// How many have been added, out of how many.
    pub sent: u32,
    pub total: u32,
    /// What's in the way at the moment.
    pub trouble: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    /// Nobody has said yet whether to add them.
    Offered,
    Declined,
    Adding,
    /// The user has stopped it, and what's there so far is being finished.
    Stopping,
    /// This PC has added what it had. There can be more since.
    Done,
}

static SHOWN: Mutex<Vec<Older>> = Mutex::new(vec![]);

pub fn shown() -> Vec<Older> {
    SHOWN.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn show(app: &AppHandle, now: Vec<Older>) {
    let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    if *shown != now {
        let _ = app.emit(EVENT, &now);
        *shown = now;
    }
}

fn busy(state: &str) -> bool {
    matches!(state, "adding" | "ending")
}

/// An account came or went.
pub fn recount() {
    if let Some(engine) = now() {
        engine.inner().counted = false;
        engine.older.notify_one();
    }
}

/// The user's answer.
pub async fn act(id: AccountId, what: &str) -> Result<()> {
    let engine = now().ok_or_else(|| other(AWAY))?;
    let state = engine.state();
    let a = bridged(&state).into_iter().find(|a| service::id(a) == id && id.provider == Provider::WhatsApp).ok_or_else(|| other("This account doesn't go through your chat bridge."))?;
    let going = state.chats.upload(&a.acct)?.is_some_and(|u| busy(&u.state));
    match what {
        "add" if !going => {
            if !state.chats.durable() {
                return Err(other("PeetMail can't write to its chat database at the moment. Restart PeetMail and try again."));
            }
            let (messages, pictures) = engine.lacking(&a).await?;
            state.chats.set_upload(&a.acct, "adding", messages + pictures)?;
        }
        "decline" if !going => state.chats.set_upload(&a.acct, "declined", 0)?,
        "stop" => drop(state.chats.end_upload(&a.acct)?),
        _ => {}
    }
    engine.tell_older(false).await?;
    engine.older.notify_one();
    Ok(())
}

impl Engine {
    /// Reads what other PCs have added, and adds what this one was told to. Nothing that goes wrong
    /// with that gets in the way of what's new.
    pub(super) async fn keep_older(&self) {
        loop {
            let counted = self.inner().counted;
            tokio::select! {
                () = self.older.notified() => {}
                // The phone's history may be over by then.
                () = tokio::time::sleep(settled() / 10), if !counted => {}
            }
            while let Err(e) = self.older().await {
                let words = crate::scrub::scrub(&e.to_string());
                log::warn!(target: "bridge", "older messages: {words}");
                self.inner().older_trouble = Some(e.to_string());
                let _ = self.tell_older(false).await;
                tokio::time::sleep(AGAIN).await;
            }
        }
    }

    async fn older(&self) -> Result<()> {
        // What was deleted since has to be known first, and what's there already.
        if !self.inner().caught_up {
            return Ok(());
        }
        let state = self.state();
        for a in self.whole() {
            // It was stopped between telling the others where its log ends and noting that it had.
            let Some(up) = state.chats.upload(&a.acct)? else { continue };
            let Some(tail) = up.tail else { continue };
            if self.with(|k| k.keys.finished(&tail.log))?.is_some() {
                let over = up.state != "adding" || self.lacking(&a).await? == (0, 0);
                let bridge = self.with(|k| k.id.clone())?;
                state.chats.upload_finished(&a.acct, &bridge, &tail.log, &tail.end().at, over)?;
                self.inner().counted = false;
            }
        }
        let there = self.read_older().await?;
        for a in self.whole() {
            // An older copy of the server may have been put back.
            let has = |log: &LogId| there.get(log.as_str()).copied().unwrap_or(0);
            let begun = state.chats.upload(&a.acct)?.and_then(|u| u.tail).map(|t| (t.log.clone(), t.seq() - t.waiting().len() as u64));
            for (log, seq) in state.chats.own_logs(&a.acct)?.into_iter().chain(begun) {
                if has(&log) < seq {
                    log::warn!(target: "bridge", "the server has lost some of the older messages: adding them anew");
                    state.chats.upload_lost(&a.acct, &log)?;
                    self.inner().counted = false;
                }
            }
            self.add(&a).await?;
        }
        let counted = {
            let mut inner = self.inner();
            inner.older_trouble = None;
            inner.counted
        };
        if !counted {
            let all = self.tell_older(true).await?;
            self.inner().counted = all;
        }
        Ok(())
    }

    /// Whether the bridge has all it will get of the phone's history, and this PC has read it.
    fn ready(&self, a: &Linked) -> Result<bool> {
        let Some(head) = self.with(|k| k.status.as_ref().and_then(|s| s.logs.iter().find(|h| h.account == a.acct).cloned()))? else { return Ok(false) };
        let fetching = head.now.iter().any(|v| v["type"] == "history" && v["state"] == "fetching");
        let chats = &self.state().chats;
        let read = chats.log_place(&head.log)?.is_some_and(|p| p.mark.seq >= head.seq);
        let last = chats.history_at(&a.acct)?;
        Ok(read && !fetching && last.is_none_or(|at| crate::chat::now() - at > settled().as_millis() as i64))
    }

    /// The WhatsApp accounts that come through the bridge, and whose log can be read.
    fn whole(&self) -> Vec<Linked> {
        let state = self.state();
        let stuck: Vec<String> = self.inner().stuck.iter().cloned().collect();
        let whose: Vec<String> = stuck.iter().filter_map(|l| state.chats.log_place(&serde_json::from_value(l.clone().into()).ok()?).ok()??.acct).collect();
        bridged(&state).into_iter().filter(|a| service::of(&a.acct) == Provider::WhatsApp && !whose.contains(&a.acct)).collect()
    }

    /// Counts them. It looks at every message there is.
    async fn lacking(&self, a: &Linked) -> Result<(u32, u32)> {
        let acct = a.acct.clone();
        let n = self.blocking(move |s| s.chats.wa_lacking(&acct)).await?;
        self.inner().lacking.insert(a.acct.clone(), n);
        Ok(n)
    }

    /// Tells the windows, and with `count` counts them first. False when it's too early for that with some.
    async fn tell_older(&self, count: bool) -> Result<bool> {
        let state = self.state();
        let trouble = self.inner().older_trouble.clone();
        let (mut all, mut early) = (vec![], false);
        for a in self.whole() {
            let up = state.chats.upload(&a.acct)?;
            let doing = up.as_ref().map(|u| u.state.as_str());
            let adding = doing.is_some_and(busy);
            if !adding && !self.ready(&a)? {
                early = true;
                continue;
            }
            // While it's adding it says how far it is.
            let known = self.inner().lacking.get(&a.acct).copied();
            let (messages, pictures) = match known {
                _ if adding => (0, 0),
                Some(n) if !count => n,
                _ => self.lacking(&a).await?,
            };
            if messages + pictures == 0 && !matches!(doing, Some("adding" | "ending" | "done")) {
                continue;
            }
            all.push(Older {
                account_id: service::id(&a),
                name: parse::number(a.acct.trim_start_matches("whatsapp:")),
                messages,
                pictures,
                state: match doing {
                    Some("adding") => State::Adding,
                    Some("ending") => State::Stopping,
                    Some("done") => State::Done,
                    Some(_) => State::Declined,
                    None => State::Offered,
                },
                sent: up.as_ref().map_or(0, |u| u.sent),
                total: up.as_ref().map_or(0, |u| u.total),
                trouble: trouble.clone().filter(|_| adding),
            });
        }
        show(&self.app, all);
        Ok(!early)
    }

    // ---------- from other PCs ----------

    /// Reads the logs that PCs have finished. Returns how far the server has each, finished or not.
    pub(super) async fn read_older(&self) -> Result<HashMap<String, u64>> {
        let _one = self.reading_older.lock().await;
        let state = self.state();
        let bridge = self.with(|k| k.id.clone())?;
        let (mut there, mut failed) = (HashMap::new(), None);
        for l in self.joined.client(&state.http).logs().await?.into_iter().filter(|l| l.bridge == bridge) {
            there.insert(l.id.clone(), l.head);
            let Ok(log) = serde_json::from_value::<LogId>(l.id.into()) else { continue };
            let stuck = self.inner().stuck_pcs.contains(log.as_str());
            let Some(end) = self.with(|k| k.keys.finished(&log))?.filter(|_| !stuck) else { continue };
            if l.head < end {
                // The PC that wrote it notices as well, and adds it anew.
                log::warn!(target: "bridge", "the server has lost some of another PC's older messages");
            }
            let head = l.head.min(end);
            if state.chats.log_place(&log)?.is_none() {
                self.first(&bridge, &log).await?;
            }
            let Some(p) = state.chats.log_place(&log)?.filter(|p| !p.ignored && p.mark.seq < head) else { continue };
            // An account that this PC is linked to itself doesn't need it, until it goes over.
            let Some(a) = self.whole().into_iter().find(|a| p.acct.as_ref() == Some(&a.acct)) else { continue };
            let r = Reader { log: log.clone(), at: p.mark, held: vec![], from: p.mark.seq, asked: false, written: 0, pc: true };
            let Err(e) = self.read_one(&a, r, head).await else { continue };
            // One that's damaged mustn't keep the others waiting for ever.
            let mut inner = self.inner();
            let times = inner.failed.entry(log.as_str().into()).or_default();
            *times += 1;
            if *times >= 3 {
                inner.stuck_pcs.insert(log.as_str().into());
            }
            failed = Some(e);
        }
        failed.map_or(Ok(there), Err)
    }

    async fn read_one(&self, a: &Linked, mut r: Reader, head: u64) -> Result<()> {
        let state = self.state();
        let me = state.chats.wa_me(&a.acct)?;
        log::info!(target: "bridge", "reading older messages from another PC");
        while r.from < head {
            let page = self.joined.client(&state.http).log::<Entry>(r.log.as_str(), r.from, PAGE).await?;
            if page.entries.is_empty() {
                break;
            }
            let (mut events, mut pictures, mut noted, mut stopped) = (vec![], vec![], vec![], false);
            for entry in &page.entries {
                r.from = entry.seq;
                match self.open(&mut r, entry).await? {
                    Opened::Not { stop: false } => {}
                    Opened::Not { stop: true } => {
                        stopped = true;
                        break;
                    }
                    Opened::Removed(after) | Opened::Lost(after) => r.at = after,
                    Opened::Event(event, file, after) => {
                        r.at = after;
                        match event {
                            Event::Service(v) => {
                                noted.push(Noted { seq: entry.seq, about: service::about(Provider::WhatsApp, &v), file });
                                // One from a newer PeetMail that this one doesn't know.
                                events.extend(serde_json::from_value::<say::Event>(v));
                            }
                            Event::Picture(p) => {
                                let about = service::about_picture(Provider::WhatsApp, &p.chat, &p.message);
                                noted.push(Noted { seq: entry.seq, about, file: Some(p.file.id.clone()) });
                                pictures.push(p);
                            }
                            _ => {}
                        }
                    }
                }
            }
            let (acct, me, log, at) = (a.acct.clone(), me.clone(), r.log.clone(), r.at);
            let store = move |state: &AppState| {
                let changed = state.chats.wa_older(&acct, &me, &events)?;
                for mut p in pictures {
                    p.chat = state.chats.chat_id_now(&acct, &p.chat)?;
                    // The bridge may have it as well.
                    if state.chats.bridge_picture(&acct, &format!("{}{}/{}", parse::PICTURE, p.chat, p.message))?.is_none() {
                        state.chats.save_bridge_picture(&acct, &p.chat, &p.message, p.n, &p.file)?;
                    }
                }
                state.chats.log_read(&log, &at, &noted)?;
                let chats = state.chats.chats(&acct)?;
                Ok((changed, chats))
            };
            let (changed, chats) = self.blocking(store).await?;
            live::tell_window(&self.app, service::id(a), chats, &changed);
            self.inner().counted = false;
            if stopped {
                break;
            }
        }
        if r.at.seq < r.from {
            // Something's missing in the middle, and nobody will ever say what.
            log::warn!(target: "bridge", "another PC's older messages can't be read on");
            self.inner().stuck_pcs.insert(r.log.as_str().into());
        }
        // Some of it may be gone here.
        DROPPED.store(true, Ordering::SeqCst);
        Ok(())
    }

    // ---------- from this one ----------

    /// Adds what this PC was told to, as far as there is any.
    async fn add(&self, a: &Linked) -> Result<()> {
        let state = self.state();
        loop {
            let Some(up) = state.chats.upload(&a.acct)?.filter(|u| busy(&u.state)) else { return Ok(()) };
            let bridge = self.with(|k| k.id.clone())?;
            if up.tail.is_none() {
                // The phone was linked anew since, or there are new keys that the bridge doesn't
                // have yet: a lost PC knows the ones in use.
                if !self.ready(a)? || self.with(|k| k.keys.new_keys().is_some())? {
                    self.inner().counted = false;
                    return Ok(());
                }
                if up.sent == 0 {
                    let (messages, pictures) = self.lacking(a).await?;
                    state.chats.upload_total(&a.acct, messages + pictures)?;
                }
            }
            let mut tail = match up.tail {
                Some(t) => t,
                None => {
                    let mut t = self.with(|k| k.keys.log())?.map_err(|_| other(AWAY))?;
                    let begin = Event::Begin { service: service::name(Provider::WhatsApp).into(), account: a.acct.clone(), after: None };
                    self.write(&mut t, begin).await?;
                    if !state.chats.upload_wrote(&a.acct, &t, &[])? {
                        return Ok(());
                    }
                    t
                }
            };
            self.send(a, &bridge, &mut tail).await?;
            if tail.seq() == 1 {
                let acct = a.acct.clone();
                for who in self.blocking(move |s| s.chats.wa_lacking_people(&acct)).await? {
                    self.write(&mut tail, Event::Service(serde_json::to_value(who)?)).await?;
                }
                if !state.chats.upload_wrote(&a.acct, &tail, &[])? {
                    return Ok(());
                }
                self.send(a, &bridge, &mut tail).await?;
            }
            let all = self.add_messages(a, &bridge, &mut tail).await? && self.add_pictures(a, &bridge, &mut tail).await?;
            // Nothing more goes in with keys that somebody else may have.
            if self.keys_last(&tail)? {
                for group in state.chats.wa_groups_in(&a.acct, tail.log.as_str())? {
                    self.write(&mut tail, Event::Service(serde_json::to_value(group)?)).await?;
                    state.chats.upload_wrote(&a.acct, &tail, &[])?;
                    self.send(a, &bridge, &mut tail).await?;
                }
            }
            let end = tail.end();
            self.change(|k| k.keys.close(end)).await?;
            let over = all || state.chats.upload(&a.acct)?.is_none_or(|u| u.state != "adding");
            // What went meanwhile goes from there too.
            DROPPED.store(true, Ordering::SeqCst);
            state.chats.upload_finished(&a.acct, &bridge, &tail.log, &tail.end().at, over)?;
            self.inner().counted = false;
            if over {
                log::info!(target: "bridge", "added {} older messages and pictures for the other PCs", state.chats.upload(&a.acct)?.map_or(0, |u| u.sent));
                return Ok(());
            }
        }
    }

    /// Whether to go on with this log: nobody has stopped it, and its keys are those in use.
    fn goes_on(&self, a: &Linked, tail: &Tail) -> Result<bool> {
        Ok(self.state().chats.upload(&a.acct)?.is_some_and(|u| u.state == "adding") && self.keys_last(tail)?)
    }

    /// Whether the log's keys are in use, and no others are on their way to the bridge.
    fn keys_last(&self, tail: &Tail) -> Result<bool> {
        self.with(|k| k.keys.goes_on(tail) && k.keys.new_keys().is_none())
    }

    /// False when it was cut short.
    async fn add_messages(&self, a: &Linked, bridge: &str, tail: &mut Tail) -> Result<bool> {
        let state = self.state();
        let mut after = Cursor::default();
        loop {
            if !self.goes_on(a, tail)? {
                return Ok(false);
            }
            let (acct, from) = (a.acct.clone(), after.clone());
            let batch = self.blocking(move |s| s.chats.wa_lacking_messages(&acct, &from, STEP)).await?;
            if batch.is_empty() {
                return Ok(true);
            }
            let mut noted = vec![];
            for m in batch {
                let (chat, _, id) = &m.at;
                let about = About { of: Named::In { chat: chat.clone(), from: m.from, id: id.clone() }, itself: true };
                let event = say::Event::Past { past: Box::new(m.past), more: false };
                let file = self.write(tail, Event::Service(serde_json::to_value(event)?)).await?;
                noted.push(Noted { seq: tail.seq(), about: Some(about), file });
                after = m.at;
                if tail.waiting().iter().map(|e| e.blob.len()).sum::<usize>() > MOST {
                    break;
                }
            }
            if !state.chats.upload_wrote(&a.acct, tail, &noted)? {
                return Ok(false);
            }
            self.send(a, bridge, tail).await?;
            self.tell_older(false).await?;
        }
    }

    async fn add_pictures(&self, a: &Linked, bridge: &str, tail: &mut Tail) -> Result<bool> {
        let state = self.state();
        let mut after = String::new();
        loop {
            if !self.goes_on(a, tail)? {
                return Ok(false);
            }
            let (acct, from) = (a.acct.clone(), after.clone());
            let Some(p) = self.blocking(move |s| s.chats.wa_lacking_picture(&acct, &from)).await? else { return Ok(true) };
            let what = format!("{} {}", tail.log.as_str(), p.url);
            let begun = self.inner().putting.take().filter(|(w, _)| *w == what).map(|(_, f)| f);
            let file = begun.unwrap_or_else(|| StoredFile::new(p.data.len() as u64));
            self.inner().putting = Some((what, file.clone()));
            self.put_as(&file, &p.data, Some(&tail.log)).await?;
            let picture = Picture { chat: p.chat.clone(), message: p.message.clone(), n: 0, kind: p.kind, file: file.clone() };
            self.write(tail, Event::Picture(picture)).await?;
            let noted = Noted { seq: tail.seq(), about: service::about_picture(Provider::WhatsApp, &p.chat, &p.message), file: Some(file.id.clone()) };
            if !state.chats.upload_wrote(&a.acct, tail, &[noted])? {
                return Ok(false);
            }
            self.send(a, bridge, tail).await?;
            state.chats.save_bridge_picture(&a.acct, &p.chat, &p.message, 0, &file)?;
            after = p.url;
            self.tell_older(false).await?;
        }
    }

    /// Writes a record, and returns the file it's in if it's too long for one.
    async fn write(&self, tail: &mut Tail, event: Event) -> Result<Option<String>> {
        let at = crate::chat::now();
        let record = Record { at, event };
        let failed = |e: Error| {
            odd("writing older messages", &e);
            other("Older messages couldn't be encrypted.")
        };
        match self.with(|k| k.keys.write(tail, &record))? {
            Err(Error::TooBig) => {}
            done => return done.map(|()| None).map_err(failed),
        }
        let file = self.put(&serde_json::to_vec(&record.event)?, Some(&tail.log)).await?;
        let id = file.id.clone();
        self.with(|k| k.keys.write(tail, &Record { at, event: Event::Big(file) }))?.map_err(failed)?;
        Ok(Some(id))
    }

    /// Sends what's waiting, and notes that it's there.
    async fn send(&self, a: &Linked, bridge: &str, tail: &mut Tail) -> Result<()> {
        if tail.waiting().is_empty() {
            return Ok(());
        }
        let state = self.state();
        match self.joined.client(&state.http).append(tail.log.as_str(), bridge, tail.waiting()).await {
            Ok(()) => {}
            Err(e) if matches!(e.code(), Some("behind" | "different" | "not_yours")) => {
                log::warn!(target: "bridge", "the server has lost some of the older messages: adding them anew");
                state.chats.upload_lost(&a.acct, &tail.log)?;
                return Err(other("Your sync server was put back to an older copy. PeetMail adds these messages anew."));
            }
            Err(e) => return Err(e.into()),
        }
        self.inner().older_trouble = None;
        tail.stored(tail.seq());
        state.chats.upload_stored(&a.acct, tail)
    }
}
