//! What agents ask you to send (docs/AGENT-ACCESS.md, Approvals). You see the whole message on a
//! card and decide there, and what the card showed is what goes. Nothing on the socket can
//! approve: only the main window's commands at the end of this file can.
//!
//! Requests are kept in memory. When PeetMail quits they're gone, and a draft is still a draft.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use peetmail_cli::ids::Gate;
use peetmail_cli::{Code, Failure, Requested, Send};
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, WebviewWindow};
use tokio::sync::watch;
use tokio::time::Instant;

use super::access::{not_found, Access};
use super::{drafts, text, Answered};
use crate::context::Core;
use crate::db;
use crate::draft_sync::addresses;
use crate::drafts::{DraftDoc, DraftRow};
use crate::error::{AppError, Result};
use crate::notify::Toast;
use crate::ops::compose::{self, SendInput, SendOutcome};
use crate::outbox::{Approved, DraftKind};

/// What's waiting has changed.
pub const EVENT: &str = "agent-requests";

/// Waiting at once. More than that nobody reads.
const MOST: usize = 10;
/// Those that were decided are kept for the agent to ask about, this many.
const KEPT: usize = 200;
/// How long an agent waits for an answer at a time.
const WAIT: Duration = if cfg!(test) { Duration::from_millis(300) } else { peetmail_cli::WAIT };
/// How often it's looked at meanwhile whether the draft and the account are still there.
const LOOK: Duration = if cfg!(test) { Duration::from_millis(50) } else { Duration::from_secs(2) };
/// How long the original and its files may take for the card.
const FETCH: Duration = Duration::from_secs(25);

#[derive(Debug, Clone, PartialEq)]
enum State {
    Waiting,
    /// Queued in the outbox, as this row.
    Approved(i64, Went),
    Declined,
    /// You're finishing it yourself, or have sent it.
    TakenOver,
    /// By the agent, or because it couldn't go any more: why.
    Withdrawn(&'static str),
}

/// What came of a message that was approved.
#[derive(Debug, Clone, PartialEq)]
pub enum Went {
    Waiting,
    Sent,
    /// It's back in Drafts.
    Failed(String),
    TakenBack,
}

#[derive(Debug)]
struct Entry {
    id: String,
    account: i64,
    draft: i64,
    asked_at: String,
    state: State,
    /// What the card showed last, which is what can be approved.
    shown: Option<Shown>,
}

#[derive(Debug, Clone)]
struct Shown {
    token: String,
    /// The draft as it was saved then.
    saved: String,
    doc: DraftDoc,
    approved: Approved,
}

/// Lock order: this before the database, and never the other way round.
pub struct Requests {
    all: Mutex<Vec<Entry>>,
    changed: watch::Sender<()>,
}

impl Default for Requests {
    fn default() -> Self {
        Self { all: Mutex::default(), changed: watch::Sender::new(()) }
    }
}

impl Requests {
    fn lock(&self) -> MutexGuard<'_, Vec<Entry>> {
        self.all.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The account a request is for, if there's one by this id. Only for `Access::request`.
    pub fn account(&self, id: &str, _: &impl Gate) -> Option<i64> {
        self.lock().iter().find(|e| e.id == id).map(|e| e.account)
    }

