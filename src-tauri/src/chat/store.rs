//! What the chat window shows, kept in `chat.db` next to the mail database: chats, their
//! recent messages, what's marked done, drafts, unsent messages and pictures.
//!
//! A file of its own, so a schema change here never stops an older PeetMail opening the mail
//! database, and dropping the feature is deleting a file. When it can't be opened (damaged,
//! or written by a newer version) chat works from memory for that run and the file is left
//! alone.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::model::{millis, Chat, Message, Outgoing, Reaction};
use super::names;
use crate::error::{AppError, Result};

const MIGRATIONS: &[&str] = &[
    include_str!("../../migrations/chat/0001_init.sql"),
    include_str!("../../migrations/chat/0002_snooze_search.sql"),
    include_str!("../../migrations/chat/0003_live.sql"),
    include_str!("../../migrations/chat/0004_whatsapp.sql"),
    include_str!("../../migrations/chat/0005_whatsapp_gone.sql"),
    include_str!("../../migrations/chat/0006_signal.sql"),
    include_str!("../../migrations/chat/0007_bridge.sql"),
    include_str!("../../migrations/chat/0008_bridge_whatsapp.sql"),
    include_str!("../../migrations/chat/0009_bridge_older.sql"),
];

/// The accounts (SQL on `acct`) whose messages and pictures here are copies the service can be asked for
/// again: Teams', known by a bare address. A service that hands a message over once and keeps
/// none has accounts called `service:…`, and what's stored for them is all there is: it's
/// never dropped to save space or to be fetched anew.
const COPIES: &str = "acct NOT LIKE '%:%'";

/// Bump when teams/parse.rs or teams/html.rs change what they make of a message: cached ones
/// are fetched again rather than shown as an older version understood (or sanitized) them.
const PARSER: i64 = 3;

/// How many messages a chat opens with, and loads at a time further back.
pub const PAGE: usize = 50;
/// Pictures kept, least recently seen dropped first.
const PICTURE_BYTES: i64 = 200 * 1024 * 1024;
/// A chat seen for the first time starts out done when it's read and this old.
const SETTLED_MS: i64 = 7 * 86_400_000;

/// How long after sending it a message can be changed, for services that set a limit.
fn editable_ms(acct: &str) -> i64 {
    if acct.starts_with("signal:") { 24 * 3_600_000 } else { 15 * 60_000 }
}

pub struct Store {
    path: Option<PathBuf>,
    /// Opened on first use: most runs never open the chat window.
    conn: OnceLock<Mutex<Connection>>,
    /// The file couldn't be used, so nothing here outlives this run.
    lost: AtomicBool,
}

/// A message on its way out, or one that didn't get there.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub id: String,
    pub chat_id: String,
    pub at: i64,
    pub state: String,
    pub error: Option<String>,
    pub out: Outgoing,
}

/// Everything the window starts with.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Start {
    pub chats: Vec<Chat>,
    pub drafts: HashMap<String, Value>,
    pub outbox: Vec<Pending>,
}

/// Part of a chat, oldest first.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub messages: Vec<Message>,
    /// There are older ones, here or at Teams.
    pub more: bool,
}

/// Marks what matched in a hit's text.
const HIT: (&str, &str) = ("\u{1}", "\u{2}");
/// Messages shown before one that was searched for.
const CONTEXT: i64 = 15;

/// A message found by its words.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    pub chat_id: String,
    pub id: String,
    pub at: String,
    pub from_name: String,
    pub mine: bool,
    /// The words around the match, which is between U+0001 and U+0002.
    pub text: String,
}

/// How a chat's cached messages can be brought up to date.
#[derive(Debug, PartialEq)]
pub enum Known {
    Nothing,
    /// Complete up to this lastModifiedDateTime.
    UpTo(String),
}

/// SQL: the account (`?1`) is still here. Only an account that's the one place its messages
/// are kept has to be asked: nothing may be stored for it once the user deleted them.
const HERE: &str = "(?1 NOT LIKE '%:%' OR EXISTS (SELECT 1 FROM links WHERE acct = ?1))";

fn open(path: &Path) -> Result<Option<Connection>> {
    let mut c = Connection::open(path)?;
    let version: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > MIGRATIONS.len() as i64 {
        log::warn!("chat.db is from a newer version (schema {version}); chat works from memory this time");
        return Ok(None);
    }
    c.pragma_update(None, "journal_mode", "WAL")?;
    prepare(&mut c)?;
    Ok(Some(c))
}

fn prepare(c: &mut Connection) -> Result<()> {
    // secure_delete: signing out leaves no messages behind in the file's free pages.
    c.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA temp_store = MEMORY; PRAGMA secure_delete = ON;")?;
    let version: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
        let tx = c.transaction()?;
        tx.execute_batch(sql)?;
        if i == 1 {
            index_text(&tx)?;
        }
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    let parser: i64 = c.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    if parser != PARSER {
        let tx = c.transaction()?;
        tx.execute_batch(&format!("DELETE FROM messages WHERE {COPIES}; UPDATE chats SET watermark = NULL, checked_at = NULL, complete = 0 WHERE {COPIES};"))?;
        tx.pragma_update(None, "application_id", PARSER)?;
        tx.commit()?;
    }
    // Whether these got there isn't known, and sending twice is worse than asking.
    c.execute("UPDATE outbox SET state = 'failed', error = 'PeetMail closed before it was confirmed. Check it isn''t in the chat before sending it again.' WHERE state = 'sending'", [])?;
    c.execute("UPDATE outbox SET state = 'failed', error = 'PeetMail closed before it was sent.' WHERE state = 'queued'", [])?;
    Ok(())
}

/// Messages cached before there was a search.
fn index_text(c: &Connection) -> Result<()> {
    let rows = c.prepare("SELECT rowid, json FROM messages")?.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for (rowid, json) in rows {
        if let Ok(m) = serde_json::from_str::<Message>(&json) {
            c.execute("UPDATE messages SET text = ?2 WHERE rowid = ?1", params![rowid, search_text(&m)])?;
        }
    }
    Ok(())
}

fn in_memory() -> Connection {
    let mut c = Connection::open_in_memory().expect("an in-memory database");
    prepare(&mut c).expect("the chat schema");
    c
}

const CHAT_COLS: &str = "json, done_at, theirs_at, read_at, last_at, wake_at, muted AND COALESCE(muted_until > unixepoch() * 1000, 1), acct";

/// Done holds until somebody else writes, or a snooze is over. What I write, here or
/// elsewhere, doesn't undo it.
fn chat_row(r: &rusqlite::Row) -> rusqlite::Result<Option<Chat>> {
    let (json, done_at, theirs_at, read_at, last_at): (String, Option<i64>, Option<i64>, Option<i64>, i64) = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
    Ok(serde_json::from_str::<Chat>(&json).ok().map(|mut c| {
        let wake_at: Option<i64> = r.get(5).unwrap_or_default();
        c.done = done_at.is_some_and(|d| theirs_at.is_none_or(|t| t <= d)) && wake_at.is_none_or(|w| w > super::now());
        // Somebody wrote before it was due: that's what brought it back.
        c.wake_at = wake_at.filter(|w| c.done || *w <= super::now());
        c.read_at = c.read_at.max(read_at);
        c.unread = c.unread && read_at.is_none_or(|r| last_at > r);
        c.muted = r.get(6).unwrap_or_default();
        c
    }))
}

/// The chats a query for `CHAT_COLS` finds, with the names of who's in them.
fn chat_rows(c: &Connection, sql: &str, p: impl rusqlite::Params) -> Result<Vec<Chat>> {
    Ok(chats_of(c, sql, p)?.into_iter().map(|c| c.1).collect())
}

