//! What agents ask you to send (docs/AGENT-ACCESS.md, Approvals). You see the whole message on a
//! card and decide there, and what the card showed is what goes. Nothing on the socket can
//! approve: only the main window's commands at the end of this file can. This has the requests
//! themselves and the card for an email. Those for chats are in chat_cards.rs.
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
use super::chat_cards::{self, Act, Ask};
use super::steps::Whose;
use super::{drafts, text, Answered};
use crate::context::Core;
use crate::db;
use crate::draft_sync::addresses;
use crate::drafts::{DraftDoc, DraftRow};
use crate::error::{AppError, Result};
use crate::notify::Toast;
use crate::ops::compose::{self, SendInput, SendOutcome};
use crate::outbox::{Approved, DraftKind};
use crate::state::AppState;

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
    Approved(Row, Went),
    Declined,
    /// You're finishing it yourself, or have sent it.
    TakenOver,
    /// By the agent, or because it couldn't go any more: why.
    Withdrawn(&'static str),
}

/// Where something approved is done.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    /// In the outbox, as this row.
    Mail(i64),
    /// In the chats' own outbox.
    Chat(String),
    /// There and then: a reaction, or marking a chat as read.
    Now,
}

impl From<i64> for Row {
    fn from(row: i64) -> Self {
        Self::Mail(row)
    }
}

impl From<&str> for Row {
    fn from(id: &str) -> Self {
        Self::Chat(id.into())
    }
}

/// What came of something that was approved.
#[derive(Debug, Clone, PartialEq)]
pub enum Went {
    Waiting,
    Sent,
    /// An email is back in Drafts, and a chat message still in the chat.
    Failed(String),
    TakenBack,
}

/// What an agent asks for.
#[derive(Debug, Clone)]
enum What {
    Mail { account: i64, draft: i64 },
    Chat(Ask),
}

impl What {
    fn whose(&self) -> Whose {
        match self {
            Self::Mail { account, .. } => Whose::Mail(*account),
            Self::Chat(ask) => Whose::Chat(ask.account.clone()),
        }
    }

    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            // A draft is asked about once, whatever became of it since.
            (Self::Mail { draft, .. }, Self::Mail { draft: other, .. }) => draft == other,
            (Self::Chat(ask), Self::Chat(other)) => ask.same(other),
            _ => false,
        }
    }

    fn draft(&self) -> Option<i64> {
        match self {
            Self::Mail { draft, .. } => Some(*draft),
            Self::Chat(_) => None,
        }
    }

    fn chat(&self) -> Option<&Ask> {
        match self {
            Self::Chat(ask) => Some(ask),
            Self::Mail { .. } => None,
        }
    }
}

#[derive(Debug)]
struct Entry {
    id: String,
    what: What,
    asked_at: String,
    state: State,
    /// What an email's card showed last, which is what can be approved. A chat's is made anew.
    shown: Option<Shown>,
}

impl Entry {
    /// The agent goes on waiting: for the user, or for something that takes a moment.
    fn undecided(&self) -> bool {
        matches!(self.state, State::Waiting | State::Approved(Row::Now, Went::Waiting))
    }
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
    pub fn whose(&self, id: &str, _: &impl Gate) -> Option<Whose> {
        self.lock().iter().find(|e| e.id == id).map(|e| e.what.whose())
    }