    /// What became of outbox row `row`, if an agent asked for it.
    pub fn went(&self, core: &Core, row: i64, how: Went) {
        let mut changed = false;
        for e in self.lock().iter_mut() {
            if let State::Approved(r, went) = &mut e.state
                && *r == row
            {
                *went = how.clone();
                changed = true;
            }
        }
        if changed {
            tell(core);
        }
    }
}

/// Wakes the agents that wait, and the window.
fn tell(core: &Core) {
    core.state().requests.changed.send_replace(());
    let _ = core.emit(EVENT, ());
}

/// Short enough to read out, without the letters and digits that look alike, and not to be guessed.
fn new_id(all: &[Entry]) -> String {
    const LETTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    loop {
        let mut bytes = [0u8; 6];
        getrandom::fill(&mut bytes).expect("OS RNG unavailable");
        let id: String = bytes.iter().map(|b| char::from(LETTERS[usize::from(b % 32)])).collect();
        if all.iter().all(|e| e.id != id) {
            return id;
        }
    }
}

/// Withdraws what can't be sent any more: its account isn't ticked now, or its draft is gone. And
/// lets go of what you sent yourself.
pub fn settle(core: &Core) {
    if let Err(e) = look(core) {
        log::warn!("agents: looking over what waits to be sent: {e}");
    }
}

fn look(core: &Core) -> Result<()> {
    let state = core.state();
    let mut all = state.requests.lock();
    if !all.iter().any(|e| e.state == State::Waiting) {
        return Ok(());
    }
    let access = Access::load(state)?;
    let mut changed = false;
    for e in all.iter_mut().filter(|e| e.state == State::Waiting) {
        let now = if !access.as_ref().is_some_and(|a| a.changes().is_ok() && a.allows_mail(e.account)) {
            Some(State::Withdrawn("Agents may not send from that account any more."))
        } else {
            match state.db.with(|c| crate::drafts::get(c, e.draft))? {
                None => Some(State::Withdrawn("Its draft is gone.")),
                Some(d) if d.account_id != e.account => Some(State::Withdrawn("Its draft was moved to another account.")),
                Some(d) if d.hidden => Some(State::TakenOver),
                Some(_) => None,
            }
        };
        if let Some(now) = now {
            e.state = now;
            changed = true;
        }
    }
    drop(all);
    if changed {
        tell(core);
    }
    Ok(())
}

// ---------- for agents ----------

/// Asks the user, and waits a while for the answer.
pub async fn send(core: &Core, access: &Access, r: &Send) -> Answered {
    look(core)?;
    let state = core.state();
    let (id, asked) = {
        let mut all = state.requests.lock();
        let row = state.db.with(|c| Ok(access.still(c).and_then(|()| drafts::as_seen(state, c, access, &r.draft, r.version)).and_then(|row| can_go(c, &row).map(|()| row))))??;
        // One request for a draft: a second agent waits for the same answer.
        if let Some(e) = all.iter().find(|e| e.draft == row.id && e.state == State::Waiting) {
            (e.id.clone(), None)
        } else {
            if all.iter().filter(|e| e.state == State::Waiting).count() >= MOST {
                return Err(Failure::new(Code::Failed, format!("{MOST} messages are waiting for the user already. Ask them to look at those in PeetMail first.")));
            }
            let id = new_id(&all);
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            all.push(Entry { id: id.clone(), account: row.account_id, draft: row.id, asked_at: now, state: State::Waiting, shown: None });
            while all.len() > KEPT {
                let Some(oldest) = all.iter().position(|e| e.state != State::Waiting) else { break };
                all.remove(oldest);
            }
            (id, Some(row.doc))
        }
    };
    if let Some(doc) = asked {
        tell(core);
        // It can't show all of the message, so it has no button to approve it. Clicking it opens
        // PeetMail, where a bar says it's waiting.
        let to = addresses(&format!("{},{},{}", doc.to, doc.cc, doc.bcc)).join(", ");
        let subject = if doc.subject.trim().is_empty() { "(no subject)" } else { doc.subject.trim() };
        core.notify(vec![Toast { title: "An agent asks you to send an email".into(), body: format!("To {to}\n{subject}"), open: None, join: false, always: false }]);
    }
    answer_when_decided(core, &id).await
}

/// Whether a draft can be approved at all. Said to the agent now, and not to the user later.
fn can_go(c: &Connection, row: &DraftRow) -> std::result::Result<(), Failure> {
    let doc = &row.doc;
    let all = addresses(&format!("{},{},{}", doc.to, doc.cc, doc.bcc));
    if all.is_empty() {
        // A reply too: Outlook and Gmail would pick somebody themselves.
        return Err(Failure::new(Code::Usage, "That draft doesn't go to anybody yet. Say who with `draft-edit --to`."));
    }
    if let Some(bad) = all.iter().find(|a| !a.contains('@')) {
        return Err(Failure::new(Code::Usage, format!("\"{bad}\" isn't an email address. Put it right with `draft-edit`.")));
    }
    if row.has_more_there() {
        return Err(Failure::new(Code::Failed, "That draft has something attached in Outlook that PeetMail can't show. Ask the user to send it themselves."));
    }
    if doc.kind != DraftKind::New && original_of(c, row)?.is_none() {
        return Err(Failure::new(Code::Failed, "The message that draft answers isn't here any more. Write a new one, or ask the user to send it themselves."));
    }
    Ok(())
}

/// The message a reply or a forward is about.
fn original_of(c: &Connection, row: &DraftRow) -> Result<Option<i64>> {
    let Some(id) = row.doc.reference_message_id else { return Ok(None) };
    Ok(db::answered_message(c, row.account_id, id, row.doc.conversation_id.as_deref())?.map(|_| id))
}

pub async fn wait(core: &Core, access: &Access, r: &Requested) -> Answered {
    let id = access.request(core.state(), &r.request)?;
    answer_when_decided(core, &id).await
}

pub fn about(core: &Core, access: &Access, r: &Requested) -> Answered {
    let id = access.request(core.state(), &r.request)?;
    look(core)?;
    answer(core, &id)
}

pub fn withdraw(core: &Core, access: &Access, r: &Requested) -> Answered {
    let id = access.request(core.state(), &r.request)?;
    look(core)?;
    decide(core, &id, State::Withdrawn("An agent withdrew it."));
    answer(core, &id)
}

/// Waits until it's decided, or for as long as an agent's shell would.
async fn answer_when_decided(core: &Core, id: &str) -> Answered {
    let until = Instant::now() + WAIT;
    let mut changed = core.state().requests.changed.subscribe();
    loop {
        changed.mark_unchanged();
        look(core)?;
        let waiting = core.state().requests.lock().iter().any(|e| e.id == id && e.state == State::Waiting);
        let left = until.saturating_duration_since(Instant::now());
        if !waiting || left.is_zero() {
            return answer(core, id);
        }
        let _ = tokio::time::timeout(left.min(LOOK), changed.changed()).await;
    }
}

/// Where a request is at. It says nothing about an account that isn't ticked any more, except to
/// the one who was waiting: that it was withdrawn.
fn answer(core: &Core, id: &str) -> Answered {
    let state = core.state();
    let allowed = Access::load(state)?;
    let all = state.requests.lock();
    let Some(e) = all.iter().find(|e| e.id == id) else { return Err(not_found("request")) };
    let allowed = allowed.is_some_and(|a| a.allows_mail(e.account));
    if !allowed && !matches!(e.state, State::Withdrawn(_)) {
        return Err(not_found("request"));
    }
    let mut out = json!({ "request": e.id });
    if allowed {
        out["draft"] = format!("draft:{}", e.draft).into();
    }
    out["state"] = match &e.state {
        State::Waiting => "waiting",
        State::Approved(..) => "approved",
        State::Declined => "declined",
        State::TakenOver => "taken_over",
        State::Withdrawn(_) => "withdrawn",
    }
    .into();
    match &e.state {
        State::Withdrawn(why) => out["why"] = (*why).into(),
        State::Approved(row, went) => {
            out["delivery"] = match went {
                Went::Waiting => "waiting",
                Went::Sent => "sent",
                Went::Failed(_) => "failed",
                Went::TakenBack => "taken_back",
            }
            .into();
            if let Went::Failed(why) = went {
                out["problem"] = why.as_str().into();
            }
            if *went == Went::Waiting {
                out["goesAt"] = state.db.with(|c| goes_at(c, *row))?.into();
            }
        }
        _ => {}
    }
    Ok(out)
}

fn goes_at(c: &Connection, row: i64) -> Result<Option<String>> {
    Ok(c.query_row("SELECT not_before FROM outbox WHERE id = ?1", [row], |r| r.get(0)).optional()?)
}

/// Decides a request, if nobody has. Whether it did.
fn decide(core: &Core, id: &str, how: State) -> bool {
    let decided = {
        let mut all = core.state().requests.lock();
        let found = all.iter_mut().find(|e| e.id == id && e.state == State::Waiting);
        found.map(|e| e.state = how).is_some()
    };
    if decided {
        tell(core);
    }
    decided
}

// ---------- for the window ----------

/// One that waits, for the bar.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Waiting {
    id: String,
    to: Vec<String>,
    subject: String,
}