/// The same, each with the account it's in.
fn chats_of(c: &Connection, sql: &str, p: impl rusqlite::Params) -> Result<Vec<(String, Chat)>> {
    let rows = c.prepare_cached(sql)?.query_map(p, |r| Ok((chat_row(r)?, r.get::<_, String>(7)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut by_acct: HashMap<String, Names> = HashMap::new();
    let mut out = Vec::new();
    for (chat, acct) in rows {
        let Some(mut chat) = chat else { continue };
        if named_later(&acct) {
            let who = by_acct.entry(acct.clone()).or_insert_with(|| Names::new(&acct));
            if who.me(c) == Some(chat.id.as_str()) {
                chat.title = if acct.starts_with("signal:") { "Note to Self" } else { "Message yourself" }.into();
            }
            names::fill_chat(&mut chat, |id| who.name(c, id));
        }
        out.push((acct, chat));
    }
    Ok(out)
}

/// Whether an account's messages name people by id (names.rs). Teams' come with the names.
fn named_later(acct: &str) -> bool {
    acct.contains(':')
}

/// What the people of an account are called, looked up once each.
struct Names {
    acct: String,
    me: Option<Option<String>>,
    known: HashMap<String, String>,
}

impl Names {
    fn new(acct: &str) -> Self {
        Self { acct: acct.into(), me: None, known: HashMap::new() }
    }

    fn me(&mut self, c: &Connection) -> Option<&str> {
        let acct = &self.acct;
        self.me.get_or_insert_with(|| c.query_row("SELECT id FROM me WHERE acct = ?1", [acct], |r| r.get(0)).optional().ok().flatten()).as_deref()
    }

    fn name(&mut self, c: &Connection, id: &str) -> String {
        if let Some(name) = self.known.get(id) {
            return name.clone();
        }
        let name = self.look_up(c, id);
        self.known.insert(id.into(), name.clone());
        name
    }

    /// As saved in the contacts, else as they call themselves, else their number.
    fn look_up(&mut self, c: &Connection, id: &str) -> String {
        let number = c.query_row("SELECT pn FROM aliases WHERE acct = ?1 AND lid = ?2", [&self.acct, id], |r| r.get::<_, String>(0)).optional().ok().flatten();
        let id = number.unwrap_or_else(|| id.into());
        if self.me(c) == Some(id.as_str()) {
            return "You".into();
        }
        let sql = "SELECT COALESCE(MAX(name), MAX(push_name), MAX(number)) FROM people WHERE acct = ?1 AND (id = ?2 OR id IN (SELECT lid FROM aliases WHERE acct = ?1 AND pn = ?2))";
        let found = c.prepare_cached(sql).and_then(|mut q| q.query_row([&self.acct, &id], |r| r.get::<_, Option<String>>(0)));
        found.ok().flatten().unwrap_or_else(|| names::unknown(&id))
    }

    /// Fills in what a stored message leaves open: names, reactions, whether it can still be edited.
    fn complete(&mut self, c: &Connection, chat_id: &str, m: &mut Message) -> Result<()> {
        names::fill_message(m, |id| self.name(c, id));
        if millis(&m.created_at).is_none_or(|at| at < super::now() - editable_ms(&self.acct)) {
            m.edit_text = None;
        }
        m.reactions.clear();
        let mut q = c.prepare_cached("SELECT sender, emoji FROM reactions WHERE acct = ?1 AND chat_id = ?2 AND message_id = ?3 AND emoji <> '' ORDER BY at, sender")?;
        for row in q.query_map([&self.acct, chat_id, &m.id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (who, emoji) = row?;
            let (name, mine) = (self.name(c, &who), self.me(c) == Some(who.as_str()));
            match m.reactions.iter_mut().find(|r| r.emoji == emoji) {
                Some(r) => {
                    r.count += 1;
                    r.mine |= mine;
                    r.names.push(name);
                }
                None => m.reactions.push(Reaction { emoji, names: vec![name], count: 1, mine }),
            }
        }
        Ok(())
    }
}

/// What searching finds a message by.
pub(super) fn search_text(m: &Message) -> String {
    names::without(&super::model::search_text(m))
}

fn save_chat(c: &Connection, acct: &str, chat: &Chat, now: i64) -> Result<()> {
    let Some(at) = millis(&chat.last_at) else { return Ok(()) };
    let theirs = (!chat.preview_mine && !chat.preview_event && !chat.preview.is_empty()).then_some(at);
    // First seen: read and answered, or read and old, isn't waiting for anything.
    let settled = !chat.unread && (chat.preview_mine || chat.preview_event || at < now - SETTLED_MS);
    c.execute(
        "INSERT INTO chats (acct, id, json, last_at, theirs_at, done_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (acct, id) DO UPDATE SET json = excluded.json, last_at = excluded.last_at,
           theirs_at = MAX(COALESCE(theirs_at, 0), COALESCE(excluded.theirs_at, 0))",
        params![acct, chat.id, serde_json::to_string(chat)?, at, theirs, settled.then_some(at)],
    )?;
    Ok(())
}

fn save_messages(c: &Connection, acct: &str, chat_id: &str, messages: &[Message]) -> Result<()> {
    let mut put = c.prepare_cached("INSERT INTO messages (acct, chat_id, id, at, json, text) VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT DO UPDATE SET at = excluded.at, json = excluded.json, text = excluded.text")?;
    for m in messages {
        if let Some(at) = millis(&m.created_at) {
            put.execute(params![acct, chat_id, m.id, at, serde_json::to_string(m)?, search_text(m)])?;
        }
    }
    Ok(())
}

/// Keeps messages only for a chat that's here: its account may have been signed out while
/// they were on their way.
fn commit_if_listed(rows: usize, tx: rusqlite::Transaction) -> Result<()> {
    if rows > 0 {
        tx.commit()?;
    }
    Ok(())
}

/// Whether a chat is in Done, and until when (`Store::away`).
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
pub struct Away {
    done_at: Option<i64>,
    wake_at: Option<i64>,
}

/// What came of putting a chat away (`Store::put_away_seen`).
#[derive(Debug, PartialEq)]
pub enum PutAway {
    Put { before: Away, after: Away },
    /// Something was written in it since.
    Changed,
    Gone,
}

fn listed(c: &Connection, acct: &str) -> Result<Vec<Chat>> {
    chat_rows(c, &format!("SELECT {CHAT_COLS} FROM chats WHERE acct = ?1 ORDER BY last_at DESC, id"), [acct])
}

fn away(c: &Connection, acct: &str, id: &str) -> Result<Option<Away>> {
    Ok(c.query_row("SELECT done_at, wake_at FROM chats WHERE acct = ?1 AND id = ?2", params![acct, id], |r| Ok(Away { done_at: r.get(0)?, wake_at: r.get(1)? })).optional()?)
}

fn put_away(c: &Connection, acct: &str, id: &str, done: bool, wake_at: Option<i64>) -> Result<()> {
    c.execute(
        &format!("UPDATE chats SET done_at = CASE WHEN ?3 THEN {LAST_SEEN} END, wake_at = ?4, woke = 0 WHERE acct = ?1 AND id = ?2"),
        params![acct, id, done, wake_at],
    )?;
    Ok(())
}

/// When the last message came, how many came at that time (WhatsApp's are only told apart to the
/// second), and a digest of what the list shows of it, which can be ahead of the messages.
fn last(c: &Connection, acct: &str, id: &str) -> Result<Option<String>> {
    let found: Option<(i64, String)> = c
        .prepare_cached(&format!("SELECT {LAST_SEEN}, COALESCE(json_extract(json, '$.preview'), '') FROM chats WHERE acct = ?1 AND id = ?2"))?
        .query_row(params![acct, id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((at, preview)) = found else { return Ok(None) };
    let digest: String = Sha256::digest(preview).iter().take(3).map(|b| format!("{b:02x}")).collect();
    let n: i64 = c.prepare_cached("SELECT COUNT(*) FROM messages WHERE acct = ?1 AND chat_id = ?2 AND at = ?3")?.query_row(params![acct, id, at], |r| r.get(0))?;
    Ok(chrono::DateTime::from_timestamp_millis(at).map(|t| format!("{}/{n}-{digest}", t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))))
}

/// The last message seen in a chat (`?1` account, `?2` chat). Opening a chat can show one
/// the list hasn't caught up with yet.
const LAST_SEEN: &str = "MAX(last_at, COALESCE(theirs_at, 0), COALESCE((SELECT MAX(at) FROM messages WHERE acct = ?1 AND chat_id = ?2), 0))";

fn message_rows(c: &Connection, sql: &str, p: impl rusqlite::Params) -> Result<Vec<Message>> {
    let mut q = c.prepare_cached(sql)?;
    let rows = q.query_map(p, |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for json in rows {
        out.extend(serde_json::from_str::<Message>(&json?).ok());
    }
    Ok(out)
}

/// What was just deleted is still in the write-ahead log beside the database: empties that.
/// When something is in the way, SQLite's own next checkpoint overwrites it in time.
pub(super) fn erase(c: &Connection) {
    if let Err(e) = c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())) {
        log::warn!("chat.db: emptying the log: {e}");
    }
}

impl Store {
    /// `chat.db` beside the mail database; in memory when that is (tests).
    pub fn beside(mail_db: Option<&Path>) -> Self {
        Self { path: mail_db.map(|p| p.with_file_name("chat.db")), conn: OnceLock::new(), lost: AtomicBool::new(false) }
    }

    /// The folder it's in, for a service's own files.
    #[cfg(desktop)]
    pub fn dir(&self) -> Option<PathBuf> {
        self.path.as_deref().and_then(Path::parent).map(Path::to_path_buf)
    }

    /// Whether what's stored now is still there next time. Messages of which this is the only
    /// copy mustn't be accepted when it isn't.
    pub fn durable(&self) -> bool {
        self.with(|_| Ok(())).is_ok() && self.path.is_some() && !self.lost.load(Ordering::Relaxed)
    }

    /// It's the real file, or there is none yet: what isn't in it isn't anywhere.
    #[cfg(desktop)]
    pub fn durable_if_used(&self) -> bool {
        self.unused() || self.durable()
    }

    /// Like `with`, and what it commits survives the power going too.
    #[cfg(desktop)]
    pub(super) fn with_care<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        self.with(|c| {
            c.execute_batch("PRAGMA synchronous = FULL")?;
            let done = f(c);
            c.execute_batch("PRAGMA synchronous = NORMAL")?;
            done
        })
    }

    pub(super) fn with<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let conn = self.conn.get_or_init(|| {
            let opened = self.path.as_deref().map(open);
            self.lost.store(!matches!(opened, Some(Ok(Some(_)))), Ordering::Relaxed);
            Mutex::new(match opened {
                Some(Ok(Some(c))) => c,
                Some(Err(e)) => {
                    log::error!("opening chat.db: {e}; chat works from memory this time");
                    in_memory()
                }
                _ => in_memory(),
            })
        });
        // A panic rolled its transaction back on the way out; the connection is fine.
        f(&mut conn.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Nobody has opened chat here: there's no file, and no need to make one to find it empty.
    pub(super) fn unused(&self) -> bool {
        self.conn.get().is_none() && self.path.as_deref().is_some_and(|p| !p.exists())
    }

    pub fn my_id(&self, acct: &str) -> Result<Option<String>> {
        self.with(|c| Ok(c.query_row("SELECT id FROM me WHERE acct = ?1", [acct], |r| r.get(0)).optional()?))
    }

    pub fn set_my_id(&self, acct: &str, id: &str) -> Result<()> {
        self.with(|c| {
            c.execute("INSERT OR REPLACE INTO me (acct, id) VALUES (?1, ?2)", [acct, id])?;
            Ok(())
        })
    }

    /// The account was signed out: nothing of its chats stays.
    pub fn forget(&self, acct: &str) -> Result<()> {
        if self.unused() {
            return Ok(());
        }
        self.with(|c| {
            let tx = c.transaction()?;
            for table in ["me", "chats", "messages", "drafts", "outbox", "pictures", "people", "aliases", "reactions", "set_up", "early", "cleared", "removed", "versions", "bridge_records", "bridge_pictures", "bridge_uploads", "gone"] {
                tx.execute(&format!("DELETE FROM {table} WHERE acct = ?1"), [acct])?;
            }
            tx.commit()?;
            erase(c);
            Ok(())
        })
    }

    // ---------- chats ----------

    /// Latest message first.
    pub fn chats(&self, acct: &str) -> Result<Vec<Chat>> {
        self.with(|c| listed(c, acct))
    }

    /// How many chats in the inbox have something new.
    pub fn unread(&self, acct: &str) -> Result<u32> {
        let n = self.chats(acct)?.iter().filter(|c| c.unread && !c.done).count();
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }

    pub fn chat(&self, acct: &str, id: &str) -> Result<Option<Chat>> {
        self.with(|c| Ok(chat_rows(c, &format!("SELECT {CHAT_COLS} FROM chats WHERE acct = ?1 AND id = ?2"), [acct, id])?.pop()))
    }

    pub fn start(&self, acct: &str) -> Result<Start> {
        let chats = self.chats(acct)?;
        self.with(|c| {
            let mut q = c.prepare_cached("SELECT chat_id, json FROM drafts WHERE acct = ?1")?;
            let drafts = q.query_map([acct], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
            let mut q = c.prepare_cached("SELECT id, chat_id, at, state, error, json FROM outbox WHERE acct = ?1 ORDER BY seq")?;
            let outbox = q.query_map([acct], pending_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(Start {
                chats,
                drafts: drafts.into_iter().filter_map(|(id, json)| Some((id, serde_json::from_str(&json).ok()?))).collect(),
                outbox: outbox.into_iter().flatten().collect(),
            })
        })
    }

    /// The latest message there is, in the list or in a chat.
    #[cfg(desktop)]
    pub fn newest_message(&self, acct: &str) -> Result<Option<i64>> {
        let sql = "SELECT MAX(MAX(last_at, COALESCE((SELECT MAX(at) FROM messages m WHERE m.acct = chats.acct AND m.chat_id = chats.id), 0))) FROM chats WHERE acct = ?1";
        self.with(|c| Ok(c.query_row(sql, [acct], |r| r.get(0))?))
    }

    /// The latest message in any chat, as far as the list has shown.
    pub fn newest(&self, acct: &str) -> Result<Option<i64>> {
        self.with(|c| Ok(c.query_row("SELECT MAX(last_at) FROM chats WHERE acct = ?1", [acct], |r| r.get(0))?))
    }

    /// Chats from Teams' list. `hidden` ones were hidden there and go.
    pub fn save_list(&self, acct: &str, chats: &[Chat], hidden: &[String], now: i64) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            for chat in chats {
                save_chat(&tx, acct, chat, now)?;
            }
            for id in hidden {
                tx.execute("DELETE FROM chats WHERE acct = ?1 AND id = ?2", [acct, id])?;
                tx.execute("DELETE FROM messages WHERE acct = ?1 AND chat_id = ?2", [acct, id])?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// One just started here: it belongs in the inbox. One that was known keeps its row.
    pub fn add_chat(&self, acct: &str, chat: &Chat) -> Result<()> {
        let Some(at) = millis(&chat.last_at) else { return Ok(()) };
        self.with(|c| {
            c.execute("INSERT OR IGNORE INTO chats (acct, id, json, last_at) VALUES (?1, ?2, ?3, ?4)", params![acct, chat.id, serde_json::to_string(chat)?, at])?;
            Ok(())
        })
    }

    /// Done through the last message shown, so one that has arrived since still brings it back.
    pub fn set_done(&self, acct: &str, id: &str, done: bool) -> Result<()> {
        self.put_away(acct, id, done, None)
    }

    /// Done until `wake_at`.
    pub fn snooze(&self, acct: &str, id: &str, wake_at: i64) -> Result<()> {
        self.put_away(acct, id, true, Some(wake_at))
    }

    /// The last thing written in a chat, to say later whether anything was since (`put_away_seen`).
    pub fn last(&self, acct: &str, id: &str) -> Result<Option<String>> {
        self.with(|c| last(c, acct, id))
    }

    /// An account's chats, each with its `last` at that moment.
    pub fn chats_and_last(&self, acct: &str) -> Result<Vec<(Chat, Option<String>)>> {
        self.with(|c| {
            let mut out = Vec::new();
            for chat in listed(c, acct)? {
                let last = last(c, acct, &chat.id)?;
                out.push((chat, last));
            }
            Ok(out)
        })
    }

    /// Puts a chat away, or back in the inbox, if `seen` is still its `last`.
    pub fn put_away_seen(&self, acct: &str, id: &str, seen: Option<&str>, done: bool, wake_at: Option<i64>) -> Result<PutAway> {
        self.with(|c| {
            let tx = c.transaction()?;
            let Some(before) = away(&tx, acct, id)? else { return Ok(PutAway::Gone) };
            if seen.is_some() && last(&tx, acct, id)?.as_deref() != seen {
                return Ok(PutAway::Changed);
            }
            put_away(&tx, acct, id, done, wake_at)?;
            let after = away(&tx, acct, id)?.unwrap_or_else(|| before.clone());
            tx.commit()?;
            Ok(PutAway::Put { before, after })
        })
    }

    /// How a chat is put away, for undo. None: there's no such chat.
    pub fn away(&self, acct: &str, id: &str) -> Result<Option<Away>> {
        self.with(|c| away(c, acct, id))
    }

    /// Puts it back as it was, if it's still as it was left. Says whether it was.
    pub fn set_away(&self, acct: &str, id: &str, left: &Away, was: &Away) -> Result<bool> {
        self.with(|c| {
            // One whose snooze has run out meanwhile isn't told of again.
            let n = c.execute(
                "UPDATE chats SET done_at = ?3, wake_at = ?4, woke = COALESCE(?4 <= unixepoch() * 1000, 0) WHERE acct = ?1 AND id = ?2 AND done_at IS ?5 AND wake_at IS ?6",
                params![acct, id, was.done_at, was.wake_at, left.done_at, left.wake_at],
            )?;
            Ok(n > 0)
        })
    }

    fn put_away(&self, acct: &str, id: &str, done: bool, wake_at: Option<i64>) -> Result<()> {
        self.with(|c| put_away(c, acct, id, done, wake_at))
    }

    pub fn set_muted(&self, acct: &str, id: &str, muted: bool) -> Result<()> {
        self.with(|c| {
            c.execute("UPDATE chats SET muted = ?3, muted_until = NULL WHERE acct = ?1 AND id = ?2", params![acct, id, muted])?;
            Ok(())
        })
    }

    /// Chats somebody has written in since the last call, and since `since`, that are still
    /// unread: worth a notification. Muted ones count only when a message names me.
    pub fn tell(&self, acct: &str, since: i64) -> Result<Vec<Chat>> {
        self.with(|c| {
            let tx = c.transaction()?;
            let new = "acct = ?1 AND theirs_at > MAX(?2, COALESCE(told_at, 0))";
            let chats = chat_rows(
                &tx,
                &format!(
                    "SELECT {CHAT_COLS} FROM chats WHERE {new} AND (NOT muted OR muted_until <= unixepoch() * 1000 OR EXISTS (SELECT 1 FROM messages m
                       WHERE m.acct = ?1 AND m.chat_id = chats.id AND m.at > MAX(?2, COALESCE(told_at, 0)) AND m.json LIKE '%<at data-me%'))
                     ORDER BY theirs_at"
                ),
                params![acct, since],
            )?;
            tx.execute(&format!("UPDATE chats SET told_at = theirs_at WHERE {new}"), params![acct, since])?;
            tx.commit()?;
            Ok(chats.into_iter().filter(|c| c.unread).collect())
        })
    }

    /// Snoozed chats whose time has come since the last call, unless somebody wrote sooner, and
    /// whose they are.
    pub fn woken(&self, now: i64) -> Result<Vec<(String, Chat)>> {
        if self.unused() {
            return Ok(vec![]);
        }
        self.with(|c| {
            let due = "woke = 0 AND wake_at <= ?1";
            let chats = chats_of(c, &format!("SELECT {CHAT_COLS} FROM chats WHERE {due} AND COALESCE(theirs_at, 0) <= done_at ORDER BY wake_at"), [now])?;
            c.prepare_cached(&format!("UPDATE chats SET woke = 1 WHERE {due}"))?.execute([now])?;
            Ok(chats)
        })
    }

    pub fn set_unread(&self, acct: &str, id: &str, unread: bool) -> Result<()> {
        self.edit_chat(acct, id, |c| {
            c.unread = unread;
            if unread {
                c.read_at = millis(&c.last_at).map(|at| at - 1);
            }
        })?;
        self.with(|c| {
            c.execute(&format!("UPDATE chats SET read_at = CASE WHEN ?3 THEN NULL ELSE {LAST_SEEN} END WHERE acct = ?1 AND id = ?2"), params![acct, id, unread])?;
            Ok(())
        })
    }

    fn edit_chat(&self, acct: &str, id: &str, change: impl FnOnce(&mut Chat)) -> Result<()> {
        self.with(|c| {
            let json: Option<String> = c.query_row("SELECT json FROM chats WHERE acct = ?1 AND id = ?2", [acct, id], |r| r.get(0)).optional()?;
            let Some(mut chat) = json.and_then(|j| serde_json::from_str::<Chat>(&j).ok()) else { return Ok(()) };
            change(&mut chat);
            let at = millis(&chat.last_at);
            c.execute("UPDATE chats SET json = ?3, last_at = MAX(last_at, COALESCE(?4, 0)) WHERE acct = ?1 AND id = ?2", params![acct, id, serde_json::to_string(&chat)?, at])?;
            Ok(())
        })
    }

    // ---------- messages ----------

    /// The newest page, or everything from `from` (the oldest message on screen) on.
    pub fn window(&self, acct: &str, chat_id: &str, from: Option<&str>) -> Result<Window> {
        let from = from.and_then(millis);
        let messages = self.with(|c| match from {
            Some(from) => message_rows(c, "SELECT json FROM messages WHERE acct = ?1 AND chat_id = ?2 AND at >= ?3 ORDER BY at DESC, id DESC", params![acct, chat_id, from]),
            None => message_rows(c, "SELECT json FROM messages WHERE acct = ?1 AND chat_id = ?2 ORDER BY at DESC, id DESC LIMIT ?3", params![acct, chat_id, PAGE as i64]),
        })?;
        self.finish(acct, chat_id, messages)
    }

    pub fn message(&self, acct: &str, chat_id: &str, id: &str) -> Result<Option<Message>> {
        self.with(|c| {
            let mut found = message_rows(c, "SELECT json FROM messages WHERE acct = ?1 AND chat_id = ?2 AND id = ?3", [acct, chat_id, id])?.pop();
            if let Some(m) = found.as_mut().filter(|_| named_later(acct)) {
                Names::new(acct).complete(c, chat_id, m)?;
            }
            Ok(found)
        })
    }

    /// From a little before a message to the newest.
    pub fn around(&self, acct: &str, chat_id: &str, id: &str) -> Result<Window> {
        let from: Option<i64> = self.with(|c| {
            Ok(c.query_row(
                "SELECT MIN(at) FROM (SELECT at FROM messages WHERE acct = ?1 AND chat_id = ?2
                   AND at <= (SELECT at FROM messages WHERE acct = ?1 AND chat_id = ?2 AND id = ?3) ORDER BY at DESC LIMIT ?4)",
                params![acct, chat_id, id, CONTEXT + 1],
                |r| r.get(0),
            )?)
        })?;
        let from = from.and_then(chrono::DateTime::from_timestamp_millis).map(|t| t.to_rfc3339());
        self.window(acct, chat_id, from.as_deref())
    }

    /// A message and those after it, `limit` at most.
    #[cfg(desktop)]
    pub fn from(&self, acct: &str, chat_id: &str, first: &Message, limit: usize) -> Result<Window> {
        let mut messages = self.with(|c| {
            message_rows(
                c,
                "SELECT json FROM messages WHERE acct = ?1 AND chat_id = ?2 AND (at, id) >= (?3, ?4) ORDER BY at, id LIMIT ?5",
                params![acct, chat_id, millis(&first.created_at), first.id, limit as i64],
            )
        })?;
        messages.reverse();
        self.finish(acct, chat_id, messages)
    }

    /// Messages with all these words (or words starting with them), newest first, and by their
    /// ids where that's the same. `after`: only what follows this (its time, chat and id).
    pub fn search(&self, acct: &str, words: &str, limit: usize, after: Option<(i64, &str, &str)>) -> Result<Vec<Hit>> {
        let query = crate::query::fts_match(words);
        if query.is_empty() {
            return Ok(vec![]);
        }
        self.with(|c| {
            let mut q = c.prepare_cached(
                "SELECT m.json, m.chat_id, snippet(messages_fts, 0, ?4, ?5, '…', 14) FROM messages_fts JOIN messages m ON m.rowid = messages_fts.rowid
                 WHERE messages_fts MATCH ?1 AND m.acct = ?2 AND (?6 IS NULL OR m.at < ?6 OR (m.at = ?6 AND (m.chat_id, m.id) > (?7, ?8)))
                 ORDER BY m.at DESC, m.chat_id, m.id LIMIT ?3",
            )?;
            let rows = q.query_map(params![query, acct, limit as i64, HIT.0, HIT.1, after.map(|a| a.0), after.map(|a| a.1), after.map(|a| a.2)], |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
            let mut who = Names::new(acct);
            let mut hit = |(json, chat_id, text): (String, String, String)| {
                let mut m: Message = serde_json::from_str(&json).ok()?;
                names::fill_message(&mut m, |id| who.name(c, id));
                Some(Hit { chat_id, id: m.id, at: m.created_at, from_name: m.from_name, mine: m.mine, text })
            };
            Ok(rows.into_iter().filter_map(&mut hit).collect())
        })
    }

    /// The page before a message, from what's cached.
    pub fn older(&self, acct: &str, chat_id: &str, before: &Before) -> Result<Window> {
        let messages = self.with(|c| {
            message_rows(
                c,
                "SELECT json FROM messages WHERE acct = ?1 AND chat_id = ?2 AND (at, id) < (?3, ?4) ORDER BY at DESC, id DESC LIMIT ?5",
                params![acct, chat_id, millis(&before.at), before.id, PAGE as i64],
            )
        })?;
        self.finish(acct, chat_id, messages)
    }

    /// `messages` came newest first; whether there's more is asked from the oldest of them.
    fn finish(&self, acct: &str, chat_id: &str, mut messages: Vec<Message>) -> Result<Window> {
        messages.reverse();
        let more = self.with(|c| {
            let complete: bool = c.query_row("SELECT complete FROM chats WHERE acct = ?1 AND id = ?2", [acct, chat_id], |r| r.get(0)).optional()?.unwrap_or(false);
            let Some(first) = messages.first() else { return Ok(!complete) };
            let earlier: bool = c.query_row(
                "SELECT EXISTS (SELECT 1 FROM messages WHERE acct = ?1 AND chat_id = ?2 AND (at, id) < (?3, ?4))",
                params![acct, chat_id, millis(&first.created_at), first.id],
                |r| r.get(0),
            )?;
            Ok(earlier || !complete)
        })?;
        if named_later(acct) {
            let mut who = Names::new(acct);
            self.with(|c| messages.iter_mut().try_for_each(|m| who.complete(c, chat_id, m)))?;
        }
        Ok(Window { messages, more })
    }

    pub fn known(&self, acct: &str, chat_id: &str) -> Result<Known> {
        self.with(|c| {
            let mark: Option<Option<String>> = c
                .query_row(
                    "SELECT watermark FROM chats WHERE acct = ?1 AND id = ?2 AND EXISTS (SELECT 1 FROM messages WHERE acct = ?1 AND chat_id = ?2)",
                    [acct, chat_id],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(mark.flatten().map_or(Known::Nothing, Known::UpTo))
        })
    }

    /// Everything that changed since the watermark. Changes to messages further back than
    /// what's cached are left out: a lone old message would look like the start of the chat.
    pub fn save_changes(&self, acct: &str, chat_id: &str, messages: &[Message], watermark: Option<&str>) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            let oldest: Option<i64> = tx.query_row("SELECT MIN(at) FROM messages WHERE acct = ?1 AND chat_id = ?2", [acct, chat_id], |r| r.get(0))?;
            let near: Vec<Message> = messages.iter().filter(|m| millis(&m.created_at) >= oldest).cloned().collect();
            save_messages(&tx, acct, chat_id, &near)?;
            commit_if_listed(tx.execute("UPDATE chats SET watermark = COALESCE(?3, watermark), checked_at = last_at WHERE acct = ?1 AND id = ?2", params![acct, chat_id, watermark])?, tx)
        })
    }

    /// The newest page, in place of whatever was cached: the two may not join up.
    pub fn replace(&self, acct: &str, chat_id: &str, messages: &[Message], watermark: Option<&str>, complete: bool) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            tx.execute("DELETE FROM messages WHERE acct = ?1 AND chat_id = ?2", [acct, chat_id])?;
            save_messages(&tx, acct, chat_id, messages)?;
            commit_if_listed(tx.execute("UPDATE chats SET watermark = ?3, checked_at = last_at, complete = ?4 WHERE acct = ?1 AND id = ?2", params![acct, chat_id, watermark, complete])?, tx)
        })
    }

    /// The page before everything cached.
    pub fn save_older(&self, acct: &str, chat_id: &str, messages: &[Message], complete: bool) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            save_messages(&tx, acct, chat_id, messages)?;
            commit_if_listed(tx.execute("UPDATE chats SET complete = ?3 WHERE acct = ?1 AND id = ?2", params![acct, chat_id, complete])?, tx)
        })
    }

    /// Which of these messages aren't here.
    pub fn missing(&self, acct: &str, chat_id: &str, ids: &[String]) -> Result<Vec<String>> {
        self.with(|c| {
            let mut q = c.prepare_cached("SELECT EXISTS (SELECT 1 FROM messages WHERE acct = ?1 AND chat_id = ?2 AND id = ?3)")?;
            let mut out = Vec::new();
            for id in ids {
                if !q.query_row([acct, chat_id, id], |r| r.get::<_, bool>(0))? {
                    out.push(id.clone());
                }
            }
            Ok(out)
        })
    }

    /// A chat's messages go further than its row in the list: Teams hadn't caught up there.
    pub fn list_is_behind(&self, acct: &str, chat_id: &str) -> Result<bool> {
        self.with(|c| {
            Ok(c.query_row(
                "SELECT EXISTS (SELECT 1 FROM chats c JOIN messages m ON m.acct = c.acct AND m.chat_id = c.id WHERE c.acct = ?1 AND c.id = ?2 AND m.at > c.last_at)",
                [acct, chat_id],
                |r| r.get(0),
            )?)
        })
    }

    pub fn edit_message(&self, acct: &str, chat_id: &str, id: &str, change: impl FnOnce(&mut Message)) -> Result<()> {
        self.with(|c| {
            let json: Option<String> = c.query_row("SELECT json FROM messages WHERE acct = ?1 AND chat_id = ?2 AND id = ?3", [acct, chat_id, id], |r| r.get(0)).optional()?;
            let Some(mut m) = json.and_then(|j| serde_json::from_str::<Message>(&j).ok()) else { return Ok(()) };
            change(&mut m);
            c.execute("UPDATE messages SET json = ?4, text = ?5 WHERE acct = ?1 AND chat_id = ?2 AND id = ?3", params![acct, chat_id, id, serde_json::to_string(&m)?, search_text(&m)])?;
            Ok(())
        })
    }

    /// Inbox chats with something new since their messages were fetched, latest first.
    pub fn stale(&self, acct: &str, limit: usize) -> Result<Vec<String>> {
        self.with(|c| {
            let mut q = c.prepare_cached(
                "SELECT id FROM chats WHERE acct = ?1 AND (done_at IS NULL OR COALESCE(theirs_at, 0) > done_at OR wake_at <= ?3) AND (checked_at IS NULL OR checked_at < last_at)
                 ORDER BY last_at DESC LIMIT ?2",
            )?;
            let ids = q.query_map(params![acct, limit as i64, super::now()], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            Ok(ids)
        })
    }

    /// Drops copies of messages from before `cutoff`. The chats stay, and load them again when
    /// asked.
    pub fn prune(&self, cutoff: i64) -> Result<usize> {
        self.with(|c| {
            let tx = c.transaction()?;
            tx.execute(&format!("UPDATE chats SET complete = 0 WHERE {COPIES} AND EXISTS (SELECT 1 FROM messages m WHERE m.acct = chats.acct AND m.chat_id = chats.id AND m.at < ?1)"), [cutoff])?;
            let n = tx.execute(&format!("DELETE FROM messages WHERE at < ?1 AND {COPIES}"), [cutoff])?;
            tx.commit()?;
            Ok(n)
        })
    }

    // ---------- drafts and unsent messages ----------

    pub fn set_draft(&self, acct: &str, chat_id: &str, draft: Option<&Value>) -> Result<()> {
        self.with(|c| {
            match draft {
                Some(d) => c.execute(&format!("INSERT OR REPLACE INTO drafts (acct, chat_id, json) SELECT ?1, ?2, ?3 WHERE {HERE}"), params![acct, chat_id, d.to_string()])?,
                None => c.execute("DELETE FROM drafts WHERE acct = ?1 AND chat_id = ?2", [acct, chat_id])?,
            };
            Ok(())
        })
    }

    /// Queues a message; the draft it was is gone in the same step.
    pub fn queue(&self, acct: &str, chat_id: &str, id: &str, out: &Outgoing, now: i64) -> Result<()> {
        self.put_in_outbox(acct, chat_id, id, out, now, true)
    }

    /// The same, for one that wasn't typed there: what was, stays.
    #[cfg(desktop)]
    pub fn queue_beside(&self, acct: &str, chat_id: &str, id: &str, out: &Outgoing, now: i64) -> Result<()> {
        self.put_in_outbox(acct, chat_id, id, out, now, false)
    }

    fn put_in_outbox(&self, acct: &str, chat_id: &str, id: &str, out: &Outgoing, now: i64, was_draft: bool) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            // `?2` is the account.
            let here = HERE.replace("?1", "?2");
            if tx.execute(&format!("INSERT INTO outbox (id, acct, chat_id, at, json, state) SELECT ?1, ?2, ?3, ?4, ?5, 'queued' WHERE {here}"), params![id, acct, chat_id, now, serde_json::to_string(out)?])? == 0 {
                return Err(AppError::Other("that account isn't here any more".into()));
            }
            if was_draft {
                tx.execute("DELETE FROM drafts WHERE acct = ?1 AND chat_id = ?2", [acct, chat_id])?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// Whether I've written in a chat, as far as its messages here go.
    #[cfg(desktop)]
    pub fn wrote_in(&self, acct: &str, chat_id: &str) -> Result<bool> {
        self.with(|c| Ok(c.query_row("SELECT EXISTS (SELECT 1 FROM messages WHERE acct = ?1 AND chat_id = ?2 AND json_extract(json, '$.mine'))", [acct, chat_id], |r| r.get(0))?))
    }

    /// Takes the next queued message to send, oldest first.
    pub fn take_queued(&self, acct: &str) -> Result<Option<Pending>> {
        self.with(|c| {
            let row = c
                .query_row(
                    "UPDATE outbox SET state = 'sending', error = NULL WHERE seq = (SELECT MIN(seq) FROM outbox WHERE acct = ?1 AND state = 'queued') RETURNING id, chat_id, at, state, error, json",
                    [acct],
                    pending_row,
                )
                .optional()?;
            Ok(row.flatten())
        })
    }

    /// Only a failed one goes again: a double click can't queue it twice. False when it never
    /// got into the outbox.
    pub fn retry(&self, acct: &str, id: &str) -> Result<bool> {
        self.with(|c| {
            c.execute("UPDATE outbox SET state = 'queued', error = NULL WHERE acct = ?1 AND id = ?2 AND state = 'failed'", [acct, id])?;
            Ok(c.query_row("SELECT EXISTS (SELECT 1 FROM outbox WHERE acct = ?1 AND id = ?2)", [acct, id], |r| r.get(0))?)
        })
    }

    pub fn discard(&self, acct: &str, id: &str) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM outbox WHERE acct = ?1 AND id = ?2 AND state = 'failed'", [acct, id])?;
            Ok(())
        })
    }

    pub fn failed(&self, id: &str, error: &str) -> Result<()> {
        self.with(|c| {
            c.execute("UPDATE outbox SET state = 'failed', error = ?2 WHERE id = ?1", [id, error])?;
            Ok(())
        })
    }

    /// It's in the chat now: Teams' copy takes the place of the one in the outbox.
    pub fn sent(&self, acct: &str, chat_id: &str, id: &str, m: &Message, preview: &str) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            tx.execute("DELETE FROM outbox WHERE id = ?1", [id])?;
            // Alone a copy would pass for the whole chat; with nothing cached the next look
            // fetches it. One there's no other copy of was stored by the service itself, or
            // couldn't be because the account has gone: then nothing of it may come back.
            let keep: bool = tx.query_row(&format!("SELECT {COPIES} AND EXISTS (SELECT 1 FROM messages WHERE acct = ?1 AND chat_id = ?2) FROM (SELECT ?1 AS acct)"), [acct, chat_id], |r| r.get(0))?;
            if keep {
                save_messages(&tx, acct, chat_id, std::slice::from_ref(m))?;
            }
            tx.commit()?;
            Ok(())
        })?;
        self.edit_chat(acct, chat_id, |c| {
            // An answer can be here before the confirmation of what it answers.
            if millis(&c.last_at) > millis(&m.created_at) {
                return;
            }
            c.preview = preview.into();
            c.preview_mine = true;
            c.preview_event = false;
            c.preview_from = None;
            c.last_at = m.created_at.clone();
            c.unread = false;
        })
    }

    // ---------- pictures ----------

    pub fn picture(&self, acct: &str, url: &str, now: i64) -> Result<Option<(String, Vec<u8>)>> {
        self.with(|c| Ok(c.query_row("UPDATE pictures SET used = ?3 WHERE acct = ?1 AND url = ?2 RETURNING kind, data", params![acct, url, now], |r| Ok((r.get(0)?, r.get(1)?))).optional()?))
    }

    pub fn save_picture(&self, acct: &str, url: &str, kind: &str, data: &[u8], now: i64) -> Result<()> {
        self.save_picture_within(acct, url, kind, data, now, PICTURE_BYTES)
    }

    fn save_picture_within(&self, acct: &str, url: &str, kind: &str, data: &[u8], now: i64, limit: i64) -> Result<()> {
        self.with(|c| {
            c.execute("INSERT OR REPLACE INTO pictures (acct, url, kind, data, used) VALUES (?1, ?2, ?3, ?4, ?5)", params![acct, url, kind, data, now])?;
            c.execute(
                &format!("DELETE FROM pictures WHERE rowid IN (SELECT rowid FROM (SELECT rowid, SUM(LENGTH(data)) OVER (ORDER BY used DESC, rowid DESC) AS total FROM pictures WHERE {COPIES}) WHERE total > ?1)"),
                [limit],
            )?;
            Ok(())
        })
    }
}