    /// What became of something in an outbox, if an agent asked for it.
    pub fn went(&self, core: &Core, row: impl Into<Row>, how: Went) {
        let row = row.into();
        let found = {
            let mut all = self.lock();
            let found = all.iter_mut().find(|e| matches!(&e.state, State::Approved(r, _) if *r == row));
            found.map(|e| {
                e.state = State::Approved(row, how.clone());
                e.what.clone()
            })
        };
        let Some(what) = found else { return };
        tell(core);
        if let (What::Chat(ask), Went::Failed(why)) = (what, how) {
            core.notify(vec![ask.failed(core.state(), &why)]);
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
        let now = if !access.as_ref().is_some_and(|a| a.changes().is_ok() && a.allows(&e.what.whose())) {
            Some(State::Withdrawn("Agents may not send from that account any more."))
        } else {
            match &e.what {
                What::Mail { account, draft } => match state.db.with(|c| crate::drafts::get(c, *draft))? {
                    None => Some(State::Withdrawn("Its draft is gone.")),
                    Some(d) if d.account_id != *account => Some(State::Withdrawn("Its draft was moved to another account.")),
                    Some(d) if d.hidden => Some(State::TakenOver),
                    Some(_) => None,
                },
                What::Chat(ask) => ask.settled(state)?.map(State::Withdrawn),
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
        let (id, new) = enter(&mut all, What::Mail { account: row.account_id, draft: row.id })?;
        (id, new.then_some(row.doc))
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

/// The same, for something in a chat.
pub async fn in_chat(core: &Core, access: &Access, ask: Ask) -> Answered {
    look(core)?;
    let state = core.state();
    let (id, new) = {
        let mut all = state.requests.lock();
        state.db.with(|c| Ok(access.still(c)))??;
        enter(&mut all, What::Chat(ask.clone()))?
    };
    if new {
        tell(core);
        core.notify(vec![ask.toast(state)]);
    }
    answer_when_decided(core, &id).await
}

/// Has it wait for the user, unless it does: a second agent waits for the same answer. Its id,
/// and whether it's new.
fn enter(all: &mut Vec<Entry>, what: What) -> std::result::Result<(String, bool), Failure> {
    if let Some(e) = all.iter().find(|e| e.state == State::Waiting && e.what.same(&what)) {
        return Ok((e.id.clone(), false));
    }
    if all.iter().filter(|e| e.state == State::Waiting).count() >= MOST {
        return Err(Failure::new(Code::Failed, format!("{MOST} messages are waiting for the user already. Ask them to look at those in PeetMail first.")));
    }
    let id = new_id(all);
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    all.push(Entry { id: id.clone(), what, asked_at: now, state: State::Waiting, shown: None });
    while all.len() > KEPT {
        let Some(oldest) = all.iter().position(|e| e.state != State::Waiting) else { break };
        all.remove(oldest);
    }
    Ok((id, true))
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
        let waiting = core.state().requests.lock().iter().any(|e| e.id == id && e.undecided());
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
    let allowed = allowed.is_some_and(|a| a.allows(&e.what.whose()));
    if !allowed && !matches!(e.state, State::Withdrawn(_)) {
        return Err(not_found("request"));
    }
    let mut out = json!({ "request": e.id });
    if allowed {
        match &e.what {
            What::Mail { draft, .. } => out["draft"] = format!("draft:{draft}").into(),
            What::Chat(ask) => out["chat"] = ask.chat_id().into(),
        }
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
            if let (Went::Waiting, Row::Mail(row)) = (went, row) {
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
#[serde(tag = "what", rename_all = "camelCase")]
pub enum Waiting {
    Mail { id: String, to: Vec<String>, subject: String },
    Chat { id: String, chat: String, act: &'static str, text: String },
}

/// What the window shows.
#[derive(Debug, Serialize)]
#[serde(tag = "what", rename_all = "camelCase")]
pub enum AnyCard {
    Mail(Card),
    Chat(chat_cards::Card),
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
        match &e.what {
            What::Mail { draft, .. } => {
                let Some(row) = state.db.with(|c| crate::drafts::get(c, *draft))? else { continue };
                out.push(Waiting::Mail { id: e.id.clone(), to: addresses(&format!("{},{},{}", row.doc.to, row.doc.cc, row.doc.bcc)), subject: row.doc.subject });
            }
            What::Chat(ask) => out.extend(ask.in_bar(state, &e.id)?),
        }
    }
    Ok(out)
}

/// A digest of something that was shown.
pub fn digest(of: &Value) -> String {
    Sha256::digest(of.to_string().as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// The draft as it's saved, to see later whether it's still that.
fn saved(row: &DraftRow) -> Result<String> {
    Ok(digest(&json!([row.account_id, row.doc])))
}

/// What's asked for, as it is now. None: it isn't waiting any more.
pub async fn card(core: &Core, id: &str) -> Result<Option<AnyCard>> {
    look(core)?;
    let state = core.state();
    let found = state.requests.lock().iter().find(|e| e.id == id && e.state == State::Waiting).map(|e| (e.what.clone(), e.asked_at.clone()));
    match found {
        None => Ok(None),
        Some((What::Mail { draft, .. }, asked_at)) => Ok(mail_card(state, id, draft, asked_at).await?.map(AnyCard::Mail)),
        Some((What::Chat(ask), asked_at)) => Ok(chat_cards::card(state, id, &asked_at, &ask)?.map(AnyCard::Chat)),
    }
}

/// What the message says now.
async fn mail_card(state: &AppState, id: &str, draft: i64, asked_at: String) -> Result<Option<Card>> {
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

/// Sends the email the card with this token showed, and no other.
pub fn approve(core: &Core, id: &str, token: &str) -> Result<SendOutcome> {
    look(core)?;
    let state = core.state();
    // Held until it's queued: an agent mustn't withdraw it in between, nor you press Send twice.
    let mut all = state.requests.lock();
    let e = all.iter_mut().find(|e| e.id == id && e.state == State::Waiting).ok_or_else(|| AppError::Other(DECIDED.into()))?;
    let shown = e.shown.clone().filter(|s| s.token == token).ok_or_else(|| AppError::Other(CHANGED.into()))?;
    let What::Mail { account, draft } = e.what else { return Err(AppError::Other(DECIDED.into())) };
    let doc = shown.doc;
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
    e.state = State::Approved(Row::Mail(sent.id), Went::Waiting);
    drop(all);
    tell(core);
    Ok(sent)
}

/// Does what the card with this token showed, in a chat. A message is on its way then. Of anything
/// else it returns why it didn't work, if it didn't: it isn't asked again.
pub async fn approve_chat(core: &Core, id: &str, token: &str) -> Result<Option<String>> {
    look(core)?;
    let state = core.state();
    let ask = {
        let mut all = state.requests.lock();
        let e = all.iter_mut().find(|e| e.id == id && e.state == State::Waiting).ok_or_else(|| AppError::Other(DECIDED.into()))?;
        let What::Chat(ask) = e.what.clone() else { return Err(AppError::Other(DECIDED.into())) };
        let now = chat_cards::card(state, id, &e.asked_at, &ask)?;
        now.filter(|c| c.problem.is_none() && c.token == token).ok_or_else(|| AppError::Other(CHANGED.into()))?;
        let access = Access::load(state)?.filter(|a| a.allows(&e.what.whose())).ok_or_else(|| AppError::Other(DECIDED.into()))?;
        // Unticking waits for the database, so it's before this or after.
        let row = state.db.with(|c| {
            access.still(c).map_err(|e| AppError::Other(e.message))?;
            match ask.act {
                Act::Send { .. } => chat_cards::queue(core, &ask)?.map(Row::Chat).ok_or_else(|| AppError::Other(CHANGED.into())),
                _ => Ok(Row::Now),
            }
        })?;
        e.state = State::Approved(row, Went::Waiting);
        ask
    };
    tell(core);
    if matches!(ask.act, Act::Send { .. }) {
        crate::chat::send_queued(core, ask.account.id);
        return Ok(None);
    }
    let failed = chat_cards::act(core, &ask).await.err().map(|e| e.to_string());
    if let Some(e) = state.requests.lock().iter_mut().find(|e| e.id == id) {
        e.state = State::Approved(Row::Now, failed.clone().map_or(Went::Sent, Went::Failed));
    }
    tell(core);
    Ok(failed)
}

pub fn decline(core: &Core, id: &str) -> Result<()> {
    if decide(core, id, State::Declined) { Ok(()) } else { Err(AppError::Other(DECIDED.into())) }
}

/// You finish it yourself. Returns an email's draft. A chat message goes to the chat window.
pub fn take_over(core: &Core, id: &str) -> Result<Option<i64>> {
    look(core)?;
    let what = core.state().requests.lock().iter().find(|e| e.id == id).map(|e| e.what.clone());
    let what = what.ok_or_else(|| AppError::Other(DECIDED.into()))?;
    if what.chat().is_some_and(|ask| !matches!(ask.act, Act::Send { .. })) {
        return Err(AppError::Other("There's nothing to edit.".into()));
    }
    if !decide(core, id, State::TakenOver) {
        return Err(AppError::Other(DECIDED.into()));
    }
    if let Some(ask) = what.chat() {
        chat_cards::hand_over(core, ask)?;
    }
    Ok(what.draft())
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
pub async fn agent_request(app: AppHandle, window: WebviewWindow, id: String) -> Result<Option<AnyCard>> {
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
pub async fn approve_agent_request_in_chat(app: AppHandle, window: WebviewWindow, id: String, token: String) -> Result<Option<String>> {
    by_hand(&window)?;
    approve_chat(&Core::from(&app), &id, &token).await
}

#[tauri::command]
pub async fn take_over_agent_request(app: AppHandle, window: WebviewWindow, id: String) -> Result<Option<i64>> {
    by_hand(&window)?;
    take_over(&Core::from(&app), &id)
}

/// Something that waits, for an account and a draft by any number.
#[cfg(test)]
pub fn in_test(state: &AppState, account: i64, draft: i64) -> String {
    waiting_in_test(state, What::Mail { account, draft })
}

#[cfg(test)]
pub fn chat_in_test(state: &AppState, account: super::access::ChatAccount, chat: &str) -> String {
    waiting_in_test(state, What::Chat(chat_cards::in_test(account, chat)))
}

#[cfg(test)]
fn waiting_in_test(state: &AppState, what: What) -> String {
    let mut all = state.requests.lock();
    let id = new_id(&all);
    all.push(Entry { id: id.clone(), what, asked_at: String::new(), state: State::Waiting, shown: None });
    id
}