/// All of a message, as it would go.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    id: String,
    draft: i64,
    kind: DraftKind,
    asked_at: String,
    /// The address it's from.
    account: String,
    shared: bool,
    to: Vec<Recipient>,
    cc: Vec<Recipient>,
    bcc: Vec<Recipient>,
    subject: String,
    text: String,
    /// It has text that doesn't show.
    hidden: bool,
    /// It has a rule for hiding things that isn't understood here.
    unsure: bool,
    files: Vec<File>,
    /// Remind me then if nobody has replied.
    remind_at: Option<String>,
    original: Option<Original>,
    /// Why it can't be approved from here.
    problem: Option<String>,
    /// Stands for all of this. Approving says which one was seen.
    token: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Recipient {
    address: String,
    /// Nothing sent to them is on this PC.
    never_written: bool,
    /// A reply, and they aren't on the message it answers.
    added: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct File {
    name: String,
    size: i64,
    /// It's in the text.
    picture: bool,
    /// It comes along from the message that's forwarded.
    forwarded: bool,
}

/// The message it answers or forwards. All of it goes along.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Original {
    from: String,
    at: String,
    to: Vec<String>,
    subject: String,
    text: String,
    hidden: bool,
    unsure: bool,
}

pub fn list(core: &Core) -> Result<Vec<Waiting>> {
    look(core)?;
    let state = core.state();
    let all = state.requests.lock();
    let mut out = Vec::new();
    for e in all.iter().filter(|e| e.state == State::Waiting) {
        let Some(row) = state.db.with(|c| crate::drafts::get(c, e.draft))? else { continue };
        out.push(Waiting { id: e.id.clone(), to: addresses(&format!("{},{},{}", row.doc.to, row.doc.cc, row.doc.bcc)), subject: row.doc.subject });
    }
    Ok(out)
}