/// A message to look back from.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Before {
    pub id: String,
    pub at: String,
}

fn pending_row(r: &rusqlite::Row) -> rusqlite::Result<Option<Pending>> {
    let json: String = r.get(5)?;
    let (id, chat_id, at, state, error) = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
    Ok(serde_json::from_str(&json).ok().map(|out| Pending { id, chat_id, at, state, error, out }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "me@contoso.com";
    const DAY: i64 = 86_400_000;
    /// 2026-12-01T00:00:00Z
    const NOW: i64 = 1_796_083_200_000;

    fn at(ms: i64) -> String {
        chrono::DateTime::from_timestamp_millis(ms).unwrap().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }
    fn chat(id: &str, last: i64, mine: bool, unread: bool) -> Chat {
        Chat {
            id: id.into(),
            kind: "group".into(),
            title: id.into(),
            members: vec![],
            tenant_id: None,
            preview: "hi".into(),
            preview_from: None,
            preview_mine: mine,
            preview_event: false,
            last_at: at(last),
            unread,
            done: false,
            wake_at: None,
            read_at: None,
            muted: false,
            web_url: None,
        }
    }
    fn msg(id: i64) -> Message {
        Message {
            id: id.to_string(),
            from_id: None,
            from_name: "Sam".into(),
            mine: false,
            created_at: at(NOW + id),
            edited: false,
            deleted: false,
            html: format!("m{id}"),
            edit_text: None,
            event: None,
            quotes: vec![],
            attachments: vec![],
            reactions: vec![],
        }
    }
    fn msgs(ids: std::ops::Range<i64>) -> Vec<Message> {
        ids.map(msg).collect()
    }
    fn out(text: &str) -> Outgoing {
        Outgoing { text: text.into(), mentions: vec![], images: vec![], quote: None }
    }
    fn store() -> Store {
        Store::beside(None)
    }
    fn done(s: &Store, id: &str) -> bool {
        s.chat(ME, id).unwrap().unwrap().done
    }
    fn ids(w: &Window) -> Vec<i64> {
        w.messages.iter().map(|m| m.id.parse().unwrap()).collect()
    }

    #[test]
    fn a_first_look_puts_only_what_may_need_an_answer_in_the_inbox() {
        let s = store();
        let list = [chat("unread-old", NOW - 30 * DAY, false, true), chat("theirs", NOW - DAY, false, false), chat("mine", NOW - DAY, true, false), chat("old", NOW - 8 * DAY, false, false)];
        s.save_list(ME, &list, &[], NOW).unwrap();
        assert_eq!(["unread-old", "theirs", "mine", "old"].map(|c| done(&s, c)), [false, false, true, true]);
    }

    #[test]
    fn done_lasts_until_somebody_else_writes() {
        let s = store();
        s.save_list(ME, &[chat("a", NOW, false, true)], &[], NOW).unwrap();
        s.set_done(ME, "a", true).unwrap();
        assert!(done(&s, "a"));
        // The same list again, then something I wrote on my phone, then somebody joining.
        s.save_list(ME, &[chat("a", NOW, false, false)], &[], NOW).unwrap();
        s.save_list(ME, &[chat("a", NOW + 1, true, false)], &[], NOW).unwrap();
        s.save_list(ME, &[Chat { preview_event: true, ..chat("a", NOW + 2, false, false) }], &[], NOW).unwrap();
        assert!(done(&s, "a"));
        s.save_list(ME, &[chat("a", NOW + 3, false, true)], &[], NOW).unwrap();
        assert!(!done(&s, "a"));
        // Their message stays in mind when I answer: only done puts it away.
        s.save_list(ME, &[chat("a", NOW + 4, true, false)], &[], NOW).unwrap();
        assert!(!done(&s, "a"));
        s.set_done(ME, "a", true).unwrap();
        assert!(done(&s, "a"));
        s.set_done(ME, "a", false).unwrap();
        assert!(!done(&s, "a"));
        // Done covers what the open chat showed, even when the list was behind.
        s.replace(ME, "a", &[msg(9)], Some("w"), true).unwrap();
        s.set_done(ME, "a", true).unwrap();
        s.save_list(ME, &[chat("a", NOW + 9, false, true)], &[], NOW).unwrap();
        assert!(done(&s, "a"));
    }

    #[test]
    fn a_snoozed_chat_is_done_until_its_time_or_somebody_writes() {
        let s = store();
        let now = super::super::now();
        let get = |s: &Store| s.chat(ME, "a").unwrap().unwrap();
        s.save_list(ME, &[chat("a", NOW, false, true)], &[], NOW).unwrap();
        s.snooze(ME, "a", now + DAY).unwrap();
        assert_eq!((get(&s).done, get(&s).wake_at), (true, Some(now + DAY)));
        assert!(s.stale(ME, 10).unwrap().is_empty());
        // Its time comes. It says when, to be put on top.
        s.snooze(ME, "a", now - 1).unwrap();
        assert_eq!((get(&s).done, get(&s).wake_at), (false, Some(now - 1)));
        assert_eq!(s.stale(ME, 10).unwrap(), ["a"]);
        s.set_done(ME, "a", true).unwrap();
        assert_eq!((get(&s).done, get(&s).wake_at), (true, None));
        // Somebody writes first.
        s.snooze(ME, "a", now + DAY).unwrap();
        s.save_list(ME, &[chat("a", NOW + 1, false, true)], &[], NOW).unwrap();
        assert_eq!((get(&s).done, get(&s).wake_at), (false, None));
    }

    #[test]
    fn each_message_from_somebody_else_is_told_once_while_unread() {
        let s = store();
        let told = |since| s.tell(ME, since).unwrap().into_iter().map(|c| c.id).collect::<Vec<_>>();
        s.save_list(ME, &[chat("a", NOW, false, true), chat("b", NOW, false, true)], &[], NOW).unwrap();
        assert!(told(NOW).is_empty(), "what was there before isn't news");
        // Theirs, mine, one read on my phone already, and one in a chat I had put away.
        s.set_done(ME, "b", true).unwrap();
        s.save_list(ME, &[chat("a", NOW + 1, false, true), chat("mine", NOW + 1, true, false), chat("read", NOW + 1, false, false), chat("b", NOW + 2, false, true)], &[], NOW).unwrap();
        assert_eq!(told(NOW), ["a", "b"]);
        assert!(told(NOW).is_empty());
        s.save_list(ME, &[chat("a", NOW + 3, false, true)], &[], NOW).unwrap();
        assert_eq!(told(NOW), ["a"]);
    }

    #[test]
    fn a_muted_chat_is_quiet_unless_it_names_me() {
        let s = store();
        s.save_list(ME, &[chat("a", NOW, false, true)], &[], NOW).unwrap();
        s.set_muted(ME, "a", true).unwrap();
        assert!(s.chat(ME, "a").unwrap().unwrap().muted);
        s.save_list(ME, &[chat("a", NOW + 1, false, true)], &[], NOW).unwrap();
        assert!(s.chat(ME, "a").unwrap().unwrap().muted, "Teams' list doesn't undo it");
        s.replace(ME, "a", &[Message { html: "written out: &lt;at data-me&gt;".into(), ..msg(1) }], Some("w"), true).unwrap();
        assert!(s.tell(ME, NOW).unwrap().is_empty());
        s.save_list(ME, &[chat("a", NOW + 2, false, true)], &[], NOW).unwrap();
        s.save_changes(ME, "a", &[Message { html: "<at data-me=\"\">Me</at> look".into(), ..msg(2) }], None).unwrap();
        assert_eq!(s.tell(ME, NOW).unwrap().len(), 1);
        // Named before: that has been told.
        s.save_list(ME, &[chat("a", NOW + 3, false, true)], &[], NOW).unwrap();
        s.save_changes(ME, "a", &[msg(3)], None).unwrap();
        assert!(s.tell(ME, NOW).unwrap().is_empty());
    }

    #[test]
    fn a_snooze_reminds_once_unless_somebody_wrote_first() {
        let s = store();
        let woken = |at| s.woken(at).unwrap().into_iter().map(|c| c.1.id).collect::<Vec<_>>();
        s.save_list(ME, &[chat("a", NOW, false, true), chat("b", NOW, false, true)], &[], NOW).unwrap();
        s.snooze(ME, "a", NOW + 100).unwrap();
        s.snooze(ME, "b", NOW + 100).unwrap();
        s.save_list(ME, &[chat("b", NOW + 50, false, true)], &[], NOW).unwrap();
        assert!(woken(NOW + 99).is_empty());
        assert_eq!(woken(NOW + 100), ["a"]);
        assert!(woken(NOW + 200).is_empty());
        s.snooze(ME, "a", NOW + 300).unwrap();
        assert_eq!(woken(NOW + 300), ["a"]);
        // Never opened: looking doesn't make the file.
        let dir = std::env::temp_dir().join(format!("peetmail-chat-unused-{}", std::process::id()));
        let unused = Store::beside(Some(&dir.join("peetmail.db")));
        assert!(unused.woken(NOW).unwrap().is_empty());
        assert!(!dir.join("chat.db").exists());
    }

    #[test]
    fn what_teams_hasnt_caught_up_with_is_noticed() {
        let s = store();
        s.save_list(ME, &[chat("a", NOW + 1, false, true)], &[], NOW).unwrap();
        s.replace(ME, "a", &[msg(1)], Some("w"), true).unwrap();
        assert_eq!(s.missing(ME, "a", &["1".into(), "2".into()]).unwrap(), ["2"]);
        assert!(!s.list_is_behind(ME, "a").unwrap());
        s.save_changes(ME, "a", &[msg(2)], None).unwrap();
        assert!(s.list_is_behind(ME, "a").unwrap());
    }

    #[test]
    fn where_reading_stopped_is_the_latest_known_here_or_at_teams() {
        let s = store();
        let read_at = |s: &Store| s.chat(ME, "a").unwrap().unwrap().read_at;
        s.save_list(ME, &[Chat { read_at: Some(NOW - 5), ..chat("a", NOW, false, true) }], &[], NOW).unwrap();
        assert_eq!(read_at(&s), Some(NOW - 5));
        s.set_unread(ME, "a", false).unwrap();
        assert_eq!(read_at(&s), Some(NOW));
        s.set_unread(ME, "a", true).unwrap();
        assert_eq!(read_at(&s), Some(NOW - 1));
    }

    fn says(id: i64, html: &str) -> Message {
        Message { html: html.into(), ..msg(id) }
    }

    #[test]
    fn messages_are_found_by_their_words_and_only_while_they_say_them() {
        let s = store();
        for acct in [ME, "other@contoso.com"] {
            s.save_list(acct, &[chat("a", NOW, false, false)], &[], NOW).unwrap();
        }
        let file = Message { attachments: vec![super::super::model::Attachment { name: "Floor plan.pdf".into(), url: None, kept: false }], ..says(3, "") };
        s.replace(ME, "a", &[says(1, "<p>The <b>café</b> quote &amp; plan</p>"), says(2, "<p>Quoted again</p>"), file], Some("w"), true).unwrap();
        let find = |q: &str| s.search(ME, q, 10, None).unwrap().iter().map(|h| h.id.clone()).collect::<Vec<_>>();
        assert_eq!(find("quot"), ["2", "1"]);
        assert_eq!(find("plan CAFE"), ["1"]);
        assert_eq!(find("floor"), ["3"]);
        assert!(find("b").is_empty() && find("amp").is_empty() && find("  ").is_empty(), "markup isn't text");
        assert!(find("\"quote OR (").is_empty(), "query syntax is just text");
        assert_eq!(s.search(ME, "cafe", 1, None).unwrap()[0].text, "The \u{1}café\u{2} quote & plan");
        assert!(s.search("other@contoso.com", "quote", 10, None).unwrap().is_empty());

        s.save_changes(ME, "a", &[says(1, "<p>Edited</p>")], Some("w2")).unwrap();
        s.edit_message(ME, "a", "2", |m| m.deleted = true).unwrap();
        assert!(find("quot").is_empty());
        assert_eq!(find("edited"), ["1"]);
        s.forget(ME).unwrap();
        assert!(find("edited").is_empty());
    }

    #[test]
    fn a_found_message_opens_with_some_before_it() {
        let s = store();
        s.save_list(ME, &[chat("a", NOW, false, false)], &[], NOW).unwrap();
        s.replace(ME, "a", &msgs(1..101), Some("w"), true).unwrap();
        let w = s.around(ME, "a", "30").unwrap();
        assert_eq!((ids(&w)[0], *ids(&w).last().unwrap(), w.more), (15, 100, true));
        assert_eq!(ids(&s.around(ME, "a", "3").unwrap())[0], 1);
        // Gone since it was found: the chat opens as it would.
        assert_eq!(ids(&s.around(ME, "a", "999").unwrap()).len(), PAGE);
    }

    #[test]
    fn messages_from_before_there_was_a_search_are_found() {
        let mut c = Connection::open_in_memory().unwrap();
        c.execute_batch(MIGRATIONS[0]).unwrap();
        c.execute_batch(&format!("PRAGMA user_version = 1; PRAGMA application_id = {PARSER};")).unwrap();
        c.execute("INSERT INTO messages (acct, chat_id, id, at, json) VALUES (?1, 'a', '1', 1, ?2)", [ME, &serde_json::to_string(&says(1, "<p>Old words</p>")).unwrap()]).unwrap();
        prepare(&mut c).unwrap();
        let s = Store { path: None, conn: OnceLock::from(Mutex::new(c)), ..Store::beside(None) };
        assert_eq!(s.search(ME, "words", 10, None).unwrap().len(), 1);
        s.forget(ME).unwrap();
        assert!(s.search(ME, "words", 10, None).unwrap().is_empty());
    }

    #[test]
    fn reading_here_holds_until_the_next_message_whatever_teams_still_says() {
        let s = store();
        let unread = |s: &Store| s.chat(ME, "a").unwrap().unwrap().unread;
        s.save_list(ME, &[chat("a", NOW, false, true)], &[], NOW).unwrap();
        s.set_unread(ME, "a", false).unwrap();
        s.save_list(ME, &[chat("a", NOW, false, true)], &[], NOW).unwrap();
        assert!(!unread(&s));
        s.save_list(ME, &[chat("a", NOW + 1, false, true)], &[], NOW).unwrap();
        assert!(unread(&s));
        s.set_unread(ME, "a", false).unwrap();
        s.set_unread(ME, "a", true).unwrap();
        assert!(unread(&s));
    }

    #[test]
    fn a_chat_opens_with_a_page_and_goes_back_through_the_cache_then_teams() {
        let s = store();
        s.save_list(ME, &[chat("a", NOW, false, false)], &[], NOW).unwrap();
        assert!(matches!(s.window(ME, "a", None).unwrap(), Window { more: true, messages } if messages.is_empty()));
        s.replace(ME, "a", &msgs(100..150), Some("w"), false).unwrap();
        s.save_older(ME, "a", &msgs(50..100), false).unwrap();
        let w = s.window(ME, "a", None).unwrap();
        assert_eq!((ids(&w)[0], ids(&w).len(), w.more), (100, PAGE, true));
        let before = |w: &Window| Before { id: w.messages[0].id.clone(), at: w.messages[0].created_at.clone() };
        let w = s.older(ME, "a", &before(&w)).unwrap();
        assert_eq!((ids(&w)[0], ids(&w).len(), w.more), (50, PAGE, true));
        let w = s.older(ME, "a", &before(&w)).unwrap();
        assert!(w.messages.is_empty() && w.more, "Teams has more");
        s.save_older(ME, "a", &msgs(40..50), true).unwrap();
        let w = s.window(ME, "a", Some(&at(NOW + 40))).unwrap();
        assert_eq!((ids(&w).len(), w.more), (110, false));
    }

    #[test]
    fn changes_update_what_is_cached_and_never_leave_a_gap() {
        let s = store();
        s.save_list(ME, &[chat("a", NOW, false, false)], &[], NOW).unwrap();
        assert_eq!(s.known(ME, "a").unwrap(), Known::Nothing);
        s.replace(ME, "a", &msgs(10..12), Some("w1"), false).unwrap();
        assert_eq!(s.known(ME, "a").unwrap(), Known::UpTo("w1".into()));
        let edited = Message { html: "edited".into(), ..msg(10) };
        s.save_changes(ME, "a", &[edited, msg(12), msg(3)], Some("w2")).unwrap();
        let w = s.window(ME, "a", None).unwrap();
        assert_eq!(ids(&w), vec![10, 11, 12], "3 is further back than the cache reaches");
        assert_eq!(w.messages[0].html, "edited");
        assert_eq!(s.known(ME, "a").unwrap(), Known::UpTo("w2".into()));
    }

    #[test]
    fn only_inbox_chats_with_something_new_are_fetched_ahead() {
        let s = store();
        s.save_list(ME, &[chat("a", NOW, false, true), chat("b", NOW - 1, false, true), chat("c", NOW - 2, true, false)], &[], NOW).unwrap();
        assert_eq!(s.stale(ME, 10).unwrap(), ["a", "b"]);
        s.replace(ME, "a", &[msg(0)], Some("w"), true).unwrap();
        assert_eq!(s.stale(ME, 10).unwrap(), ["b"]);
        s.save_list(ME, &[chat("a", NOW + 5, false, true)], &[], NOW).unwrap();
        assert_eq!(s.stale(ME, 10).unwrap(), ["a", "b"]);
    }

    #[test]
    fn old_messages_go_and_can_be_loaded_again() {
        let s = store();
        s.save_list(ME, &[chat("a", NOW, false, false)], &[], NOW).unwrap();
        s.replace(ME, "a", &msgs(1..11), Some("w"), true).unwrap();
        assert_eq!(s.prune(NOW + 6).unwrap(), 5);
        let w = s.window(ME, "a", None).unwrap();
        assert_eq!((ids(&w)[0], w.more), (6, true));
        assert_eq!(s.prune(NOW + 6).unwrap(), 0);
    }

    #[test]
    fn a_message_there_is_no_other_copy_of_is_never_dropped() {
        let s = store();
        const ONLY: &str = "whatsapp:61400000000";
        for acct in [ME, ONLY] {
            s.save_list(acct, &[chat("a", NOW, false, false)], &[], NOW).unwrap();
            s.replace(acct, "a", &msgs(1..11), None, true).unwrap();
        }
        let kept = |acct| s.window(acct, "a", None).map(|w| (w.messages.len(), w.more)).unwrap();
        assert_eq!(s.prune(NOW + 6).unwrap(), 5);
        assert_eq!((kept(ME), kept(ONLY)), ((5, true), (10, false)));
        // One that's sent is the service's to store: if it didn't, the account may be gone.
        s.save_list(ONLY, &[chat("new", NOW, false, false)], &[], NOW).unwrap();
        s.sent(ONLY, "new", "local", &msgs(1..2)[0], "hi").unwrap();
        assert!(s.window(ONLY, "new", None).unwrap().messages.is_empty());
        // Nor is a picture dropped that Teams' have crowded out.
        for (acct, used) in [(ONLY, 1), (ME, 2), (ME, 3)] {
            s.save_picture_within(acct, &used.to_string(), "image/png", &[0; 10], used, 15).unwrap();
        }
        let has = |acct, url| s.picture(acct, url, NOW).unwrap().is_some();
        assert_eq!((has(ONLY, "1"), has(ME, "2"), has(ME, "3")), (true, false, true));
        // The next start finds messages an older version understood differently.
        s.with(|c| {
            c.pragma_update(None, "application_id", PARSER - 1)?;
            prepare(c)
        })
        .unwrap();
        assert_eq!((kept(ME), kept(ONLY)), ((0, true), (10, false)));
    }

    #[test]
    fn unsent_messages_go_in_order_and_survive_a_restart_as_failed() {
        let dir = std::env::temp_dir().join(format!("peetmail-chat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mail = dir.join("peetmail.db");
        let s = Store::beside(Some(&mail));
        s.save_list(ME, &[chat("a", NOW, false, false)], &[], NOW).unwrap();
        s.replace(ME, "a", &[msg(1)], Some("w"), true).unwrap();
        s.set_draft(ME, "a", Some(&serde_json::json!({ "text": "one" }))).unwrap();
        s.queue(ME, "a", "l1", &out("one"), NOW).unwrap();
        s.queue(ME, "a", "l2", &out("two"), NOW).unwrap();
        s.queue(ME, "a", "l3", &out("three"), NOW).unwrap();
        assert!(s.start(ME).unwrap().drafts.is_empty());
        assert_eq!(s.take_queued(ME).unwrap().unwrap().id, "l1");
        s.sent(ME, "a", "l1", &Message { mine: true, ..msg(2) }, "one").unwrap();
        assert_eq!(s.take_queued(ME).unwrap().unwrap().id, "l2");
        drop(s);

        let s = Store::beside(Some(&mail));
        let start = s.start(ME).unwrap();
        assert_eq!(start.outbox.iter().map(|p| (p.id.as_str(), p.state.as_str(), p.out.text.as_str())).collect::<Vec<_>>(), [("l2", "failed", "two"), ("l3", "failed", "three")]);
        assert!(start.outbox[0].error.as_deref().unwrap().contains("Check it isn't in the chat"));
        assert_eq!((start.chats[0].preview.as_str(), start.chats[0].preview_mine), ("one", true));
        assert_eq!(ids(&s.window(ME, "a", None).unwrap()), vec![1, 2]);
        assert!(s.take_queued(ME).unwrap().is_none(), "nothing goes by itself");
        assert!(s.retry(ME, "l3").unwrap() && !s.retry(ME, "never queued").unwrap());
        assert_eq!(s.take_queued(ME).unwrap().unwrap().id, "l3");
        s.discard(ME, "l3").unwrap();
        s.discard(ME, "l2").unwrap();
        assert_eq!(s.start(ME).unwrap().outbox.len(), 1, "one being sent can't be discarded");
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn signing_out_leaves_nothing_and_touches_no_other_account() {
        let s = store();
        for acct in [ME, "other@contoso.com"] {
            s.set_my_id(acct, "id").unwrap();
            s.save_list(acct, &[chat("a", NOW, false, false)], &[], NOW).unwrap();
            s.replace(acct, "a", &[msg(1)], Some("w"), true).unwrap();
            s.set_draft(acct, "a", Some(&serde_json::json!({}))).unwrap();
            s.save_picture(acct, "u", "image/png", b"x", NOW).unwrap();
        }
        s.forget(ME).unwrap();
        s.replace(ME, "a", &[msg(1)], Some("w"), true).unwrap(); // one that was on its way
        assert!(s.my_id(ME).unwrap().is_none() && s.chats(ME).unwrap().is_empty() && s.picture(ME, "u", NOW).unwrap().is_none());
        assert!(s.start(ME).unwrap().drafts.is_empty() && s.window(ME, "a", None).unwrap().messages.is_empty());
        assert_eq!(s.chats("other@contoso.com").unwrap().len(), 1);
        assert_eq!(s.window("other@contoso.com", "a", None).unwrap().messages.len(), 1);
    }

    #[test]
    fn a_hidden_chat_goes_and_a_new_one_starts_in_the_inbox() {
        let s = store();
        s.add_chat(ME, &Chat { preview: String::new(), ..chat("new", NOW, false, false) }).unwrap();
        s.save_list(ME, &[chat("a", NOW, false, false)], &[], NOW).unwrap();
        assert!(!done(&s, "new"));
        s.save_list(ME, &[], &["a".into()], NOW).unwrap();
        assert!(s.chat(ME, "a").unwrap().is_none());
    }

    #[test]
    fn pictures_keep_to_their_limit_dropping_the_least_recently_seen() {
        let s = store();
        let put = |url: &str, now| s.save_picture_within(ME, url, "image/png", &[0; 10], now, 25).unwrap();
        put("a", 1);
        put("b", 2);
        assert!(s.picture(ME, "a", 3).unwrap().is_some());
        put("c", 4);
        assert!(s.picture(ME, "b", 5).unwrap().is_none());
        assert!(s.picture(ME, "a", 5).unwrap().is_some() && s.picture(ME, "c", 5).unwrap().is_some());
    }

    #[test]
    fn a_file_from_a_newer_version_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("peetmail-chat-newer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("chat.db");
        Connection::open(&file).unwrap().pragma_update(None, "user_version", 99).unwrap();
        let s = Store::beside(Some(&dir.join("peetmail.db")));
        s.save_list(ME, &[chat("a", NOW, false, false)], &[], NOW).unwrap();
        assert_eq!(s.chats(ME).unwrap().len(), 1);
        drop(s);
        assert_eq!(Connection::open(&file).unwrap().query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), 99);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