/// A digest of something that was shown.
fn digest(of: &Value) -> String {
    Sha256::digest(of.to_string().as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// The draft as it's saved, to see later whether it's still that.
fn saved(row: &DraftRow) -> Result<String> {
    Ok(digest(&json!([row.account_id, row.doc])))
}

/// What the message says now. None: it isn't waiting any more.
pub async fn card(core: &Core, id: &str) -> Result<Option<Card>> {
    look(core)?;
    let state = core.state();
    let found = state.requests.lock().iter().find(|e| e.id == id && e.state == State::Waiting).map(|e| (e.draft, e.asked_at.clone()));
    let Some((draft, asked_at)) = found else { return Ok(None) };
    let Some(row) = state.db.with(|c| crate::drafts::get(c, draft))? else { return Ok(None) };
    let (account, about) = state.db.with(|c| {
        let account = db::list_accounts(c)?.into_iter().find(|a| a.id == row.account_id).ok_or_else(|| AppError::Other("That account isn't here any more.".into()))?;
        let about = original_of(c, &row)?.map(|id| envelope(c, id)).transpose()?;
        Ok((account, about))
    })?;
    let saved = saved(&row)?;
    let mut doc = row.doc.clone();
    let mut problem = state.db.with(|c| Ok(can_go(c, &row)))?.err().map(|e| e.message);
    if drafts::is_open(state, row.id) {
        problem = Some("You have this draft open. Close it there first, or send it from there.".into());
    }

    let forward = doc.kind == DraftKind::Forward;
    let (mut original, mut along) = (None, Vec::new());
    if let Some(about) = &about {
        let fetched = tokio::time::timeout(FETCH, async {
            let html = crate::mail::message_body(state, about.id).await?;
            let files = if forward { crate::mail::forwarded_files(state, about.id).await? } else { vec![] };
            Ok::<_, AppError>((html, files))
        });
        match fetched.await.unwrap_or_else(|_| Err(AppError::Other("it took too long".into()))) {
            Ok((html, files)) => {
                let t = read(html, false).await?;
                original = Some(Original { text: t.text, hidden: t.hidden, unsure: t.unsure, ..about.shown() });
                along = files.into_iter().filter(|(f, inline)| *inline || !doc.dropped_attachments.contains(&f.name)).collect();
            }
            Err(e) => {
                original = Some(about.shown());
                problem = Some(format!("The message that goes along with it couldn't be fetched, so it can't be shown or sent yet: {e}"));
            }
        }
        // Left empty, Outlook and Gmail would make one up.
        if doc.subject.trim().is_empty() {
            doc.subject = crate::gmail_send::subject_for(doc.kind, "", &about.subject);
        }
    }

    let t = if doc.html.is_empty() { text::Text { text: doc.body.clone(), ..Default::default() } } else { read(doc.html.clone(), !doc.imported).await? };
    let pictures_shown = |f: &crate::draft_files::DraftFile| f.content_id.as_ref().is_none_or(|cid| crate::pictures::reference(&doc.html, cid).is_some());
    let own = doc.attachments.iter().filter(|f| pictures_shown(f)).map(|f| File { name: f.name.clone(), size: f.size, picture: f.content_id.is_some(), forwarded: false });
    let files: Vec<File> = own.chain(along.iter().map(|(f, inline)| File { name: f.name.clone(), size: f.size, picture: *inline, forwarded: true })).collect();
    let recipients = {
        let lists = [&doc.to, &doc.cc, &doc.bcc].map(|l| addresses(l));
        let written = state.db.with(|c| db::written_to(c, lists.iter().flatten().map(|a| a.to_lowercase()).collect()))?;
        let me = account.email.to_lowercase();
        let on_it = about.as_ref().filter(|_| !forward).map(|a| &a.people);
        lists.map(|l| {
            let one = |address: String| {
                let a = address.to_lowercase();
                Recipient { never_written: a != me && !written.contains(&a), added: a != me && on_it.is_some_and(|p| !p.contains(&a)), address }
            };
            l.into_iter().map(one).collect::<Vec<_>>()
        })
    };
    let approved = Approved { forwarded: along.iter().filter(|(_, inline)| !inline).map(|(f, _)| f.name.clone()).collect() };
    let [to, cc, bcc] = recipients;
    let mut card = Card {
        id: id.into(),
        draft,
        kind: doc.kind,
        asked_at,
        account: account.email,
        shared: account.shared_via.is_some(),
        to,
        cc,
        bcc,
        subject: doc.subject.clone(),
        text: t.text,
        hidden: t.hidden,
        unsure: t.unsure,
        files,
        remind_at: doc.remind_at.clone(),
        original,
        problem,
        token: String::new(),
    };
    // Everything on it, and the draft behind it.
    card.token = digest(&json!([saved, card]));
    let shown = card.problem.is_none().then(|| Shown { token: card.token.clone(), saved, doc, approved });
    if let Some(e) = state.requests.lock().iter_mut().find(|e| e.id == id) {
        e.shown = shown;
    }
    Ok(Some(card))
}

/// Not where other things wait for it: a huge message takes a while.
async fn read(html: String, composed: bool) -> Result<text::Text> {
    tokio::task::spawn_blocking(move || text::whole(&html, composed)).await.map_err(|_| AppError::Other("The message can't be read.".into()))
}

/// The message it's about, without its text.
struct Envelope {
    id: i64,
    from: (Option<String>, Option<String>),
    at: String,
    to: Vec<String>,
    subject: String,
    /// Everybody on it, in lower case.
    people: HashSet<String>,
}

impl Envelope {
    fn shown(&self) -> Original {
        let from = match &self.from {
            (Some(name), Some(address)) if !name.is_empty() && name != address => format!("{name} <{address}>"),
            (name, address) => address.clone().or_else(|| name.clone()).unwrap_or_default(),
        };
        Original { from, at: self.at.clone(), to: self.to.clone(), subject: self.subject.clone(), ..Original::default() }
    }
}

fn envelope(c: &Connection, id: i64) -> Result<Envelope> {
    let addresses = |json: String| -> Vec<String> {
        let all: Value = serde_json::from_str(&json).unwrap_or_default();
        all.as_array().into_iter().flatten().filter_map(|p| p["address"].as_str()).map(String::from).collect()
    };
    Ok(c.query_row("SELECT from_name, from_address, received_at, to_json, cc_json, subject FROM messages WHERE id = ?1", [id], |r| {
        let from: (Option<String>, Option<String>) = (r.get(0)?, r.get(1)?);
        let (to, cc) = (addresses(r.get(3)?), addresses(r.get(4)?));
        let people = from.1.iter().chain(&to).chain(&cc).map(|a| a.to_lowercase()).collect();
        Ok(Envelope { id, from, at: r.get(2)?, to, subject: r.get::<_, Option<String>>(5)?.unwrap_or_default(), people })
    })?)
}

const DECIDED: &str = "This isn't waiting for you any more.";
const CHANGED: &str = "The message has changed since you looked at it. Look at it again.";

/// Sends the message the card with this token showed, and no other.
pub fn approve(core: &Core, id: &str, token: &str) -> Result<SendOutcome> {
    look(core)?;
    let state = core.state();
    // Held until it's queued: an agent mustn't withdraw it in between, nor you press Send twice.
    let mut all = state.requests.lock();
    let e = all.iter_mut().find(|e| e.id == id && e.state == State::Waiting).ok_or_else(|| AppError::Other(DECIDED.into()))?;
    let shown = e.shown.clone().filter(|s| s.token == token).ok_or_else(|| AppError::Other(CHANGED.into()))?;
    let (account, draft, doc) = (e.account, e.draft, shown.doc);
    let access = Access::load(state)?.filter(|a| a.allows_mail(account)).ok_or_else(|| AppError::Other(DECIDED.into()))?;
    let input = SendInput {
        account_id: account,
        kind: doc.kind,
        reference_message_id: doc.reference_message_id,
        to: addresses(&doc.to),
        cc: addresses(&doc.cc),
        bcc: addresses(&doc.bcc),
        subject: doc.subject,
        body: doc.body,
        html: doc.html,
        send_at: None,
        attachments: doc.attachments.iter().map(|f| f.id).collect(),
        dropped_attachments: doc.dropped_attachments,
        draft_id: Some(draft),
        had: None,
        conversation_id: doc.conversation_id,
        remind_at: doc.remind_at,
    };
    let sent = compose::send_if(core, input, Some(shown.approved), |c| {
        access.still(c).map_err(|e| AppError::Other(e.message))?;
        match crate::drafts::get(c, draft)? {
            Some(now) if !now.hidden && !drafts::is_open(state, draft) && !now.has_more_there() && saved(&now)? == shown.saved => Ok(()),
            _ => Err(AppError::Other(CHANGED.into())),
        }
    })?;
    e.state = State::Approved(sent.id, Went::Waiting);
    drop(all);
    tell(core);
    Ok(sent)
}

pub fn decline(core: &Core, id: &str) -> Result<()> {
    if decide(core, id, State::Declined) { Ok(()) } else { Err(AppError::Other(DECIDED.into())) }
}

/// You finish it yourself. Returns its draft.
pub fn take_over(core: &Core, id: &str) -> Result<i64> {
    look(core)?;
    let draft = core.state().requests.lock().iter().find(|e| e.id == id).map(|e| e.draft);
    draft.filter(|_| decide(core, id, State::TakenOver)).ok_or_else(|| AppError::Other(DECIDED.into()))
}

/// Only you, in the window that shows the card.
fn by_hand(window: &WebviewWindow) -> Result<()> {
    if window.label() == "main" { Ok(()) } else { Err(AppError::Other("That's decided in PeetMail's main window.".into())) }
}

#[tauri::command]
pub async fn agent_requests(app: AppHandle) -> Result<Vec<Waiting>> {
    list(&Core::from(&app))
}

#[tauri::command]
pub async fn agent_request(app: AppHandle, window: WebviewWindow, id: String) -> Result<Option<Card>> {
    by_hand(&window)?;
    card(&Core::from(&app), &id).await
}

#[tauri::command]
pub async fn approve_agent_request(app: AppHandle, window: WebviewWindow, id: String, token: String) -> Result<SendOutcome> {
    by_hand(&window)?;
    approve(&Core::from(&app), &id, &token)
}

#[tauri::command]
pub async fn decline_agent_request(app: AppHandle, window: WebviewWindow, id: String) -> Result<()> {
    by_hand(&window)?;
    decline(&Core::from(&app), &id)
}

#[tauri::command]
pub async fn take_over_agent_request(app: AppHandle, window: WebviewWindow, id: String) -> Result<i64> {
    by_hand(&window)?;
    take_over(&Core::from(&app), &id)
}

/// Something that waits, for an account and a draft by any number.
#[cfg(test)]
pub fn in_test(state: &crate::state::AppState, account: i64, draft: i64) -> String {
    let mut all = state.requests.lock();
    let id = new_id(&all);
    all.push(Entry { id: id.clone(), account, draft, asked_at: String::new(), state: State::Waiting, shown: None });
    id
}
