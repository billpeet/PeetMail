//! SQLite cache. One connection behind a mutex is enough for Phase 0:
//! every query here is an indexed lookup that takes microseconds.

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use crate::error::{AppError, Result};

pub(crate) const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_init.sql"),
    include_str!("../migrations/0002_outbox_search.sql"),
    include_str!("../migrations/0003_recent_opens.sql"),
    include_str!("../migrations/0004_calendar.sql"),
    include_str!("../migrations/0005_event_series.sql"),
    include_str!("../migrations/0006_meeting_messages.sql"),
    include_str!("../migrations/0007_snooze.sql"),
    include_str!("../migrations/0008_message_invites.sql"),
    include_str!("../migrations/0009_account_app.sql"),
    include_str!("../migrations/0010_outbox_series.sql"),
    include_str!("../migrations/0011_draft_files.sql"),
    include_str!("../migrations/0012_drafts.sql"),
    include_str!("../migrations/0013_draft_sync.sql"),
    include_str!("../migrations/0014_settings_items.sql"),
    include_str!("../migrations/0015_outbox_ids.sql"),
    include_str!("../migrations/0016_search_cache.sql"),
    include_str!("../migrations/0017_settings_sync.sql"),
    include_str!("../migrations/0018_account_items.sql"),
    include_str!("../migrations/0019_invite_recurrence_id.sql"),
    include_str!("../migrations/0020_event_reminders.sql"),
    include_str!("../migrations/0021_custom_folders.sql"),
    include_str!("../migrations/0022_ids_never_reused.sql"),
    include_str!("../migrations/0023_folders_cut_off.sql"),
    include_str!("../migrations/0024_mailing_lists.sql"),
    include_str!("../migrations/0025_followups.sql"),
    include_str!("../migrations/0026_outbox_server_draft.sql"),
    include_str!("../migrations/0027_list_folders_again.sql"),
    include_str!("../migrations/0028_mail_partly_checked.sql"),
    include_str!("../migrations/0029_events_outside.sql"),
    include_str!("../migrations/0030_pictures.sql"),
    include_str!("../migrations/0031_draft_file_remote.sql"),
    include_str!("../migrations/0032_saved_contacts.sql"),
    include_str!("../migrations/0033_shared_mailboxes.sql"),
    include_str!("../migrations/0034_google_calendars.sql"),
    include_str!("../migrations/0035_gmail_labels.sql"),
    include_str!("../migrations/0036_agent_steps.sql"),
    include_str!("../migrations/0037_agent_step_chats.sql"),
];

pub struct Db {
    conn: Mutex<Connection>,
    /// The file, for checks that use their own connection (None in memory).
    path: Option<std::path::PathBuf>,
    /// The schema this run migrated from, if it migrated (health.rs checks the result).
    migrated_from: Option<i64>,
}

/// Pre-migration backups kept next to the database (`peetmail.db.v<schema>.bak`).
const BACKUPS_KEPT: usize = 2;

impl Db {
    /// Opens (or creates) the database and brings its schema up to date. A database from a
    /// newer build is refused rather than half-understood, and an existing database is
    /// copied aside before any migration runs, so a bad migration can be undone by hand.
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let known = MIGRATIONS.len() as i64;
        if version > known {
            return Err(AppError::Other(format!(
                "This mailbox cache was written by a newer version of PeetMail (schema {version}; this version knows up to {known}). \
                 Install the latest PeetMail to open it."
            )));
        }
        let migrating = version > 0 && version < known;
        if migrating {
            backup_before_migrating(&conn, path, version);
        }
        let mut db = Self::init(conn)?;
        db.path = Some(path.to_path_buf());
        db.migrated_from = migrating.then_some(version);
        Ok(db)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn migrated_from(&self) -> Option<i64> {
        self.migrated_from
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA temp_store = MEMORY;",
        )?;
        migrate(&mut conn)?;
        Ok(Self { conn: Mutex::new(conn), path: None, migrated_from: None })
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let mut conn = self.conn.lock().unwrap_or_else(|poisoned| {
            // A bug panicked while holding the connection. Its transaction rolled back as the
            // panic unwound, so the connection itself is fine: keep going rather than panicking
            // on every later call (which, inside a WebView2 callback, aborts the whole app).
            log::error!("database lock was poisoned by a panic; recovering");
            self.conn.clear_poison();
            let conn = poisoned.into_inner();
            if !conn.is_autocommit() {
                let _ = conn.execute_batch("ROLLBACK");
            }
            conn
        });
        f(&mut conn)
    }
}

/// Copies the database to `<name>.v<schema>.bak` and keeps only the newest few. `VACUUM INTO`
/// writes a consistent copy even with WAL pages not yet checkpointed. A failed backup is
/// logged, not fatal: refusing to start would be worse than migrating without one.
fn backup_before_migrating(conn: &Connection, path: &Path, version: i64) {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else { return };
    let backup = dir.join(format!("{name}.v{version}.bak"));
    let _ = std::fs::remove_file(&backup);
    match conn.execute("VACUUM INTO ?1", [backup.to_string_lossy()]) {
        Ok(_) => log::info!("backed up the database (schema {version}) before migrating"),
        Err(e) => log::error!("couldn't back up the database before migrating: {e}"),
    }
    prune_backups(dir, name, BACKUPS_KEPT);
}

fn prune_backups(dir: &Path, name: &str, keep: usize) {
    let prefix = format!("{name}.v");
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut backups: Vec<(i64, std::path::PathBuf)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let file = e.file_name().into_string().ok()?;
            let v = file.strip_prefix(&prefix)?.strip_suffix(".bak")?.parse().ok()?;
            Some((v, e.path()))
        })
        .collect();
    backups.sort_by_key(|b| std::cmp::Reverse(b.0));
    for (_, old) in backups.into_iter().skip(keep) {
        let _ = std::fs::remove_file(old);
    }
}

fn migrate(conn: &mut Connection) -> Result<()> {
    migrate_to(conn, MIGRATIONS.len())
}

fn migrate_to(conn: &mut Connection, target: usize) -> Result<()> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    for (i, sql) in MIGRATIONS.iter().enumerate().take(target).skip(version as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    Ok(())
}

// ---------- settings ----------

pub fn get_setting(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0))
        .optional()?)
}

/// Saves a setting. A real change to a synced one is recorded for settings sync (sync/store.rs);
/// writing the value it already has changes nothing.
pub fn set_setting(conn: &Connection, key: &str, value: &str) -> Result<()> {
    let scope = crate::sync::scope(key);
    debug_assert!(scope.is_some(), "setting {key:?} isn't classified as synced or local in sync/mod.rs");
    if get_setting(conn, key)?.as_deref() == Some(value) {
        return Ok(());
    }
    write_setting_unsynced(conn, key, value)?;
    if scope == Some(crate::sync::Scope::Synced) {
        crate::sync::store::touch(conn, key, false)?;
    }
    Ok(())
}

pub fn delete_setting(conn: &Connection, key: &str) -> Result<()> {
    let removed = conn.execute("DELETE FROM settings WHERE key = ?1", [key])? > 0;
    if removed && crate::sync::scope(key) == Some(crate::sync::Scope::Synced) {
        crate::sync::store::touch(conn, key, true)?;
    }
    Ok(())
}

/// Writes a setting without recording it for sync: for values that came from the server.
pub fn write_setting_unsynced(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub fn delete_setting_unsynced(conn: &Connection, key: &str) -> Result<()> {
    conn.execute("DELETE FROM settings WHERE key = ?1", [key])?;
    Ok(())
}

/// Every setting whose key starts with `prefix`, as (key without the prefix, value), by key.
pub fn settings_with_prefix(conn: &Connection, prefix: &str) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare("SELECT key, value FROM settings WHERE substr(key, 1, ?2) = ?1 ORDER BY key")?;
    let rows = stmt
        .query_map(params![prefix, prefix.chars().count() as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.into_iter().map(|(k, v)| (k[prefix.len()..].to_string(), v)).collect())
}

// ---------- models ----------

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: i64,
    pub provider: String,
    pub email: String,
    pub display_name: Option<String>,
    /// False when the account has no usable tokens, e.g. after the client ID changed.
    pub signed_in: bool,
    /// The OAuth app it signed in with: "builtin" or "custom".
    pub oauth_app: String,
    /// A shared mailbox (shared_mailboxes.rs): the account it's opened with.
    pub shared_via: Option<i64>,
    /// New mail in it is announced, if Settings says so for mail at all. A shared mailbox's
    /// isn't until that's asked for.
    pub notify: bool,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Folder {
    pub id: i64,
    pub account_id: i64,
    pub remote_id: String,
    pub role: Option<String>,
    pub name: String,
    pub delta_link: Option<String>,
    pub last_synced_at: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRow {
    pub message_id: i64,
    pub account_id: i64,
    pub conversation_id: String,
    pub subject: String,
    pub from_name: Option<String>,
    pub from_address: Option<String>,
    pub received_at: String,
    pub preview: String,
    pub message_count: i64,
    pub unread_count: i64,
    pub is_flagged: bool,
    pub has_attachments: bool,
    /// What the list sorts by: received_at, or the wake time of a snooze.
    pub sort_at: String,
    /// Back from a snooze (sorted by its wake time, not its date).
    pub reminder: bool,
    /// Back because nobody replied (followups.rs).
    pub no_reply: bool,
    /// Who your mail in it went to ("Priya Nair +2"): in Sent, and when nobody has replied yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent_to: Option<String>,
    /// The Gmail labels its mail has (labels.rs).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<i64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageRow {
    pub id: i64,
    pub subject: String,
    pub from_name: Option<String>,
    pub from_address: Option<String>,
    pub to: serde_json::Value,
    pub cc: serde_json::Value,
    pub received_at: String,
    pub preview: String,
    pub is_read: bool,
    pub has_attachments: bool,
    pub is_flagged: bool,
    /// Role of the folder holding this copy (inbox, sentitems, archive, ...).
    pub folder_role: String,
    /// "message", or "eventMessage" for meeting invites and responses.
    pub message_type: String,
    /// meetingRequest | meetingCancelled | meetingAccepted | meetingTenativelyAccepted | meetingDeclined
    pub meeting_message_type: Option<String>,
    /// Its Gmail labels (labels.rs).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<i64>,
}

/// Fields from one Graph message. `None` means "not in this delta page",
/// so the upsert keeps the cached value.
#[derive(Debug, Default)]
pub struct MessageUpsert {
    pub remote_id: String,
    pub conversation_id: Option<String>,
    pub subject: Option<String>,
    pub from_name: Option<String>,
    pub from_address: Option<String>,
    pub to_json: Option<String>,
    pub cc_json: Option<String>,
    pub received_at: Option<String>,
    pub preview: Option<String>,
    pub is_read: Option<bool>,
    pub is_flagged: Option<bool>,
    pub has_attachments: Option<bool>,
    pub importance: Option<String>,
    pub inference: Option<String>,
    pub message_type: Option<String>,
    pub meeting_message_type: Option<String>,
    /// Gmail: the ids of the user's labels on it.
    pub labels: Option<Vec<String>>,
}

// ---------- accounts ----------

pub fn list_accounts(conn: &Connection) -> Result<Vec<Account>> {
    let mut stmt = conn.prepare(
        "SELECT id, provider, email, display_name, id IN (SELECT id FROM signed_in), oauth_app, shared_via FROM accounts ORDER BY id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Account {
            id: r.get(0)?,
            provider: r.get(1)?,
            email: r.get(2)?,
            display_name: r.get(3)?,
            signed_in: r.get(4)?,
            oauth_app: r.get(5)?,
            shared_via: r.get(6)?,
            notify: true,
        })
    })?;
    let mut accounts = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    for a in accounts.iter_mut().filter(|a| a.shared_via.is_some()) {
        a.notify = crate::shared_mailboxes::stored(conn, &a.email)?.is_some_and(|s| s.notify);
    }
    Ok(accounts)
}

/// The number a new account gets: never one a removed account had (see delete_account).
const NEXT_ACCOUNT_ID: &str = "MAX(COALESCE((SELECT MAX(id) FROM accounts), 0), COALESCE((SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'account_id_floor'), 0)) + 1";

/// Saves a sign-in: a new account, or the one with that address, which keeps its mail. A shared
/// mailbox you sign in to yourself becomes an account of its own.
pub fn upsert_account(
    conn: &Connection,
    provider: &str,
    email: &str,
    display_name: Option<&str>,
    token_blob: &[u8],
) -> Result<Account> {
    // However either is capitalized: the address was typed for a shared mailbox.
    let here: Option<(String, String)> =
        conn.query_row("SELECT provider, email FROM accounts WHERE email = ?1 COLLATE NOCASE", [email], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    // Its mail is the other provider's, and would be asked for with this one's sign-in.
    if let Some((other, _)) = here.as_ref().filter(|(p, _)| p != provider) {
        let other = if other == "google" { "Google" } else { "Microsoft" };
        return Err(AppError::Other(format!("{email} is already in PeetMail as a {other} mailbox. Remove that one under Settings → Accounts first.")));
    }
    let email = here.as_ref().map_or(email, |(_, e)| e.as_str());
    let (id, oauth_app): (i64, String) = conn.query_row(
        &format!("INSERT INTO accounts (id, provider, email, display_name, token_blob)
         VALUES ({NEXT_ACCOUNT_ID}, ?1, ?2, ?3, ?4)
         ON CONFLICT (email) DO UPDATE SET display_name = excluded.display_name, token_blob = excluded.token_blob, shared_via = NULL
         RETURNING id, oauth_app"),
        params![provider, email, display_name, token_blob],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
    )?;
    Ok(Account {
        id,
        provider: provider.into(),
        email: email.into(),
        display_name: display_name.map(Into::into),
        signed_in: true,
        oauth_app,
        shared_via: None,
        notify: true,
    })
}

/// Adds a shared mailbox, opened with the account `owner`. Returns its id.
pub fn insert_shared_account(conn: &Connection, owner: i64, email: &str, display_name: Option<&str>) -> Result<i64> {
    Ok(conn.query_row(
        &format!("INSERT INTO accounts (id, provider, email, display_name, oauth_app, shared_via)
         SELECT {NEXT_ACCOUNT_ID}, provider, ?2, ?3, oauth_app, id FROM accounts WHERE id = ?1 AND shared_via IS NULL RETURNING id"),
        params![owner, email, display_name],
        |r| r.get(0),
    )?)
}

/// The account whose sign-in an account uses: its own, or a shared mailbox's owner's.
pub fn signs_in_as(conn: &Connection, account_id: i64) -> Result<i64> {
    let id = conn.prepare_cached("SELECT COALESCE(shared_via, id) FROM accounts WHERE id = ?1")?.query_row([account_id], |r| r.get(0)).optional()?;
    Ok(id.unwrap_or(account_id))
}

/// The address of a shared mailbox. None for an account of your own.
pub fn shared_address(conn: &Connection, account_id: i64) -> Result<Option<String>> {
    Ok(conn.prepare_cached("SELECT email FROM accounts WHERE id = ?1 AND shared_via IS NOT NULL")?.query_row([account_id], |r| r.get(0)).optional()?)
}

/// Records which OAuth app an account signed in with ("builtin" or "custom").
pub fn set_account_app(conn: &Connection, account_id: i64, app: &str) -> Result<()> {
    conn.execute("UPDATE accounts SET oauth_app = ?2 WHERE id = ?1", params![account_id, app])?;
    Ok(())
}

/// An account's provider and OAuth app.
pub fn account_app(conn: &Connection, account_id: i64) -> Result<(String, String)> {
    Ok(conn.query_row("SELECT provider, oauth_app FROM accounts WHERE id = ?1", [account_id], |r| Ok((r.get(0)?, r.get(1)?)))?)
}

pub fn get_token_blob(conn: &Connection, account_id: i64) -> Result<Option<Vec<u8>>> {
    Ok(conn
        .query_row("SELECT token_blob FROM accounts WHERE id = ?1", [account_id], |r| r.get(0))
        .optional()?
        .flatten())
}

pub fn set_token_blob(conn: &Connection, account_id: i64, blob: &[u8]) -> Result<()> {
    conn.execute("UPDATE accounts SET token_blob = ?2 WHERE id = ?1", params![account_id, blob])?;
    Ok(())
}

/// Tokens are bound to the client ID that issued them, so changing an app's ID invalidates
/// the tokens of the accounts that signed in with it (and only those). Cached mail is kept
/// and reattached when the same mailbox signs in again.
pub fn clear_app_tokens(conn: &Connection, provider: &str, app: &str) -> Result<()> {
    conn.execute("UPDATE accounts SET token_blob = NULL WHERE provider = ?1 AND oauth_app = ?2", [provider, app])?;
    Ok(())
}

/// "microsoft" or "google".
pub fn account_provider(conn: &Connection, account_id: i64) -> Result<String> {
    Ok(conn
        .query_row("SELECT provider FROM accounts WHERE id = ?1", [account_id], |r| r.get(0))
        .optional()?
        .unwrap_or_else(|| "microsoft".into()))
}

/// Removes an account, and the shared mailboxes opened with it.
pub fn delete_account(conn: &Connection, account_id: i64) -> Result<()> {
    let shared: Vec<i64> = conn.prepare("SELECT id FROM accounts WHERE shared_via = ?1")?.query_map([account_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    for id in shared {
        delete_account(conn, id)?;
    }
    // Its number isn't given out again: what's still under way for it, or on screen in the chat
    // window, mustn't become another account's.
    conn.execute(
        "INSERT INTO settings (key, value) SELECT 'account_id_floor', MAX(id) FROM accounts WHERE true
         ON CONFLICT (key) DO UPDATE SET value = MAX(CAST(value AS INTEGER), CAST(excluded.value AS INTEGER))",
        [],
    )?;
    conn.execute("DELETE FROM accounts WHERE id = ?1", [account_id])?;
    // It could be, before that: a later account mustn't inherit this one's labels, folders or
    // place in the history.
    for prefix in crate::sync::LOCAL_PREFIXES {
        delete_setting(conn, &format!("{prefix}{account_id}"))?;
    }
    Ok(())
}

// ---------- folders ----------

const FOLDER_COLS: &str = "id, account_id, remote_id, role, name, delta_link, last_synced_at";

fn folder_from_row(r: &rusqlite::Row) -> rusqlite::Result<Folder> {
    Ok(Folder {
        id: r.get(0)?,
        account_id: r.get(1)?,
        remote_id: r.get(2)?,
        role: r.get(3)?,
        name: r.get(4)?,
        delta_link: r.get(5)?,
        last_synced_at: r.get(6)?,
    })
}

pub fn list_folders(conn: &Connection, account_id: i64) -> Result<Vec<Folder>> {
    let mut stmt = conn.prepare(&format!("SELECT {FOLDER_COLS} FROM folders WHERE account_id = ?1 ORDER BY id"))?;
    let rows = stmt.query_map([account_id], folder_from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn folder_by_role(conn: &Connection, account_id: i64, role: &str) -> Result<Option<Folder>> {
    Ok(conn
        .query_row(
            &format!("SELECT {FOLDER_COLS} FROM folders WHERE account_id = ?1 AND role = ?2"),
            params![account_id, role],
            folder_from_row,
        )
        .optional()?)
}

/// SQL for a new folder's row id: above every one so far, deleted ones included (0022).
const NEW_FOLDER_ID: &str = "(SELECT MAX(COALESCE((SELECT MAX(id) FROM folders), 0),
    COALESCE((SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'folder_id_floor'), 0)) + 1)";

pub fn insert_folder(conn: &Connection, account_id: i64, remote_id: &str, role: &str, name: &str) -> Result<Folder> {
    conn.execute(
        &format!(
            "INSERT INTO folders (id, account_id, remote_id, role, name) VALUES ({NEW_FOLDER_ID}, ?1, ?2, ?3, ?4)
             ON CONFLICT (account_id, remote_id) DO UPDATE SET role = excluded.role, name = excluded.name"
        ),
        params![account_id, remote_id, role, name],
    )?;
    Ok(folder_by_role(conn, account_id, role)?.expect("folder just inserted"))
}

/// A folder as the server lists it (mail_folders.rs).
#[derive(Debug, Clone, PartialEq)]
pub struct ListedFolder {
    pub remote_id: String,
    pub name: String,
    pub parent_path: String,
    pub total: i64,
    pub unread: i64,
}

/// Adds a well-known folder that isn't synced (Drafts, Outbox...), so it's never taken for a
/// custom one.
pub fn note_system_folder(conn: &Connection, account_id: i64, remote_id: &str, role: &str) -> Result<()> {
    conn.execute("DELETE FROM folders WHERE account_id = ?1 AND remote_id = ?2 AND role IS NULL", params![account_id, remote_id])?;
    conn.execute(
        &format!("INSERT INTO folders (id, account_id, remote_id, role, name) VALUES ({NEW_FOLDER_ID}, ?1, ?2, ?3, ?3) ON CONFLICT (account_id, remote_id) DO NOTHING"),
        params![account_id, remote_id, role],
    )?;
    Ok(())
}

/// An account's custom folders.
pub fn custom_folders(conn: &Connection, account_id: i64) -> Result<Vec<Folder>> {
    Ok(list_folders(conn, account_id)?.into_iter().filter(|f| f.role.is_none()).collect())
}

/// What storing the server's folder list came to.
#[derive(Debug, Default)]
pub struct FolderChanges {
    /// Folders whose messages need a sync, with the counts to note once it's done.
    pub due: Vec<(Folder, i64, i64)>,
    /// Rows of folders that are gone from the server.
    pub gone: Vec<i64>,
    /// Folders were added or renamed.
    pub changed: bool,
}

/// A folder is synced this often even when its counts stay the same: a flag set elsewhere, or
/// one message in and another out, doesn't show in them.
const FOLDER_STALE_MINUTES: i64 = 15;
/// Most folders synced for that reason alone in one go, longest ago first.
const FOLDER_STALE_BATCH: usize = 10;

/// Stores an account's custom folders as the server lists them (all of them) and says which
/// need their messages synced.
pub fn store_custom_folders(conn: &mut Connection, account_id: i64, listed: &[ListedFolder]) -> Result<FolderChanges> {
    let tx = conn.transaction()?;
    let mut out = FolderChanges::default();
    let mut stale = Vec::new();
    let kept: std::collections::HashSet<&str> = listed.iter().map(|l| l.remote_id.as_str()).collect();
    for f in custom_folders(&tx, account_id)? {
        if kept.contains(f.remote_id.as_str()) {
            tx.execute("UPDATE folders SET gone_at = NULL WHERE id = ?1 AND gone_at IS NOT NULL", [f.id])?;
        } else {
            tx.execute("UPDATE folders SET gone_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now') WHERE id = ?1 AND gone_at IS NULL", [f.id])?;
            out.gone.push(f.id);
        }
    }
    // A deleted folder's mail may have been moved out first, to any of them, without changing
    // its counts: each is synced once more before that mail is dropped.
    let last_gone: Option<String> = tx.query_row("SELECT MAX(gone_at) FROM folders WHERE account_id = ?1", [account_id], |r| r.get(0))?;
    for l in listed {
        out.changed |= tx.execute(
            &format!(
                "INSERT INTO folders (id, account_id, remote_id, role, name, parent_path, added_at)
                 VALUES ({NEW_FOLDER_ID}, ?1, ?2, NULL, ?3, ?4, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
                 ON CONFLICT (account_id, remote_id) DO UPDATE SET name = excluded.name, parent_path = excluded.parent_path
                 WHERE name <> excluded.name OR parent_path <> excluded.parent_path"
            ),
            params![account_id, l.remote_id, l.name, l.parent_path],
        )? > 0;
        let (folder, seen, old, may_have_more): (Folder, (Option<i64>, Option<i64>), bool, bool) = tx.query_row(
            &format!(
                "SELECT {FOLDER_COLS}, seen_total, seen_unread,
                        COALESCE(last_synced_at < strftime('%Y-%m-%dT%H:%M:%SZ', 'now', ?3), 0),
                        COALESCE(last_synced_at <= ?4, 0)
                 FROM folders WHERE account_id = ?1 AND remote_id = ?2"
            ),
            params![account_id, l.remote_id, format!("-{FOLDER_STALE_MINUTES} minutes"), last_gone],
            |r| Ok((folder_from_row(r)?, (r.get(7)?, r.get(8)?), r.get(9)?, r.get(10)?)),
        )?;
        let counts_moved = seen != (Some(l.total), Some(l.unread));
        let entry = (folder, l.total, l.unread);
        if entry.0.last_synced_at.is_none() {
            // Never synced: an empty one has nothing to fetch yet.
            if l.total > 0 {
                out.due.push(entry);
            }
        } else if counts_moved || entry.0.delta_link.is_none() || may_have_more {
            out.due.push(entry);
        } else if old {
            stale.push(entry);
        }
    }
    stale.sort_by(|a, b| a.0.last_synced_at.cmp(&b.0.last_synced_at));
    out.due.extend(stale.into_iter().take(FOLDER_STALE_BATCH));
    tx.commit()?;
    Ok(out)
}

/// Notes the server's counts a custom folder was synced at.
pub fn set_seen_counts(conn: &Connection, folder_id: i64, total: i64, unread: i64) -> Result<()> {
    conn.execute("UPDATE folders SET seen_total = ?2, seen_unread = ?3 WHERE id = ?1", params![folder_id, total, unread])?;
    Ok(())
}

/// A folder mail can be moved to, or opened: the custom ones, and Inbox and Archive (Done). Or
/// a Gmail label (labels.rs), which has ids of its own.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MailFolder {
    pub id: i64,
    pub account_id: i64,
    pub name: String,
    /// The folders it's inside ("Inbox / Clients"), or empty.
    pub parent_path: String,
    /// "inbox" or "archive"; None for a custom folder.
    pub role: Option<String>,
    /// Conversations with unread mail in it.
    pub unread: i64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub label: bool,
    /// A label's, as in Gmail (#rrggbb).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

/// Every signed-in account's folders to move mail to, Inbox and Archive first, then by name.
pub fn mail_folders(conn: &Connection) -> Result<Vec<MailFolder>> {
    let mut stmt = conn.prepare_cached(
        "SELECT f.id, f.account_id, f.name, f.parent_path, f.role,
                (SELECT COUNT(DISTINCT m.conversation_id) FROM messages m WHERE m.folder_id = f.id AND m.is_read = 0)
         FROM folders f JOIN accounts a ON a.id = f.account_id
         WHERE a.id IN (SELECT id FROM signed_in) AND (f.role IS NULL OR f.role IN ('inbox', 'archive'))
         ORDER BY f.account_id, f.role IS NULL, f.role = 'archive',
                  CASE f.parent_path WHEN '' THEN f.name ELSE f.parent_path || ' / ' || f.name END COLLATE NOCASE, f.id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(MailFolder { id: r.get(0)?, account_id: r.get(1)?, name: r.get(2)?, parent_path: r.get(3)?, role: r.get(4)?, unread: r.get(5)?, label: false, color: None })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A folder by its row id, if it belongs to this account.
pub fn folder_by_id(conn: &Connection, account_id: i64, id: i64) -> Result<Option<Folder>> {
    Ok(conn
        .query_row(&format!("SELECT {FOLDER_COLS} FROM folders WHERE account_id = ?1 AND id = ?2"), [account_id, id], folder_from_row)
        .optional()?)
}

pub fn set_delta_link(conn: &Connection, folder_id: i64, delta_link: Option<&str>) -> Result<()> {
    conn.execute(
        "UPDATE folders SET delta_link = ?2, last_synced_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now') WHERE id = ?1",
        params![folder_id, delta_link],
    )?;
    Ok(())
}

/// Setting: how often delta links have been dropped to fetch mail afresh. In the database
/// because on Android a background run has its own connection to it.
const KEY_RESYNCS: &str = "resyncs";

/// Taken before a sync reads any delta link, for `save_delta_link`.
pub fn resyncs(conn: &Connection) -> Result<i64> {
    Ok(get_setting(conn, KEY_RESYNCS)?.and_then(|v| v.parse().ok()).unwrap_or(0))
}

/// Drops the delta links of an account, or of all of them, and counts it. Both at once: a sync
/// on another connection that saw the new count with an old link could save that link again.
/// (A savepoint, as this also runs inside transactions.)
fn drop_delta_links(conn: &Connection, account_id: Option<i64>) -> Result<()> {
    conn.execute_batch("SAVEPOINT drop_delta_links")?;
    let dropped = conn
        .execute(
            "INSERT INTO settings (key, value) VALUES (?1, '1') ON CONFLICT (key) DO UPDATE SET value = CAST(value AS INTEGER) + 1",
            [KEY_RESYNCS],
        )
        .and_then(|_| conn.execute("UPDATE folders SET delta_link = NULL WHERE ?1 IS NULL OR account_id = ?1", [account_id]));
    conn.execute_batch(if dropped.is_ok() { "RELEASE drop_delta_links" } else { "ROLLBACK TO drop_delta_links; RELEASE drop_delta_links" })?;
    dropped?;
    Ok(())
}

/// Keeps the delta link a sync ended with, unless links were dropped since it began
/// (`since`): that would undo the fresh start. One statement, so they can't be dropped
/// between the check and the write.
pub fn save_delta_link(conn: &Connection, folder_id: i64, delta_link: Option<&str>, since: i64) -> Result<()> {
    conn.execute(
        "UPDATE folders SET delta_link = ?2, last_synced_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         WHERE id = ?1 AND COALESCE((SELECT CAST(value AS INTEGER) FROM settings WHERE key = ?3), 0) = ?4",
        params![folder_id, delta_link, KEY_RESYNCS, since],
    )?;
    Ok(())
}

pub fn clear_delta_links(conn: &Connection) -> Result<()> {
    drop_delta_links(conn, None)
}

/// Has the next sync fetch an account's mail afresh, for when what's here may no longer be
/// what the server has.
pub fn resync_account(conn: &Connection, account_id: i64) -> Result<()> {
    drop_delta_links(conn, Some(account_id))
}

// ---------- messages ----------

/// A new row's id is above every one so far, deleted ones included (`message_id_floor`, 0022):
/// an id that drafts, scheduled sends or undo still hold never comes back as another message.
pub fn upsert_message(conn: &Connection, account_id: i64, folder_id: i64, m: &MessageUpsert) -> Result<()> {
    // A new row needs received_at. A partial update for a message we never cached is skipped.
    conn.execute(
        "INSERT INTO messages (id, account_id, folder_id, remote_id, conversation_id, subject, from_name, from_address,
                               to_json, cc_json, received_at, preview, is_read, is_flagged, has_attachments,
                               importance, inference, message_type, meeting_message_type, sort_at)
         SELECT MAX(COALESCE((SELECT MAX(id) FROM messages), 0),
                    COALESCE((SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'message_id_floor'), 0)) + 1,
                ?1, ?2, ?3, COALESCE(?4, ?3), COALESCE(?5, ''), ?6, ?7, COALESCE(?8, '[]'), COALESCE(?9, '[]'),
                ?10, COALESCE(?11, ''), COALESCE(?12, 0), COALESCE(?13, 0), COALESCE(?14, 0), ?15, ?16,
                COALESCE(?17, 'message'), ?18, ?10
         WHERE ?10 IS NOT NULL
         ON CONFLICT (account_id, remote_id) DO UPDATE SET
           folder_id       = excluded.folder_id,
           conversation_id = COALESCE(?4,  conversation_id),
           subject         = COALESCE(?5,  subject),
           from_name       = COALESCE(?6,  from_name),
           from_address    = COALESCE(?7,  from_address),
           to_json         = COALESCE(?8,  to_json),
           cc_json         = COALESCE(?9,  cc_json),
           received_at     = COALESCE(?10, received_at),
           -- A wake time (later than the date) survives resyncs.
           sort_at         = MAX(sort_at, COALESCE(?10, sort_at)),
           preview         = COALESCE(?11, preview),
           is_read         = COALESCE(?12, is_read),
           is_flagged      = COALESCE(?13, is_flagged),
           has_attachments = COALESCE(?14, has_attachments),
           importance      = COALESCE(?15, importance),
           inference       = COALESCE(?16, inference),
           message_type    = COALESCE(?17, message_type),
           meeting_message_type = COALESCE(?18, meeting_message_type)",
        params![
            account_id, folder_id, m.remote_id, m.conversation_id, m.subject, m.from_name, m.from_address,
            m.to_json, m.cc_json, m.received_at, m.preview, m.is_read, m.is_flagged, m.has_attachments,
            m.importance, m.inference, m.message_type, m.meeting_message_type
        ],
    )?;
    if m.received_at.is_none() {
        // Partial update (delta often sends only changed props, e.g. isRead). It says where the
        // message is too, which may be news: its move can have been skipped while it was busy.
        conn.execute(
            "UPDATE messages SET
               folder_id       = ?15,
               conversation_id = COALESCE(?3,  conversation_id),
               subject         = COALESCE(?4,  subject),
               from_name       = COALESCE(?5,  from_name),
               from_address    = COALESCE(?6,  from_address),
               to_json         = COALESCE(?7,  to_json),
               cc_json         = COALESCE(?8,  cc_json),
               preview         = COALESCE(?9,  preview),
               is_read         = COALESCE(?10, is_read),
               is_flagged      = COALESCE(?11, is_flagged),
               has_attachments = COALESCE(?12, has_attachments),
               importance      = COALESCE(?13, importance),
               inference       = COALESCE(?14, inference)
             WHERE account_id = ?1 AND remote_id = ?2",
            params![
                account_id, m.remote_id, m.conversation_id, m.subject, m.from_name, m.from_address, m.to_json,
                m.cc_json, m.preview, m.is_read, m.is_flagged, m.has_attachments, m.importance, m.inference, folder_id
            ],
        )?;
    }
    // Sync stored the whole message: an open server search no longer owns it (closing it
    // mustn't delete it). A partial update (a read flag changing) only touches the row.
    if m.received_at.is_some() {
        conn.execute(
            "UPDATE search_cache SET added = 0
             WHERE added = 1 AND message_id = (SELECT id FROM messages WHERE account_id = ?1 AND remote_id = ?2)",
            params![account_id, m.remote_id],
        )?;
    }
    if let Some(labels) = &m.labels {
        crate::labels::set(conn, account_id, &m.remote_id, labels)?;
    }
    Ok(())
}

/// Notes a delta `@removed` for one folder, for `finish_removals` once the others have synced.
/// Not for a message that isn't in the folder here: that's our own move being reported back,
/// and the message can return to the folder (a snooze ending, an undo) before the sync is done.
pub fn note_removed(conn: &Connection, folder_id: i64, remote_id: &str) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO removed_messages (folder_id, remote_id)
         SELECT folder_id, remote_id FROM messages
         WHERE account_id = (SELECT account_id FROM folders WHERE id = ?1) AND remote_id = ?2 AND folder_id = ?1",
        params![folder_id, remote_id],
    )?;
    Ok(())
}

/// Mail here since `cutoff` that a fresh listing of its folder didn't have (`listed`): deleted
/// or moved since the last sync, or left out (Graph lists 5,000 at most). Not mail with
/// changes on their way to the server.
pub fn unlisted_messages(conn: &Connection, account_id: i64, folder_id: i64, cutoff: &str, listed: &std::collections::HashSet<String>) -> Result<Vec<String>> {
    let busy = crate::outbox::busy_remote_ids(conn, account_id)?;
    let mut stmt = conn.prepare("SELECT remote_id FROM messages WHERE folder_id = ?1 AND received_at >= ?2")?;
    let ids = stmt.query_map(params![folder_id, cutoff], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids.into_iter().filter(|id| !listed.contains(id) && !busy.contains(id)).collect())
}

/// A move out of Snoozed to the folder `destination` (a server id) that didn't happen: the
/// message is still in the server's snooze folder, which isn't synced, so it goes back to
/// Snoozed here, due `until`. Not if it has been moved again since.
pub fn return_to_snoozed(conn: &Connection, account_id: i64, remote_id: &str, destination: &str, until: &str) -> Result<()> {
    let snoozed = ensure_local_folder(conn, account_id, crate::actions::SNOOZED_ROLE, "Snoozed")?.id;
    let back = conn.execute(
        "UPDATE messages SET folder_id = ?3 WHERE account_id = ?1 AND remote_id = ?2
           AND folder_id = (SELECT id FROM folders WHERE account_id = ?1 AND remote_id = ?4)",
        params![account_id, remote_id, snoozed, destination],
    )?;
    if back > 0 {
        conn.execute(
            "INSERT OR IGNORE INTO snoozes (account_id, conversation_id, until)
             SELECT account_id, conversation_id, ?3 FROM messages WHERE account_id = ?1 AND remote_id = ?2",
            params![account_id, remote_id, until],
        )?;
    }
    Ok(())
}

/// The message turned up, in the folder it had left or another: that settles where it is, for
/// every folder that said it was gone.
pub fn forget_removed(conn: &Connection, account_id: i64, remote_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM removed_messages WHERE folder_id IN (SELECT id FROM folders WHERE account_id = ?1) AND remote_id = ?2",
        params![account_id, remote_id],
    )?;
    Ok(())
}

/// Removed messages still in the folder they were removed from, that may have moved to one
/// this sync didn't look in: a custom folder whose counts came out the same, or (`complete`
/// false) one it didn't get to. Not mail gone from Trash or Junk: that was emptied.
pub fn unsettled_removals(conn: &Connection, account_id: i64, complete: bool) -> Result<Vec<String>> {
    if complete && custom_folders(conn, account_id)?.is_empty() {
        return Ok(vec![]);
    }
    let mut stmt = conn.prepare(
        "SELECT r.remote_id FROM removed_messages r
         JOIN folders f ON f.id = r.folder_id
         JOIN messages m ON m.account_id = f.account_id AND m.remote_id = r.remote_id AND m.folder_id = r.folder_id
         WHERE f.account_id = ?1 AND COALESCE(f.role, '') NOT IN ('deleteditems', ?2)",
    )?;
    let ids = stmt.query_map(params![account_id, JUNK_ROLE], |r| r.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

/// Where the server says a removed message is.
#[derive(Debug, Clone, PartialEq)]
pub enum Whereabouts {
    /// In the folder with this server id.
    In(String),
    Gone,
    /// It couldn't say.
    Unknown,
}

/// Settles what an account's sync found removed. A message that moved (`found`, for the
/// `unsettled_removals`) goes to its new folder, one that's gone is dropped, and one that
/// can't be told yet, or was changed here meanwhile, waits for the next sync. Then drops
/// folders that are gone, with what's left in them: once every folder has synced, as mail may
/// have moved from there to one that hasn't, and not with mail that's waiting to be settled or
/// was just moved there, whose move can still be undone. Returns whether anything changed.
pub fn finish_removals(
    conn: &mut Connection,
    account_id: i64,
    gone_folders: &[i64],
    found: &std::collections::HashMap<String, Whereabouts>,
    complete: bool,
) -> Result<bool> {
    let tx = conn.transaction()?;
    let busy = crate::outbox::busy_remote_ids(&tx, account_id)?;
    let folders = list_folders(&tx, account_id)?;
    let noted: Vec<(i64, String)> = {
        let mut stmt = tx.prepare("SELECT r.folder_id, r.remote_id FROM removed_messages r JOIN folders f ON f.id = r.folder_id WHERE f.account_id = ?1")?;
        let rows = stmt.query_map([account_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut n = 0;
    for (folder_id, remote_id) in noted {
        if busy.contains(&remote_id) {
            continue;
        }
        // Everything below only touches a message still in that folder: one moved here
        // meanwhile stays where it was put.
        let target = match found.get(&remote_id) {
            Some(Whereabouts::Unknown) => continue,
            Some(Whereabouts::In(id)) => match folders.iter().find(|f| &f.remote_id == id && !crate::mail_folders::is_system(f.role.as_deref())) {
                Some(f) => Some(f.id),
                // Not a folder PeetMail shows, unless it just hasn't heard of it yet.
                None if !complete => continue,
                None => None,
            },
            Some(Whereabouts::Gone) | None => None,
        };
        n += match target {
            Some(to) if to == folder_id => 0,
            Some(to) => tx.execute(
                "UPDATE messages SET folder_id = ?4 WHERE account_id = ?1 AND remote_id = ?3 AND folder_id = ?2",
                params![account_id, folder_id, remote_id, to],
            )?,
            None => tx.execute(
                "DELETE FROM messages WHERE account_id = ?1 AND remote_id = ?3 AND folder_id = ?2",
                params![account_id, folder_id, remote_id],
            )?,
        };
        tx.execute("DELETE FROM removed_messages WHERE folder_id = ?1 AND remote_id = ?2", params![folder_id, remote_id])?;
    }
    for id in gone_folders {
        let held: Vec<String> = {
            let mut stmt = tx.prepare("SELECT remote_id FROM messages WHERE folder_id = ?1")?;
            let rows = stmt.query_map([id], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let unsettled: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM removed_messages WHERE folder_id = ?1)", [id], |r| r.get(0))?;
        if unsettled || held.iter().any(|m| !complete || busy.contains(m)) {
            continue;
        }
        n += tx.execute(
            "DELETE FROM folders WHERE id = ?1 AND account_id = ?2 AND role IS NULL",
            params![id, account_id],
        )?;
    }
    tx.commit()?;
    Ok(n > 0)
}

/// Whether a message (`m`: its table's name in the query) is in a conversation an agent changed
/// and that can still be undone (agent/steps.rs), as SQL.
pub fn kept_for_undo(m: &str) -> String {
    format!(
        "({m}.account_id, {m}.conversation_id) IN (SELECT p.account_id, json_extract(p.part, '$.mail.conversation') FROM agent_step_parts p JOIN agent_steps s ON s.id = p.step_id
           WHERE s.undone_at IS NULL AND p.account_id IS NOT NULL AND json_extract(p.part, '$.mail.conversation') IS NOT NULL)"
    )
}

/// Drops cached messages older than the configured window. Not ones an open server search
/// found (see `search_cache`), in a conversation with a "no reply" reminder or that an agent changed, or with something on its way to the server: if that fails, the
/// message has to be put back.
pub fn prune_older_than(conn: &Connection, folder_id: i64, cutoff_iso: &str) -> Result<usize> {
    Ok(conn.execute(
        &format!("DELETE FROM messages WHERE folder_id = ?1 AND received_at < ?2 AND id NOT IN (SELECT message_id FROM search_cache) AND NOT {}
           AND NOT EXISTS (SELECT 1 FROM followups fu WHERE fu.account_id = messages.account_id AND fu.conversation_id = messages.conversation_id)
           AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.account_id = messages.account_id AND o.remote_id = messages.remote_id
                             AND o.status IN ('pending', 'inflight'))", kept_for_undo("messages")),
        params![folder_id, cutoff_iso],
    )?)
}

// ---------- server search ----------

/// Keeps a message the server search returned (`hit`) or that belongs to a conversation
/// opened from its results. Mail that's already cached is left as sync has it; anything
/// new goes into `folder_id` and is marked as added, so `clear_search_cache` drops it again.
pub fn keep_search_result(conn: &Connection, account_id: i64, folder_id: i64, m: &MessageUpsert, hit: bool) -> Result<()> {
    let known: Option<i64> = conn
        .query_row("SELECT id FROM messages WHERE account_id = ?1 AND remote_id = ?2", params![account_id, m.remote_id], |r| r.get(0))
        .optional()?;
    let (id, added) = match known {
        Some(id) => (id, false),
        None => {
            if m.received_at.is_none() {
                return Ok(());
            }
            upsert_message(conn, account_id, folder_id, m)?;
            let id = conn.query_row("SELECT id FROM messages WHERE account_id = ?1 AND remote_id = ?2", params![account_id, m.remote_id], |r| r.get(0))?;
            (id, true)
        }
    };
    conn.execute(
        "INSERT INTO search_cache (message_id, hit, added) VALUES (?1, ?2, ?3)
         ON CONFLICT (message_id) DO UPDATE SET hit = MAX(hit, excluded.hit)",
        params![id, hit, added],
    )?;
    Ok(())
}

/// Whether a conversation holds mail an open server search added (so the rest of it may
/// be on the server only).
pub fn has_added_search_mail(conn: &Connection, account_id: i64, conversation_id: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM search_cache s JOIN messages m ON m.id = s.message_id
             WHERE m.account_id = ?1 AND m.conversation_id = ?2 AND s.added = 1 LIMIT 1",
            params![account_id, conversation_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// A dev copy of the installed app's database (datadir::seed_dev): changes still queued for
/// the server belong to the installed app, which sends them itself, and its snoozes are its
/// to wake (a stale one would bring back mail archived since). Without this both apps would
/// act on them. Works on any schema: a table or column an older one lacks is skipped.
pub fn forget_pending_work(conn: &Connection) -> Result<()> {
    let has = |table: &str, column: &str| -> Result<bool> {
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2", [table, column], |r| r.get(0))?;
        Ok(n > 0)
    };
    if has("outbox", "id")? {
        conn.execute("DELETE FROM outbox", [])?;
    }
    if has("snoozes", "until")? {
        conn.execute("DELETE FROM snoozes", [])?;
    }
    if has("followups", "until")? {
        conn.execute("DELETE FROM followups", [])?;
    }
    if has("drafts", "dirty")? {
        conn.execute("UPDATE drafts SET dirty = 0", [])?;
    }
    if has("agent_steps", "id")? {
        conn.execute("DELETE FROM agent_steps", [])?;
    }
    // Agents were let in to the other one (agent/), and turning that off wouldn't reach this copy.
    if has("settings", "key")? {
        conn.execute("DELETE FROM settings WHERE substr(key, 1, 6) = 'agent_'", [])?;
    }
    Ok(())
}

/// Ends a server search: what it added leaves the cache again (snoozed mail and mail with a
/// "no reply" reminder or an agent's step to undo stay: those need it) and the rest goes back to normal pruning. Returns how many messages went.
pub fn clear_search_cache(conn: &Connection) -> Result<usize> {
    let n = conn.execute(
        &format!("DELETE FROM messages WHERE id IN (SELECT message_id FROM search_cache WHERE added = 1) AND NOT {}
           AND folder_id NOT IN (SELECT id FROM folders WHERE role = 'snoozed')
           AND NOT EXISTS (SELECT 1 FROM followups fu WHERE fu.account_id = messages.account_id AND fu.conversation_id = messages.conversation_id)", kept_for_undo("messages")),
        [],
    )?;
    conn.execute("DELETE FROM search_cache", [])?;
    Ok(n)
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cursor {
    /// The last row's `sort_at`.
    pub sort_at: String,
    pub message_id: i64,
}

/// Which messages a thread listing draws from.
pub enum Scope {
    /// One folder.
    Folder(i64),
    /// One well-known folder (`folders.role`) of every signed-in account.
    Role(&'static str),
    /// The unified inbox and its splits: what's in every signed-in account's inbox, and
    /// conversations back because nobody replied (followups.rs), wherever their mail is.
    Inbox,
    /// Archived conversations with nothing left in the inbox or snoozed: a reply that lands
    /// in an archived conversation takes it out of Done and back to the inbox.
    Done,
    /// Every signed-in account's cached folders except Deleted Items and Junk (search, All mail).
    AllMail,
    /// Conversations in which some mail has this Gmail label, whole: as in Gmail.
    Label(i64),
}

/// The mail views the sidebar lists, across accounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mailbox {
    Inbox,
    Done,
    Sent,
    Snoozed,
    All,
    Trash,
    Junk,
}

impl Mailbox {
    pub fn scope(self) -> Scope {
        match self {
            Mailbox::Inbox => Scope::Inbox,
            Mailbox::Done => Scope::Done,
            Mailbox::Sent => Scope::Role("sentitems"),
            Mailbox::Snoozed => Scope::Role(crate::actions::SNOOZED_ROLE),
            Mailbox::All => Scope::AllMail,
            Mailbox::Trash => Scope::Role("deleteditems"),
            Mailbox::Junk => Scope::Role(JUNK_ROLE),
        }
    }

    /// The folder this view shows that other views keep out of conversations, if any.
    pub fn hidden_role(self) -> Option<&'static str> {
        match self {
            Mailbox::Trash => Some("deleteditems"),
            Mailbox::Junk => Some(JUNK_ROLE),
            _ => None,
        }
    }
}

/// Junk Email (Graph's well-known name; Gmail's SPAM label maps to it).
pub const JUNK_ROLE: &str = "junkemail";

/// Folders whose mail stays out of conversations, All mail, search and Recent Opens,
/// as SQL over `f` (folders). Only their own view (Trash, Junk) shows them.
const HIDDEN_ROLES: &str = "COALESCE(f.role, '') IN ('deleteditems', 'junkemail')";

/// Whether the conversation is back because nobody replied (followups.rs), as SQL over `m`.
const NO_REPLY: &str = "EXISTS (SELECT 1 FROM followups fu WHERE fu.account_id = m.account_id
                                  AND fu.conversation_id = m.conversation_id AND fu.fired_at IS NOT NULL)";

/// Signed-in accounts' folders with this role, as SQL over `?` (the role).
const ROLE_FOLDERS: &str = "SELECT f.id FROM folders f JOIN accounts a ON a.id = f.account_id
                            WHERE f.role = ? AND a.id IN (SELECT id FROM signed_in)";

impl Scope {
    /// SQL condition on `m` (messages), pushing any parameter it needs.
    fn sql(&self, conn: &Connection, params: &mut Vec<rusqlite::types::Value>) -> Result<String> {
        Ok(match self {
            Scope::Folder(id) => {
                params.push(rusqlite::types::Value::Integer(*id));
                "m.folder_id = ?".to_string()
            }
            Scope::Role(role) => {
                params.push(rusqlite::types::Value::Text(role.to_string()));
                format!("m.folder_id IN ({ROLE_FOLDERS})")
            }
            Scope::Inbox => {
                params.push(rusqlite::types::Value::Text("inbox".into()));
                // Mostly there are none, and a plain folder lookup is the quicker query.
                if !conn.query_row("SELECT EXISTS (SELECT 1 FROM followups WHERE fired_at IS NOT NULL)", [], |r| r.get(0))? {
                    return Ok(format!("m.folder_id IN ({ROLE_FOLDERS})"));
                }
                // CROSS JOIN keeps the order written: from the few reminders to their mail, not
                // through all mail.
                format!(
                    "m.id IN (SELECT i.id FROM messages i WHERE i.folder_id IN ({ROLE_FOLDERS})
                              UNION ALL
                              SELECT w.id FROM followups fu CROSS JOIN accounts a ON a.id = fu.account_id
                              CROSS JOIN messages w ON w.account_id = fu.account_id AND w.conversation_id = fu.conversation_id
                              CROSS JOIN folders f ON f.id = w.folder_id
                              WHERE fu.fired_at IS NOT NULL AND a.id IN (SELECT id FROM signed_in) AND NOT {HIDDEN_ROLES})"
                )
            }
            Scope::Done => {
                params.push(rusqlite::types::Value::Text("archive".into()));
                format!(
                    "m.folder_id IN ({ROLE_FOLDERS}) AND NOT EXISTS (
                       SELECT 1 FROM messages o JOIN folders fo ON fo.id = o.folder_id
                       WHERE o.account_id = m.account_id AND o.conversation_id = m.conversation_id
                         AND fo.role IN ('inbox', '{}')) AND NOT {NO_REPLY}",
                    crate::actions::SNOOZED_ROLE
                )
            }
            Scope::AllMail => format!(
                "m.folder_id NOT IN (SELECT f.id FROM folders f WHERE {HIDDEN_ROLES})
                 AND m.account_id IN (SELECT id FROM signed_in)"
            ),
            Scope::Label(id) => {
                params.push(rusqlite::types::Value::Integer(*id));
                // CROSS JOIN: from the label to its mail, not through all mail.
                format!(
                    "m.folder_id NOT IN (SELECT f.id FROM folders f WHERE {HIDDEN_ROLES})
                     AND (m.account_id, m.conversation_id) IN (
                       SELECT x.account_id, x.conversation_id FROM labels l CROSS JOIN message_labels ml ON ml.label = l.remote_id
                       CROSS JOIN messages x ON x.id = ml.message_id AND x.account_id = l.account_id
                       CROSS JOIN folders f ON f.id = x.folder_id
                       WHERE l.id = ? AND NOT {HIDDEN_ROLES})"
                )
            }
        })
    }
}

/// One row per conversation (its newest matching message), newest first, keyset-paginated.
/// `filter` is a compiled query (see query.rs) over `messages m`.
pub fn list_threads(
    conn: &Connection,
    scope: Scope,
    filter: &crate::query::Filter,
    cursor: Option<&Cursor>,
    limit: i64,
) -> Result<Vec<ThreadRow>> {
    use rusqlite::types::Value as V;
    let mut params: Vec<V> = Vec::new();
    let sent = matches!(scope, Scope::Role("sentitems"));
    let shown = if let Scope::Role(role) = scope { Some(role) } else { None };
    let scope_sql = scope.sql(conn, &mut params)?;
    params.extend(filter.params.iter().cloned());
    let cursor_sql = match cursor {
        Some(c) => {
            params.push(V::Text(c.sort_at.clone()));
            params.push(V::Integer(c.message_id));
            "AND (sort_at, id) < (?, ?)"
        }
        None => "",
    };
    params.push(V::Integer(limit));
    let sql = format!(
        "WITH ranked AS (
           SELECT m.*,
                  ROW_NUMBER()     OVER w AS rn,
                  COUNT(*)         OVER (PARTITION BY account_id, conversation_id) AS cnt,
                  SUM(1 - is_read) OVER (PARTITION BY account_id, conversation_id) AS unread
           FROM messages m
           WHERE {scope_sql} AND ({filter})
           WINDOW w AS (PARTITION BY account_id, conversation_id ORDER BY received_at DESC, id DESC)
         )
         SELECT id, account_id, conversation_id, subject, from_name, from_address, received_at, preview,
                cnt, unread, is_flagged, has_attachments, sort_at, {NO_REPLY},
                COALESCE(NULLIF(to_json, '[]'), cc_json)
         FROM ranked m
         WHERE rn = 1 {cursor_sql}
         ORDER BY sort_at DESC, id DESC
         LIMIT ?",
        filter = filter.sql
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(params), |r| {
        Ok(ThreadRow {
            message_id: r.get(0)?,
            account_id: r.get(1)?,
            conversation_id: r.get(2)?,
            subject: r.get(3)?,
            from_name: r.get(4)?,
            from_address: r.get(5)?,
            received_at: r.get(6)?,
            preview: r.get(7)?,
            message_count: r.get(8)?,
            unread_count: r.get(9)?,
            is_flagged: r.get(10)?,
            has_attachments: r.get(11)?,
            reminder: r.get::<_, String>(12)? > r.get::<_, String>(6)?,
            sort_at: r.get(12)?,
            no_reply: r.get(13)?,
            // In Sent, who it went to: from is always you.
            sent_to: sent.then(|| r.get::<_, Option<String>>(14)).transpose()?.map(|to| to.as_deref().and_then(crate::followups::names).unwrap_or_else(|| "undisclosed recipients".into())),
            labels: vec![],
        })
    })?;
    let mut rows = rows.collect::<rusqlite::Result<Vec<ThreadRow>>>()?;
    for t in rows.iter_mut().filter(|t| t.no_reply) {
        t.sent_to = crate::followups::waiting_on(conn, t.account_id, &t.conversation_id)?;
    }
    if conn.query_row("SELECT EXISTS (SELECT 1 FROM labels)", [], |r| r.get(0))? {
        for t in rows.iter_mut() {
            t.labels = crate::labels::of_conversation(conn, t.account_id, &t.conversation_id, shown)?;
        }
    }
    Ok(rows)
}

/// How SQLite would find the inbox's mail, step by step.
#[cfg(test)]
pub fn inbox_plan(conn: &Connection) -> Result<Vec<String>> {
    let mut params = Vec::new();
    let sql = Scope::Inbox.sql(conn, &mut params)?;
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN SELECT m.id FROM messages m WHERE {sql}"))?;
    let steps = stmt.query_map(rusqlite::params_from_iter(params), |r| r.get(3))?;
    Ok(steps.collect::<rusqlite::Result<_>>()?)
}

/// Conversations (and unread conversations) in a scope matching a filter. Used for split tab counts.
pub fn count_threads(conn: &Connection, scope: Scope, filter: &crate::query::Filter) -> Result<(i64, i64)> {
    let mut params = Vec::new();
    let scope_sql = scope.sql(conn, &mut params)?;
    params.extend(filter.params.iter().cloned());
    // Conversation ids are per account, so count (account, conversation) pairs.
    let sql = format!(
        "SELECT COUNT(DISTINCT account_id || ':' || conversation_id),
                COUNT(DISTINCT CASE WHEN is_read = 0 THEN account_id || ':' || conversation_id END)
         FROM messages m WHERE {scope_sql} AND ({})",
        filter.sql
    );
    Ok(conn.query_row(&sql, rusqlite::params_from_iter(params), |r| Ok((r.get(0)?, r.get(1)?)))?)
}

/// The unread messages in a scope matching a filter, with their account and conversation,
/// each conversation's together. What `list_threads` counts as unread, and no more.
pub fn unread_messages(conn: &Connection, scope: Scope, filter: &crate::query::Filter) -> Result<Vec<(i64, String, MessageState)>> {
    let mut params = Vec::new();
    let scope_sql = scope.sql(conn, &mut params)?;
    params.extend(filter.params.iter().cloned());
    let sql = format!(
        "SELECT account_id, conversation_id, id, remote_id, folder_id, is_read, is_flagged FROM messages m
         WHERE {scope_sql} AND ({}) AND is_read = 0 ORDER BY account_id, conversation_id, received_at",
        filter.sql
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(params), |r| {
        Ok((r.get(0)?, r.get(1)?, MessageState { id: r.get(2)?, remote_id: r.get(3)?, folder_id: r.get(4)?, is_read: r.get(5)?, is_flagged: r.get(6)? }))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Every message of a conversation, oldest first. Includes Sent and Archive copies so the
/// reader shows the whole exchange; Deleted Items and Junk only when opened from their own
/// view (`from`: Trash, Junk).
pub fn get_thread(conn: &Connection, account_id: i64, conversation_id: &str, from: Option<Mailbox>) -> Result<Vec<MessageRow>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT m.id, m.subject, m.from_name, m.from_address, m.to_json, m.cc_json, m.received_at, m.preview,
                m.is_read, m.has_attachments, m.is_flagged, COALESCE(f.role, ''), m.message_type, m.meeting_message_type,
                (SELECT group_concat(l.id) FROM message_labels ml JOIN labels l ON l.account_id = m.account_id AND l.remote_id = ml.label
                 WHERE ml.message_id = m.id)
         FROM messages m JOIN folders f ON f.id = m.folder_id
         WHERE m.account_id = ?1 AND m.conversation_id = ?2 AND (f.role IS ?3 OR NOT {HIDDEN_ROLES})
         ORDER BY m.received_at ASC, m.id ASC"
    ))?;
    let shown = from.and_then(Mailbox::hidden_role);
    let rows = stmt.query_map(params![account_id, conversation_id, shown], |r| {
        let to: String = r.get(4)?;
        let cc: String = r.get(5)?;
        Ok(MessageRow {
            id: r.get(0)?,
            subject: r.get(1)?,
            from_name: r.get(2)?,
            from_address: r.get(3)?,
            to: serde_json::from_str(&to).unwrap_or_default(),
            cc: serde_json::from_str(&cc).unwrap_or_default(),
            received_at: r.get(6)?,
            preview: r.get(7)?,
            is_read: r.get(8)?,
            has_attachments: r.get(9)?,
            is_flagged: r.get(10)?,
            folder_role: r.get(11)?,
            message_type: r.get(12)?,
            meeting_message_type: r.get(13)?,
            labels: r.get::<_, Option<String>>(14)?.iter().flat_map(|l| l.split(',')).filter_map(|id| id.parse().ok()).collect(),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Local state of one message, captured before an action so it can be undone.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MessageState {
    pub id: i64,
    pub remote_id: String,
    pub folder_id: i64,
    pub is_read: bool,
    pub is_flagged: bool,
}

/// Messages of a conversation, optionally limited to one folder.
pub fn conversation_states(
    conn: &Connection,
    account_id: i64,
    conversation_id: &str,
    folder_id: Option<i64>,
) -> Result<Vec<MessageState>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, remote_id, folder_id, is_read, is_flagged FROM messages
         WHERE account_id = ?1 AND conversation_id = ?2 AND (?3 IS NULL OR folder_id = ?3)
         ORDER BY received_at",
    )?;
    let rows = stmt.query_map(params![account_id, conversation_id, folder_id], |r| {
        Ok(MessageState { id: r.get(0)?, remote_id: r.get(1)?, folder_id: r.get(2)?, is_read: r.get(3)?, is_flagged: r.get(4)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// One message as it is now. None: it isn't here any more.
pub fn message_state(conn: &Connection, account_id: i64, remote_id: &str) -> Result<Option<MessageState>> {
    let mut stmt = conn.prepare_cached("SELECT id, remote_id, folder_id, is_read, is_flagged FROM messages WHERE account_id = ?1 AND remote_id = ?2")?;
    let row = stmt.query_row(params![account_id, remote_id], |r| Ok(MessageState { id: r.get(0)?, remote_id: r.get(1)?, folder_id: r.get(2)?, is_read: r.get(3)?, is_flagged: r.get(4)? }));
    Ok(row.optional()?)
}

/// Notes that a sync which began at `at` got all of an account's mail.
pub fn set_mail_checked(conn: &Connection, account_id: i64, at: chrono::DateTime<chrono::Utc>) -> Result<()> {
    conn.execute(
        "UPDATE accounts SET mail_checked_at = ?2, partly_checked_since = NULL, partly_checked = 0 WHERE id = ?1",
        params![account_id, at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()],
    )?;
    Ok(())
}

/// How many syncs in a row have to miss a folder, over a day at least, before they count as
/// having got the mail. (A few tries after days offline say nothing about the folder.)
const PARTLY_ENOUGH: i64 = 20;

/// Notes a sync that began at `at` and couldn't get some folder. A folder that keeps failing
/// mustn't hold reminders back for good, so in the end this counts as well.
pub fn set_mail_partly_checked(conn: &Connection, account_id: i64, at: chrono::DateTime<chrono::Utc>) -> Result<()> {
    let stamp = |t: chrono::DateTime<chrono::Utc>| t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
    conn.execute(
        "UPDATE accounts SET partly_checked = partly_checked + 1, partly_checked_since = COALESCE(partly_checked_since, ?2) WHERE id = ?1",
        params![account_id, stamp(at)],
    )?;
    conn.execute(
        "UPDATE accounts SET mail_checked_at = ?2 WHERE id = ?1 AND partly_checked >= ?3 AND partly_checked_since <= ?4",
        params![account_id, stamp(at), PARTLY_ENOUGH, stamp(at - chrono::Duration::days(1))],
    )?;
    Ok(())
}

/// Puts a message at the top of its list (a snooze waking up).
pub fn surface(conn: &Connection, message_id: i64, at: &str) -> Result<()> {
    conn.execute("UPDATE messages SET sort_at = ?2 WHERE id = ?1", params![message_id, at])?;
    Ok(())
}

/// Puts a message back as it was. If its folder has gone since (deleted in Outlook, or it
/// turned out to be the archive), it stays where it is and the account is fetched afresh:
/// with its move cancelled, nothing else would say where the server has it. The same if the
/// message itself has gone from here.
pub fn restore_state(conn: &Connection, account_id: i64, s: &MessageState) -> Result<()> {
    let folder_gone = folder_by_id(conn, account_id, s.folder_id)?.is_none();
    let restored = conn.execute(
        "UPDATE messages SET folder_id = COALESCE((SELECT id FROM folders WHERE id = ?3 AND account_id = ?1), folder_id), is_read = ?4, is_flagged = ?5
         WHERE account_id = ?1 AND remote_id = ?2",
        params![account_id, s.remote_id, s.folder_id, s.is_read, s.is_flagged],
    )?;
    if folder_gone || restored == 0 {
        resync_account(conn, account_id)?;
    }
    Ok(())
}

pub fn set_read(conn: &Connection, id: i64, value: bool) -> Result<()> {
    conn.execute("UPDATE messages SET is_read = ?2 WHERE id = ?1", params![id, value])?;
    Ok(())
}

pub fn set_flagged(conn: &Connection, id: i64, value: bool) -> Result<()> {
    conn.execute("UPDATE messages SET is_flagged = ?2 WHERE id = ?1", params![id, value])?;
    Ok(())
}

pub fn set_folder(conn: &Connection, id: i64, folder_id: i64) -> Result<()> {
    conn.execute("UPDATE messages SET folder_id = ?2 WHERE id = ?1", params![id, folder_id])?;
    Ok(())
}

/// Remote id prefix of a local placeholder folder.
pub const PLACEHOLDER_PREFIX: &str = "wk:";

/// Folder row for a well-known role, creating a local placeholder if it was never synced.
/// Placeholders use `wk:<role>` as remote id; moves address Graph by well-known name anyway.
pub fn ensure_local_folder(conn: &Connection, account_id: i64, role: &str, name: &str) -> Result<Folder> {
    if let Some(f) = folder_by_role(conn, account_id, role)? {
        return Ok(f);
    }
    insert_folder(conn, account_id, &format!("{PLACEHOLDER_PREFIX}{role}"), role, name)
}

/// Gives a placeholder folder its server id once sync finds it, keeping its row (and mail).
pub fn resolve_placeholder(conn: &Connection, folder_id: i64, remote_id: &str, name: &str) -> Result<Folder> {
    // Known as a custom folder until now (picked as the archive in Outlook): one row, not two.
    let twin: Option<i64> = conn
        .query_row(
            "SELECT f.id FROM folders f JOIN folders p ON p.account_id = f.account_id WHERE p.id = ?1 AND f.remote_id = ?2 AND f.id <> p.id",
            params![folder_id, remote_id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(twin) = twin {
        conn.execute("UPDATE messages SET folder_id = ?1 WHERE folder_id = ?2", [folder_id, twin])?;
        conn.execute("DELETE FROM folders WHERE id = ?1", [twin])?;
    }
    conn.execute(
        "UPDATE folders SET remote_id = ?2, name = ?3, delta_link = NULL WHERE id = ?1",
        params![folder_id, remote_id, name],
    )?;
    Ok(conn.query_row(&format!("SELECT {FOLDER_COLS} FROM folders WHERE id = ?1"), [folder_id], folder_from_row)?)
}

// ---------- recent opens ----------

const RECENT_KEEP: i64 = 200;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentOpen {
    #[serde(flatten)]
    pub thread: ThreadRow,
    pub opened_at: String,
}

/// Records that a conversation was opened (moves it to the top) and prunes old entries.
pub fn record_open(conn: &Connection, account_id: i64, conversation_id: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO recent_opens (account_id, conversation_id, opened_at)
         VALUES (?1, ?2, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
         ON CONFLICT (account_id, conversation_id) DO UPDATE SET opened_at = excluded.opened_at",
        params![account_id, conversation_id],
    )?;
    conn.execute(
        "DELETE FROM recent_opens WHERE rowid NOT IN (SELECT rowid FROM recent_opens ORDER BY opened_at DESC LIMIT ?1)",
        [RECENT_KEEP],
    )?;
    Ok(())
}

/// Recently opened conversations, newest open first, each with its newest message
/// (any folder except Deleted Items and Junk, so archived ones still show).
pub fn recent_opens(conn: &Connection, limit: i64) -> Result<Vec<RecentOpen>> {
    let mut stmt = conn.prepare_cached(&format!(
        "WITH latest AS (
           SELECT m.*,
                  ROW_NUMBER()     OVER w AS rn,
                  COUNT(*)         OVER c AS cnt,
                  SUM(1 - is_read) OVER c AS unread
           FROM messages m JOIN folders f ON f.id = m.folder_id
           WHERE NOT {HIDDEN_ROLES}
             AND (m.account_id, m.conversation_id) IN (SELECT account_id, conversation_id FROM recent_opens)
           WINDOW c AS (PARTITION BY m.account_id, m.conversation_id),
                  w AS (PARTITION BY m.account_id, m.conversation_id ORDER BY m.received_at DESC, m.id DESC)
         )
         SELECT l.id, l.account_id, l.conversation_id, l.subject, l.from_name, l.from_address, l.received_at,
                l.preview, l.cnt, l.unread, l.is_flagged, l.has_attachments, r.opened_at, l.sort_at,
                EXISTS (SELECT 1 FROM followups fu WHERE fu.account_id = l.account_id AND fu.conversation_id = l.conversation_id AND fu.fired_at IS NOT NULL)
         FROM recent_opens r
         JOIN latest l ON l.account_id = r.account_id AND l.conversation_id = r.conversation_id AND l.rn = 1
         ORDER BY r.opened_at DESC
         LIMIT ?1"
    ))?;
    let rows = stmt.query_map([limit], |r| {
        Ok(RecentOpen {
            thread: ThreadRow {
                message_id: r.get(0)?,
                account_id: r.get(1)?,
                conversation_id: r.get(2)?,
                subject: r.get(3)?,
                from_name: r.get(4)?,
                from_address: r.get(5)?,
                received_at: r.get(6)?,
                preview: r.get(7)?,
                message_count: r.get(8)?,
                unread_count: r.get(9)?,
                is_flagged: r.get(10)?,
                has_attachments: r.get(11)?,
                reminder: r.get::<_, String>(13)? > r.get::<_, String>(6)?,
                sort_at: r.get(13)?,
                no_reply: r.get(14)?,
                sent_to: None,
                labels: vec![],
            },
            opened_at: r.get(12)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// One conversation as a list row (its newest message, outside Deleted Items and Junk), for
/// opening it from elsewhere (a tapped notification on Android) and for followups.rs.
pub fn conversation_row(conn: &Connection, account_id: i64, conversation_id: &str) -> Result<Option<ThreadRow>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT m.id, m.account_id, m.conversation_id, m.subject, m.from_name, m.from_address, m.received_at,
                m.preview, COUNT(*) OVER (), SUM(1 - m.is_read) OVER (), m.is_flagged, m.has_attachments, m.sort_at, {NO_REPLY}
         FROM messages m JOIN folders f ON f.id = m.folder_id
         WHERE m.account_id = ?1 AND m.conversation_id = ?2 AND NOT {HIDDEN_ROLES}
         ORDER BY m.received_at DESC, m.id DESC
         LIMIT 1"
    ))?;
    let row = stmt
        .query_row(params![account_id, conversation_id], |r| {
            Ok(ThreadRow {
                message_id: r.get(0)?,
                account_id: r.get(1)?,
                conversation_id: r.get(2)?,
                subject: r.get(3)?,
                from_name: r.get(4)?,
                from_address: r.get(5)?,
                received_at: r.get(6)?,
                preview: r.get(7)?,
                message_count: r.get(8)?,
                unread_count: r.get(9)?,
                is_flagged: r.get(10)?,
                has_attachments: r.get(11)?,
                reminder: r.get::<_, String>(12)? > r.get::<_, String>(6)?,
                sort_at: r.get(12)?,
                no_reply: r.get(13)?,
                sent_to: None,
                labels: vec![],
            })
        })
        .optional()?;
    let Some(mut row) = row else { return Ok(None) };
    row.labels = crate::labels::of_conversation(conn, account_id, conversation_id, None)?;
    Ok(Some(row))
}

// ---------- contacts ----------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Contact {
    pub name: Option<String>,
    pub address: String,
    /// Where they were found: "mail", "contacts" or "directory" (people.rs).
    pub source: &'static str,
}

/// People you've exchanged mail with, best match first: senders (not of junk) plus
/// recipients of mail you sent. Then those only in your saved contacts. `accounts`: only what
/// these have (agents may not use them all).
pub fn suggest_contacts(conn: &Connection, prefix: &str, limit: i64, accounts: Option<&[i64]>) -> Result<Vec<Contact>> {
    let like = format!("%{}%", prefix.to_lowercase());
    let mut stmt = conn.prepare_cached(
        "WITH people AS (
           SELECT m.from_name AS name, lower(m.from_address) AS address, 1 AS mail
           FROM messages m JOIN folders f ON f.id = m.folder_id
           WHERE m.from_address IS NOT NULL AND COALESCE(f.role, '') <> 'junkemail' AND (?3 IS NULL OR m.account_id IN (SELECT value FROM json_each(?3)))
           UNION ALL
           SELECT json_extract(j.value, '$.name'), lower(json_extract(j.value, '$.address')), 1
           FROM messages m JOIN folders f ON f.id = m.folder_id, json_each(m.to_json) j
           WHERE f.role = 'sentitems' AND (?3 IS NULL OR m.account_id IN (SELECT value FROM json_each(?3)))
           UNION ALL
           SELECT name, address, 0 FROM saved_contacts WHERE ?3 IS NULL OR account_id IN (SELECT value FROM json_each(?3))
         )
         SELECT COALESCE(MAX(CASE WHEN mail THEN name END), MAX(name)), address, SUM(mail) AS n FROM people
         WHERE address IS NOT NULL AND (address LIKE ?1 OR lower(name) LIKE ?1)
         GROUP BY address ORDER BY n DESC, lower(COALESCE(MAX(name), address)) LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![like, limit, accounts.map(serde_json::to_string).transpose()?], |r| {
        Ok(Contact { name: r.get(0)?, address: r.get(1)?, source: if r.get::<_, i64>(2)? > 0 { "mail" } else { "contacts" } })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Which of these addresses (in lower case) you've sent something to, as far as this PC knows.
#[cfg(desktop)]
pub fn written_to(conn: &Connection, addresses: Vec<String>) -> Result<std::collections::HashSet<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT DISTINCT lower(json_extract(j.value, '$.address'))
         FROM messages m JOIN folders f ON f.id = m.folder_id, json_each(json_array(json(m.to_json), json(m.cc_json))) l, json_each(l.value) j
         WHERE f.role = 'sentitems' AND lower(json_extract(j.value, '$.address')) IN (SELECT value FROM json_each(?1))",
    )?;
    let found = stmt.query_map([serde_json::to_string(&addresses)?], |r| r.get(0))?;
    Ok(found.collect::<rusqlite::Result<_>>()?)
}

/// When an account's saved contacts were fetched. None: it doesn't let PeetMail see them.
pub fn contacts_at(conn: &Connection, account_id: i64) -> Result<Option<String>> {
    Ok(conn.query_row("SELECT contacts_at FROM accounts WHERE id = ?1", [account_id], |r| r.get(0)).optional()?.flatten())
}

pub fn set_contacts_at(conn: &Connection, account_id: i64, at: Option<chrono::DateTime<chrono::Utc>>) -> Result<()> {
    conn.execute("UPDATE accounts SET contacts_at = ?2 WHERE id = ?1", params![account_id, at.map(|t| t.to_rfc3339())])?;
    Ok(())
}

/// An account's saved contacts, (address in lower case, name), in place of those it had. Of an
/// address there twice, the first name counts.
pub fn replace_saved_contacts(conn: &Connection, account_id: i64, people: &[(String, Option<String>)]) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM saved_contacts WHERE account_id = ?1", [account_id])?;
    {
        let mut add = tx.prepare(
            "INSERT INTO saved_contacts (account_id, address, name) VALUES (?1, ?2, ?3)
             ON CONFLICT (account_id, address) DO UPDATE SET name = COALESCE(name, excluded.name)",
        )?;
        for (address, name) in people {
            add.execute(params![account_id, address, name])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Whether any message of this conversation is cached.
pub fn has_conversation(conn: &Connection, account_id: i64, conversation_id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM messages WHERE account_id = ?1 AND conversation_id = ?2)",
        params![account_id, conversation_id],
        |r| r.get(0),
    )?)
}

/// The newest message a conversation shows when it's opened from `from` (`get_thread`).
#[cfg(desktop)]
pub fn newest_message(conn: &Connection, account_id: i64, conversation_id: &str, from: Option<Mailbox>) -> Result<Option<i64>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT m.id FROM messages m JOIN folders f ON f.id = m.folder_id
         WHERE m.account_id = ?1 AND m.conversation_id = ?2 AND (f.role IS ?3 OR NOT {HIDDEN_ROLES})
         ORDER BY m.received_at DESC, m.id DESC LIMIT 1"
    ))?;
    Ok(stmt.query_row(params![account_id, conversation_id, from.and_then(Mailbox::hidden_role)], |r| r.get(0)).optional()?)
}

/// The messages `newest_message` chooses from, oldest first, each with its folder's role.
#[cfg(desktop)]
pub fn shown_messages(conn: &Connection, account_id: i64, conversation_id: &str, from: Option<Mailbox>) -> Result<Vec<(MessageState, Option<String>)>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT m.id, m.remote_id, m.folder_id, m.is_read, m.is_flagged, f.role FROM messages m JOIN folders f ON f.id = m.folder_id
         WHERE m.account_id = ?1 AND m.conversation_id = ?2 AND (f.role IS ?3 OR NOT {HIDDEN_ROLES})
         ORDER BY m.received_at, m.id"
    ))?;
    let rows = stmt.query_map(params![account_id, conversation_id, from.and_then(Mailbox::hidden_role)], |r| {
        Ok((MessageState { id: r.get(0)?, remote_id: r.get(1)?, folder_id: r.get(2)?, is_read: r.get(3)?, is_flagged: r.get(4)? }, r.get(5)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The server id of the message a reply or forward answers. None if it's gone, or if the id
/// means another conversation's message now (it could before 0022), or another account's: two
/// mailboxes can have the same conversation.
pub fn answered_message(conn: &Connection, account_id: i64, message_id: i64, conversation_id: Option<&str>) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT remote_id FROM messages WHERE id = ?1 AND (?2 IS NULL OR conversation_id = ?2) AND account_id = ?3",
            params![message_id, conversation_id, account_id],
            |r| r.get(0),
        )
        .optional()?)
}

/// The address of the account a message is in, and its conversation's id.
pub fn account_and_conversation(conn: &Connection, message_id: i64) -> Result<(String, String)> {
    Ok(conn.query_row(
        "SELECT a.email, m.conversation_id FROM messages m JOIN accounts a ON a.id = m.account_id WHERE m.id = ?1",
        [message_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// (account_id, remote_id) for a cached message.
pub fn message_remote(conn: &Connection, message_id: i64) -> Result<Option<(i64, String)>> {
    Ok(conn
        .query_row("SELECT account_id, remote_id FROM messages WHERE id = ?1", [message_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?)
}

// ---------- body cache ----------

pub fn get_body(conn: &Connection, message_id: i64) -> Result<Option<String>> {
    let html: Option<String> = conn
        .query_row("SELECT html FROM message_bodies WHERE message_id = ?1", [message_id], |r| r.get(0))
        .optional()?;
    if html.is_some() {
        conn.execute(
            "UPDATE message_bodies SET accessed_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE message_id = ?1",
            [message_id],
        )?;
    }
    Ok(html)
}

/// Stores a sanitized body and indexes its text for search.
pub fn put_body(conn: &Connection, message_id: i64, html: &str, text: &str) -> Result<()> {
    conn.execute("UPDATE messages_fts SET body = ?2 WHERE rowid = ?1", params![message_id, text])?;
    conn.execute(
        "INSERT INTO message_bodies (message_id, html, size, fetched_at, accessed_at)
         VALUES (?1, ?2, ?3, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
         ON CONFLICT (message_id) DO UPDATE SET html = excluded.html, size = excluded.size,
           fetched_at = excluded.fetched_at, accessed_at = excluded.accessed_at",
        params![message_id, html, html.len() as i64],
    )?;
    Ok(())
}

/// Inbox messages whose body isn't cached yet: the newest `newest` plus any unread,
/// newest first, at most `limit`.
pub fn bodies_to_prefetch(conn: &Connection, newest: i64, limit: i64) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id FROM (
           SELECT m.id, m.received_at, m.is_read,
                  ROW_NUMBER() OVER (ORDER BY m.received_at DESC, m.id DESC) AS rank
           FROM messages m JOIN folders f ON f.id = m.folder_id
           WHERE f.role = 'inbox'
         )
         WHERE (rank <= ?1 OR is_read = 0) AND id NOT IN (SELECT message_id FROM message_bodies)
         ORDER BY received_at DESC
         LIMIT ?2",
    )?;
    let ids = stmt.query_map(params![newest, limit], |r| r.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

/// Evicts least-recently-read bodies until the cache fits in `max_bytes`.
pub fn evict_bodies(conn: &Connection, max_bytes: i64) -> Result<usize> {
    let total: i64 = conn.query_row("SELECT COALESCE(SUM(size), 0) FROM message_bodies", [], |r| r.get(0))?;
    if total <= max_bytes {
        return Ok(0);
    }
    Ok(conn.execute(
        "DELETE FROM message_bodies WHERE message_id IN (
           SELECT message_id FROM (
             SELECT message_id, size, SUM(size) OVER (ORDER BY accessed_at, message_id) AS running
             FROM message_bodies
           ) WHERE running - size < ?1
         )",
        [total - max_bytes],
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh directory under the OS temp dir, removed on drop.
    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let mut bytes = [0u8; 8];
            getrandom::fill(&mut bytes).unwrap();
            let dir = std::env::temp_dir().join(format!("peetmail-db-{tag}-{:016x}", u64::from_le_bytes(bytes)));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn user_version(path: &Path) -> i64 {
        Connection::open(path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap()
    }

    fn backups(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.ends_with(".bak"))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn existing_accounts_keep_the_app_they_signed_in_with() {
        let mut c = Connection::open_in_memory().unwrap();
        migrate_to(&mut c, 8).unwrap();
        // A typed-in Microsoft client ID took precedence over the built-in one; Google had none.
        set_setting(&c, "ms_client_id", "aaaaaaaa-0000-0000-0000-000000000000").unwrap();
        set_setting(&c, "google_client_id", "  ").unwrap();
        for (provider, email) in [("microsoft", "a@work.example"), ("google", "b@gmail.com")] {
            c.execute("INSERT INTO accounts (provider, email) VALUES (?1, ?2)", [provider, email]).unwrap();
        }
        migrate(&mut c).unwrap();
        let apps: Vec<(String, String)> = list_accounts(&c).unwrap().into_iter().map(|a| (a.provider, a.oauth_app)).collect();
        assert_eq!(apps, [("microsoft".into(), "custom".into()), ("google".into(), "builtin".into())]);
    }

    #[test]
    fn drafts_saved_before_draft_sync_survive_its_migration_and_still_go_up() {
        let mut c = Connection::open_in_memory().unwrap();
        // A database from the build with local drafts only (schema 12), holding a draft.
        migrate_to(&mut c, 12).unwrap();
        c.execute("INSERT INTO accounts (provider, email) VALUES ('microsoft', 'a@work.example')", []).unwrap();
        c.execute("INSERT INTO drafts (account_id, data, seq) VALUES (1, '{\"subject\":\"Old\"}', 1)", []).unwrap();
        migrate(&mut c).unwrap();
        let row = crate::drafts::get(&c, 1).unwrap().expect("the draft is still there");
        assert_eq!(row.doc.subject, "Old");
        assert!(row.dirty, "never pushed, so it's queued to go up");
        assert_eq!(crate::drafts::unpushed(&c).unwrap(), vec![(1, 1)]);
        // And it saves with the new columns.
        crate::drafts::save(&c, Some(1), 1, &crate::drafts::DraftDoc { subject: "New".into(), ..Default::default() }).unwrap();
    }

    /// A database from before item-shaped settings (schema 13), with `old` as raw settings
    /// (written directly: those keys are no longer valid for set_setting), migrated.
    fn migrated_from_13(old: &[(&str, &str)]) -> Connection {
        let mut c = Connection::open_in_memory().unwrap();
        migrate_to(&mut c, 13).unwrap();
        for (k, v) in old {
            c.execute("INSERT INTO settings (key, value) VALUES (?1, ?2)", [k, v]).unwrap();
        }
        migrate(&mut c).unwrap();
        c
    }

    #[test]
    fn outlook_folders_are_listed_again_whatever_is_left_in_them() {
        let mut c = Connection::open_in_memory().unwrap();
        migrate_to(&mut c, 22).unwrap();
        let folder = |c: &Connection, provider: &str, name: &str, messages: i64| {
            c.execute("INSERT INTO accounts (provider, email) VALUES (?1, ?2)", [provider, name]).unwrap();
            let a = c.last_insert_rowid();
            let f = insert_folder(c, a, name, "inbox", "Inbox").unwrap().id;
            set_delta_link(c, f, Some("link")).unwrap();
            c.execute(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?3)
                 INSERT INTO messages (account_id, folder_id, remote_id, conversation_id, subject, received_at)
                 SELECT ?1, ?2, 'm' || i, 'c' || i, '', '2026-10-20T10:00:00Z' FROM n",
                params![a, f, messages],
            )
            .unwrap();
            f
        };
        let (big, small, gmail) = (folder(&c, "microsoft", "big", 5000), folder(&c, "microsoft", "small", 4000), folder(&c, "google", "gmail", 5000));
        migrate(&mut c).unwrap();
        let link = |f: i64| c.query_row("SELECT delta_link FROM folders WHERE id = ?1", [f], |r| r.get::<_, Option<String>>(0)).unwrap();
        assert_eq!((link(big), link(small).as_deref(), link(gmail).as_deref()), (None, None, Some("link")));
    }

    #[test]
    fn drafts_from_before_their_attachments_were_noted_keep_them_and_come_in_again() {
        let mut c = Connection::open_in_memory().unwrap();
        migrate_to(&mut c, 30).unwrap();
        c.execute_batch(
            r#"INSERT INTO accounts (id, provider, email, token_blob) VALUES (1, 'microsoft', 'b@x.com', x'00');
               INSERT INTO draft_files (id, name, mime, size, data) VALUES (4, 'plan.pdf', 'application/pdf', 3, x'010203'), (9, 'b.txt', '', 1, x'00');
               INSERT INTO drafts (id, account_id, data, remote_id, remote_version, dirty) VALUES
                 (1, 1, '{"imported":true}', 'R1', 'v', 0), (2, 1, '{"imported":true}', 'R2', 'v', 1), (3, 1, '{"kind":"reply"}', 'R3', 'v', 0), (4, 1, 'unreadable', 'R4', 'v', 0);"#,
        )
        .unwrap();
        migrate(&mut c).unwrap();
        assert_eq!(crate::draft_files::data(&c, 4).unwrap().as_deref(), Some(&[1u8, 2, 3][..]));
        assert_eq!(crate::draft_files::remote_id(&c, 4).unwrap().as_deref(), Some(""), "not known which it is in Outlook");
        crate::draft_files::remove(&c, &[9]).unwrap();
        assert_eq!(crate::draft_files::add(&c, "c.txt", "", b"x").unwrap().id, 10);
        // Its pictures were left out: an unchanged one from Outlook is fetched again.
        let versions: Vec<Option<String>> = c.prepare("SELECT remote_version FROM drafts ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().map(|v| v.unwrap()).collect();
        assert_eq!(versions[0], Some(crate::drafts::unnoted("v")));
        assert_eq!(versions[1..], [Some("v".into()), Some("v".into()), Some("v".into())]);
    }

    #[test]
    fn a_draft_from_before_ids_were_kept_apart_never_answers_another_message() {
        let mut c = Connection::open_in_memory().unwrap();
        migrate_to(&mut c, 21).unwrap();
        c.execute_batch(
            r#"INSERT INTO accounts (id, provider, email, token_blob) VALUES (1, 'microsoft', 'b@x.com', x'00');
               INSERT INTO folders (id, account_id, remote_id, role, name) VALUES (1, 1, 'INBOX', 'inbox', 'Inbox');
               INSERT INTO messages (id, account_id, folder_id, remote_id, conversation_id, received_at) VALUES (4, 1, 1, 'kept', 'c-kept', '2026-10-01T10:00:00Z');
               INSERT INTO drafts (account_id, data) VALUES (1, '{"kind":"forward","referenceMessageId":7,"conversationId":"c-gone"}'), (1, 'unreadable'), (1, '{"kind":"new","referenceMessageId":null}');
               INSERT INTO outbox (account_id, remote_id, op) VALUES (1, 'gone', '{"type":"send","kind":"reply","body":"","referenceMessageId":9}'), (1, 'kept', '{"type":"setRead","value":true}');"#,
        )
        .unwrap();
        migrate(&mut c).unwrap();
        upsert_message(&c, 1, 1, &MessageUpsert { remote_id: "other".into(), conversation_id: Some("c-other".into()), received_at: Some("2026-10-02T10:00:00Z".into()), ..Default::default() }).unwrap();
        let id: i64 = c.query_row("SELECT id FROM messages WHERE remote_id = 'other'", [], |r| r.get(0)).unwrap();
        assert_eq!(id, 10);
        // And one whose id was given away before the update.
        assert_eq!(answered_message(&c, 1, id, Some("c-gone")).unwrap(), None);
        assert_eq!(answered_message(&c, 1, id, Some("c-other")).unwrap().as_deref(), Some("other"));
        assert_eq!(answered_message(&c, 1, id, None).unwrap().as_deref(), Some("other"));
        assert_eq!(answered_message(&c, 2, id, Some("c-other")).unwrap(), None, "another account's");
    }

    #[test]
    fn an_occurrences_answer_on_its_way_survives_the_migration() {
        let mut c = Connection::open_in_memory().unwrap();
        migrate_to(&mut c, 21).unwrap();
        c.execute_batch(
            r#"INSERT INTO accounts (id, provider, email, token_blob) VALUES (1, 'microsoft', 'b@x.com', x'00');
               INSERT INTO events (account_id, remote_id, subject, start_at, end_at, response, event_type, has_details, series_master_id) VALUES
                 (1, 's', 'Standup', '2026-10-01T03:00:00Z', '2026-10-01T03:15:00Z', 'accepted', 'seriesMaster', 1, NULL),
                 (1, 'waiting', '', '2026-10-27T03:00:00Z', '2026-10-27T03:15:00Z', 'declined', 'occurrence', 0, 's'),
                 (1, 'old', '', '2026-10-28T03:00:00Z', '2026-10-28T03:15:00Z', 'tentativelyAccepted', 'occurrence', 0, 's');
               INSERT INTO outbox (account_id, remote_id, op) VALUES (1, 'waiting', '{"type":"respond","response":"decline"}');"#,
        )
        .unwrap();
        migrate(&mut c).unwrap();
        let response = |id: &str| c.query_row("SELECT response FROM event_view WHERE remote_id = ?1", [id], |r| r.get::<_, String>(0)).unwrap();
        assert_eq!((response("waiting").as_str(), response("old").as_str()), ("declined", "accepted"));
    }

    /// An account in a database from before accounts had all their columns.
    fn old_account(c: &Connection, provider: &str, email: &str) -> i64 {
        c.query_row("INSERT INTO accounts (provider, email, token_blob) VALUES (?1, ?2, x'00') RETURNING id", [provider, email], |r| r.get(0)).unwrap()
    }

    #[test]
    fn a_removed_accounts_number_isnt_given_to_another() {
        let mut c = Connection::open_in_memory().unwrap();
        migrate(&mut c).unwrap();
        let add = |c: &Connection, who: &str| upsert_account(c, "microsoft", who, None, b"t").unwrap().id;
        let (a, b) = (add(&c, "a@x.com"), add(&c, "b@x.com"));
        assert_eq!(add(&c, "a@x.com"), a, "signed in again, it's the same");
        delete_account(&c, b).unwrap();
        delete_account(&c, a).unwrap();
        let c1 = add(&c, "c@x.com");
        assert!(c1 > b);
        let shared = insert_shared_account(&c, c1, "sales@x.com", None).unwrap();
        delete_account(&c, shared).unwrap();
        assert!(insert_shared_account(&c, c1, "help@x.com", None).unwrap() > shared, "nor a shared mailbox's");
    }

    #[test]
    fn a_new_account_never_gets_a_removed_ones_labels_and_folders() {
        let mut c = Connection::open_in_memory().unwrap();
        migrate_to(&mut c, 21).unwrap();
        let a = old_account(&c, "google", "a@x.com");
        for (k, v) in [(format!("gmail_snooze_label:{a}"), "Label_7"), ("gmail_history:99".into(), "1"), ("snooze_folder:99".into(), "F")] {
            c.execute("INSERT INTO settings (key, value) VALUES (?1, ?2)", params![k, v]).unwrap();
        }
        migrate(&mut c).unwrap();
        let left = |c: &Connection| -> Vec<String> {
            let mut s = c.prepare("SELECT key FROM settings WHERE key LIKE 'gmail%' OR key LIKE 'snooze%'").unwrap();
            s.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
        };
        assert_eq!(left(&c), [format!("gmail_snooze_label:{a}")]);
        delete_account(&c, a).unwrap();
        assert!(left(&c).is_empty());
    }

    #[test]
    fn old_mail_with_a_change_on_its_way_isnt_pruned() {
        let (db, a, f) = seed();
        db.with(|c| {
            upsert_message(c, a, f, &msg("old", "c-old", "2025-01-01T10:00:00Z", true))?;
            crate::outbox::enqueue(c, a, Some("old"), &crate::outbox::Op::SetRead { value: true }, std::time::Duration::ZERO)?;
            assert_eq!(prune_older_than(c, f, "2026-09-01T00:00:00Z")?, 0);
            c.execute("DELETE FROM outbox", [])?;
            assert_eq!(prune_older_than(c, f, "2026-09-01T00:00:00Z")?, 1);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn events_synced_before_reminders_are_fetched_again_and_still_show_meanwhile() {
        let mut c = Connection::open_in_memory().unwrap();
        migrate_to(&mut c, 19).unwrap();
        let a = old_account(&c, "microsoft", "b@x.com");
        c.execute("INSERT INTO events (account_id, remote_id, subject, start_at, end_at) VALUES (?1, 'e', 'Standup', '2026-10-27T03:00:00Z', '2026-10-27T03:15:00Z')", [a]).unwrap();
        c.execute("INSERT INTO calendar_sync (account_id, delta_link, window_start, window_end) VALUES (?1, 'link', '', '')", [a]).unwrap();
        migrate(&mut c).unwrap();
        let link: Option<String> = c.query_row("SELECT delta_link FROM calendar_sync", [], |r| r.get(0)).unwrap();
        assert_eq!(link, None);
        let (subject, reminders): (String, Option<String>) = c.query_row("SELECT subject, reminders FROM event_view", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((subject.as_str(), reminders), ("Standup", None));
    }

    fn json_settings(c: &Connection, prefix: &str) -> Vec<(String, serde_json::Value)> {
        settings_with_prefix(c, prefix).unwrap().into_iter().map(|(k, v)| (k, serde_json::from_str(&v).unwrap())).collect()
    }

    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct NameQuery {
        name: String,
        query: String,
    }

    #[test]
    fn splits_become_one_setting_each_in_their_order() {
        let c = migrated_from_13(&[(
            "splits",
            r#"[{"name":"Important","query":"is:focused"},{"name":"Boss","query":"from:boss@contoso.com"},{"name":"Other","query":"is:other"},{"name":7},"junk"]"#,
        )]);
        let splits: Vec<NameQuery> = crate::items::load_ordered(&c, "split:").unwrap().into_iter().map(|(_, s)| s).collect();
        // The old Important default goes (it would claim nearly all mail); bad entries are skipped.
        assert_eq!(
            splits,
            [
                NameQuery { name: "Boss".into(), query: "from:boss@contoso.com".into() },
                NameQuery { name: "Other".into(), query: "is:other".into() }
            ]
        );
        assert_eq!(get_setting(&c, "splits").unwrap(), None);
        assert_eq!(get_setting(&c, "split:other").unwrap(), None, "the fixed id is only for the default");
    }

    #[test]
    fn an_important_split_made_after_the_built_in_inbox_stays() {
        let c = migrated_from_13(&[("splits", r#"[{"name":"Important","query":"is:focused"}]"#), ("splits_builtin_inbox", "1")]);
        let splits: Vec<(String, NameQuery)> = crate::items::load_ordered(&c, "split:").unwrap();
        assert_eq!(splits.len(), 1);
        assert_eq!(splits[0].1.name, "Important");
        assert_eq!(get_setting(&c, "splits_builtin_inbox").unwrap(), None);
    }

    #[test]
    fn new_and_unreadable_split_lists_get_the_default_other_tab() {
        for old in [&[][..], &[("splits", "not json")][..], &[("splits", r#"{"name":"x"}"#)][..]] {
            let c = migrated_from_13(old);
            let splits: Vec<(String, NameQuery)> = crate::items::load_ordered(&c, "split:").unwrap();
            assert_eq!(splits, [("other".to_string(), NameQuery { name: "Other".into(), query: "is:other".into() })], "{old:?}");
        }
        // An empty list stays empty.
        let c = migrated_from_13(&[("splits", "[]")]);
        assert!(settings_with_prefix(&c, "split:").unwrap().is_empty());
        // And so does a fresh database's: Other comes from the migration, not on every load.
        let c = Db::open_in_memory().unwrap();
        assert_eq!(c.with(|c| Ok(settings_with_prefix(c, "split:")?.len())).unwrap(), 1);
    }

    #[test]
    fn snippets_and_signatures_become_one_setting_each() {
        let c = migrated_from_13(&[
            ("snippets", r#"[{"name":"Thanks","body":"Thanks {first_name}!"},{"name":"intro","body":"Hi"},{"name":"","body":"x"},{"body":"no name"}]"#),
            (
                "signatures",
                r#"[{"address":"priya@fabrikam.io","html":"<p>Priya</p>","replies":true},{"address":"it@contoso.com","html":"","managed":true},{"html":"no address"}]"#,
            ),
        ]);
        assert_eq!(
            json_settings(&c, "snippet:"),
            [
                ("intro".to_string(), serde_json::json!({ "name": "intro", "body": "Hi", "order": 2 })),
                ("thanks".to_string(), serde_json::json!({ "name": "Thanks", "body": "Thanks {first_name}!", "order": 1 })),
            ]
        );
        assert_eq!(
            json_settings(&c, "signature:"),
            [
                ("it@contoso.com".to_string(), serde_json::json!({ "html": "", "replies": false, "managed": true })),
                ("priya@fabrikam.io".to_string(), serde_json::json!({ "html": "<p>Priya</p>", "replies": true, "managed": false })),
            ]
        );
        assert_eq!(get_setting(&c, "snippets").unwrap(), None);
        assert_eq!(get_setting(&c, "signatures").unwrap(), None);
    }

    #[test]
    fn unreadable_snippets_and_signatures_dont_stop_the_migration() {
        let c = migrated_from_13(&[("snippets", "{oops"), ("signatures", "42"), ("layout", "list")]);
        assert!(settings_with_prefix(&c, "snippet:").unwrap().is_empty());
        assert!(settings_with_prefix(&c, "signature:").unwrap().is_empty());
        assert_eq!(get_setting(&c, "layout").unwrap().as_deref(), Some("list"), "other settings are untouched");
    }

    #[test]
    fn accounts_already_here_join_the_synced_list_queued_to_go_up() {
        let mut c = Connection::open_in_memory().unwrap();
        migrate_to(&mut c, 17).unwrap();
        c.execute("INSERT INTO accounts (provider, email, display_name, oauth_app) VALUES ('microsoft', 'Boris@Work.example', 'Boris', 'custom')", []).unwrap();
        c.execute("INSERT INTO accounts (provider, email) VALUES ('google', 'sam@gmail.com')", []).unwrap();
        migrate(&mut c).unwrap();
        let items: Vec<(String, serde_json::Value)> = json_settings(&c, "account:");
        assert_eq!(
            items,
            [
                ("google:sam@gmail.com".to_string(), serde_json::json!({ "app": "builtin", "name": null })),
                ("microsoft:boris@work.example".to_string(), serde_json::json!({ "app": "custom", "name": "Boris" })),
            ]
        );
        let dirty = crate::sync::store::dirty(&c, 100).unwrap();
        assert_eq!(dirty.len(), 2);
        assert!(dirty.iter().all(|d| d.hlc == crate::sync::hlc::ZERO && d.server_seq.is_none()));
    }

    #[test]
    fn changing_an_app_signs_out_only_its_accounts() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let builtin = upsert_account(c, "microsoft", "a@work.example", None, b"t")?.id;
            let custom = upsert_account(c, "microsoft", "b@work.example", None, b"t")?.id;
            set_account_app(c, custom, "custom")?;
            assert_eq!(account_app(c, custom)?, ("microsoft".into(), "custom".into()));

            clear_app_tokens(c, "microsoft", "custom")?;
            let signed_in: Vec<(i64, bool)> = list_accounts(c)?.into_iter().map(|a| (a.id, a.signed_in)).collect();
            assert_eq!(signed_in, [(builtin, true), (custom, false)]);

            // Signing in again keeps the row; the caller records the app it used this time.
            let again = upsert_account(c, "microsoft", "b@work.example", None, b"u")?;
            assert_eq!((again.id, again.oauth_app.as_str()), (custom, "custom"));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_database_from_a_newer_build_is_refused_untouched() {
        let tmp = TempDir::new("newer");
        let path = tmp.0.join("peetmail.db");
        let newer = MIGRATIONS.len() as i64 + 1;
        Connection::open(&path).unwrap().pragma_update(None, "user_version", newer).unwrap();

        let err = Db::open(&path).err().expect("a newer schema must not open").to_string();
        assert!(err.contains("newer version of PeetMail"), "{err}");
        assert_eq!(user_version(&path), newer);
        assert!(backups(&tmp.0).is_empty());
    }

    #[test]
    fn an_older_database_is_backed_up_before_migrating() {
        let tmp = TempDir::new("upgrade");
        let path = tmp.0.join("peetmail.db");
        {
            let mut c = Connection::open(&path).unwrap();
            migrate_to(&mut c, 3).unwrap();
            set_setting(&c, "cache_days", "before").unwrap();
        }

        let db = Db::open(&path).unwrap();
        assert_eq!(db.migrated_from(), Some(3), "the health check looks at migrated databases");
        drop(db);

        assert_eq!(user_version(&path), MIGRATIONS.len() as i64);
        assert_eq!(backups(&tmp.0), ["peetmail.db.v3.bak"]);
        let backup = Connection::open(tmp.0.join("peetmail.db.v3.bak")).unwrap();
        assert_eq!(backup.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), 3);
        assert_eq!(get_setting(&backup, "cache_days").unwrap().as_deref(), Some("before"));
    }

    /// A mailbox as 0.2.0 left it (schema 13, the Stable release before 0.3.0), with every kind
    /// of work it could have waiting, as that version wrote it.
    fn stable_0_2_0(path: &Path, messages: i64) {
        let mut c = Connection::open(path).unwrap();
        migrate_to(&mut c, 13).unwrap();
        c.execute_batch(
            r#"INSERT INTO accounts (id, provider, email, display_name, token_blob) VALUES (1, 'microsoft', 'a@work.example', 'Alex', x'01'), (2, 'google', 'b@gmail.example', NULL, x'02');
               INSERT INTO settings (key, value) VALUES
                 ('splits', '[{"name":"Team","query":"from:@work.example"}]'),
                 ('snippets', '[{"name":"Thanks","body":"Thank you!"}]'),
                 ('signatures', '[{"address":"a@work.example","html":"<p>Alex</p>","replies":true,"managed":false}]'),
                 ('cache_days', '90');
               INSERT INTO folders (id, account_id, remote_id, role, name, delta_link) VALUES
                 (1, 1, 'INBOX', 'inbox', 'Inbox', 'link'), (2, 1, 'ARCH', 'archive', 'Archive', 'link'), (3, 2, 'gmail:inbox', 'inbox', 'Inbox', NULL);
               INSERT INTO snoozes VALUES (1, 'c3', '2027-01-04T09:00:00.000Z');
               INSERT INTO recent_opens VALUES (1, 'c1', '2026-12-01T00:00:00Z');
               INSERT INTO events (id, account_id, remote_id, start_at, end_at, response, web_link) VALUES (1, 1, 'e1', '2027-01-04T09:00:00Z', '2027-01-04T10:00:00Z', 'accepted', 'https://x');
               INSERT INTO calendar_sync VALUES (1, 'link', '2026-11-01', '2027-04-01');
               INSERT INTO draft_files (id, name, mime, size, data) VALUES (7, 'plan.pdf', 'application/pdf', 3, x'010203');
               INSERT INTO drafts (id, account_id, data, seq, remote_id, remote_version, dirty, hidden) VALUES
                 (4, 1, '{"kind":"reply","referenceMessageId":2,"conversationId":"c2","to":"sam@x.example","cc":"","bcc":"","subject":"Re: Two","body":"Hi","html":"<p>Hi</p>","attachments":[{"id":7,"name":"plan.pdf","mime":"application/pdf","size":3}],"droppedAttachments":[],"imported":false}', 3, 'D4', 'v1', 0, 0),
                 (5, 1, '{"kind":"new","subject":"Going"}', 1, NULL, NULL, 1, 1);"#,
        )
        .unwrap();
        c.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1)
             INSERT INTO messages (id, account_id, folder_id, remote_id, conversation_id, subject, from_address, received_at, sort_at, preview)
             SELECT i, 1 + (i % 10 = 0), CASE WHEN i % 10 = 0 THEN 3 ELSE 1 + i % 2 END, 'm' || i, 'c' || i, 'Subject ' || i, 'sam@x.example', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z', 'A few words about ' || i FROM n",
            [messages],
        )
        .unwrap();
        c.execute("INSERT INTO message_bodies SELECT id, '<p>' || hex(zeroblob(1000)) || '</p>', 2007, '2026-12-01', '2026-12-01' FROM messages WHERE id % 3 = 0", []).unwrap();
        c.execute("INSERT INTO message_invites (message_id, uid, method) VALUES (1, 'u', 'REQUEST')", []).unwrap();
        for (remote, op, at) in [
            (Some("m1"), r#"{"type":"setRead","value":true}"#, "2026-12-01"),
            (Some("m1"), r#"{"type":"setFlag","value":true}"#, "2026-12-01"),
            (Some("m3"), r#"{"type":"move","destination":"archive"}"#, "2026-12-01"),
            (Some("m2"), r#"{"type":"send","kind":"reply","to":["sam@x.example"],"cc":[],"subject":"Re: Two","body":"Later","html":"<p>Later</p>","sendAt":"2099-01-01T09:00:00Z","referenceMessageId":2,"attachments":[{"id":7,"name":"plan.pdf","mime":"application/pdf","size":3}],"draftId":5}"#, "2099-01-01T09:00:00.000Z"),
            (Some("e1"), r#"{"type":"respond","response":"accept"}"#, "2026-12-01"),
            (Some("local:1"), r#"{"type":"createEvent","subject":"Lunch","start":"2027-01-04T01:00:00Z","end":"2027-01-04T02:00:00Z","allDay":false,"location":null,"timeZone":"UTC"}"#, "2026-12-01"),
            (Some("e1"), r#"{"type":"updateEvent","changes":{"subject":"New","times":null,"location":null,"descriptionHtml":null,"attendees":null,"showAs":null,"reminder":{"minutes":15},"sensitivity":null}}"#, "2026-12-01"),
            (Some("e1"), r#"{"type":"deleteEvent","cancel":true,"comment":"Sorry"}"#, "2026-12-01"),
            (None, r#"{"type":"pushDraft","draft":4}"#, "2026-12-01"),
            (Some("D9"), r#"{"type":"deleteDraft"}"#, "2026-12-01"),
        ] {
            c.execute("INSERT INTO outbox (account_id, remote_id, op, not_before) VALUES (1, ?1, ?2, ?3)", params![remote, op, at]).unwrap();
        }
    }

    #[test]
    fn a_whole_mailbox_from_the_last_stable_release_upgrades_with_its_waiting_work() {
        let tmp = TempDir::new("stable");
        let path = tmp.0.join("peetmail.db");
        stable_0_2_0(&path, 300);
        let old = Connection::open(&path).unwrap();
        let ops_of = |c: &Connection| -> Vec<(i64, Option<String>, String, String)> {
            c.prepare("SELECT id, remote_id, op, not_before FROM outbox ORDER BY id").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap().map(|r| r.unwrap()).collect()
        };
        let waiting = ops_of(&old);
        drop(old);

        let db = Db::open(&path).unwrap();
        assert_eq!(backups(&tmp.0), ["peetmail.db.v13.bak"]);
        db.with(|c| {
            assert_eq!(c.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?, "ok");
            assert!(!c.prepare("PRAGMA foreign_key_check")?.exists([])?, "a row whose owner is gone");
            let count = |sql: &str| c.query_row(sql, [], |r| r.get::<_, i64>(0));
            for (sql, n) in [
                ("SELECT COUNT(*) FROM messages", 300),
                ("SELECT COUNT(*) FROM message_bodies", 100),
                ("SELECT COUNT(*) FROM messages_fts WHERE messages_fts MATCH 'subject'", 300),
                ("SELECT COUNT(*) FROM accounts WHERE token_blob IS NOT NULL", 2),
                ("SELECT COUNT(*) FROM snoozes", 1),
                ("SELECT COUNT(*) FROM recent_opens", 1),
                ("SELECT COUNT(*) FROM event_view WHERE response = 'accepted'", 1),
                ("SELECT COUNT(*) FROM draft_files WHERE data = x'010203'", 1),
                ("SELECT COUNT(*) FROM settings WHERE key LIKE 'split:%' AND json_extract(value, '$.name') = 'Team'", 1),
                ("SELECT COUNT(*) FROM settings WHERE key IN ('snippet:thanks', 'signature:a@work.example')", 2),
            ] {
                assert_eq!(count(sql)?, n, "{sql}");
            }
            assert_eq!(get_setting(c, "cache_days")?.as_deref(), Some("90"));

            // Everything waiting is there, unchanged and in order, and this version can read it.
            assert_eq!(ops_of(c), waiting);
            let ops: Vec<crate::outbox::Op> = waiting.iter().map(|(_, _, op, _)| serde_json::from_str(op).unwrap_or_else(|e| panic!("{op}: {e}"))).collect();
            assert_eq!(ops[2], crate::outbox::Op::move_to("archive"));
            let crate::outbox::Op::Send(send) = &ops[3] else { panic!("{:?}", ops[3]) };
            assert_eq!((send.send_at.as_deref(), send.attachments[0].id, send.draft_id), (Some("2099-01-01T09:00:00Z"), 7, Some(5)));
            let draft = crate::drafts::get(c, 4)?.expect("the draft is still there");
            assert_eq!((draft.doc.subject.as_str(), draft.doc.reference_message_id, draft.doc.attachments[0].id), ("Re: Two", Some(2), 7));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_dev_copy_forgets_work_queued_for_the_server() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = upsert_account(c, "microsoft", "b@x.com", None, b"t").unwrap().id;
            crate::outbox::enqueue(c, a, Some("m1"), &crate::outbox::Op::SetRead { value: true }, std::time::Duration::ZERO).unwrap();
            c.execute("INSERT INTO drafts (account_id, data) VALUES (?1, '{}')", [a]).unwrap();
            c.execute("INSERT INTO snoozes (account_id, conversation_id, until) VALUES (?1, 'c1', '2000-01-01T00:00:00.000Z')", [a]).unwrap();
            assert_eq!(crate::drafts::unpushed(c).unwrap().len(), 1);

            for key in ["agent_access", "agent_mail:1", "agent_chat:teams:1", "agent_program"] {
                set_setting(c, key, "1").unwrap();
            }
            forget_pending_work(c).unwrap();
            let snoozes: i64 = c.query_row("SELECT COUNT(*) FROM snoozes", [], |r| r.get(0)).unwrap();
            assert_eq!(snoozes, 0, "a stale snooze would move mail on the server");
            let queued: i64 = c.query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get(0)).unwrap();
            assert_eq!(queued, 0);
            assert!(crate::drafts::unpushed(c).unwrap().is_empty());
            let drafts: i64 = c.query_row("SELECT COUNT(*) FROM drafts", [], |r| r.get(0)).unwrap();
            assert_eq!(drafts, 1, "the draft itself stays");
            let agents: i64 = c.query_row("SELECT COUNT(*) FROM settings WHERE key LIKE 'agent%'", [], |r| r.get(0)).unwrap();
            assert_eq!(agents, 0, "nobody let agents in to the copy");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn forgetting_pending_work_copes_with_an_older_schema() {
        let mut c = Connection::open_in_memory().unwrap();
        migrate_to(&mut c, 2).unwrap(); // an outbox, but no snoozes or drafts yet
        forget_pending_work(&c).unwrap();
    }

    #[test]
    fn outbox_ids_survive_the_migration_and_are_never_reused() {
        let mut c = Connection::open_in_memory().unwrap();
        migrate_to(&mut c, 14).unwrap();
        let a = old_account(&c, "microsoft", "b@x.com");
        c.execute("INSERT INTO outbox (id, account_id, remote_id, op) VALUES (7, ?1, 'm1', '{}')", [a]).unwrap();
        migrate(&mut c).unwrap();
        let kept: (i64, String) = c.query_row("SELECT id, remote_id FROM outbox", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(kept, (7, "m1".into()));

        // Emptied, the queue carries on from the highest id it has used.
        c.execute("DELETE FROM outbox", []).unwrap();
        let next = crate::outbox::enqueue(&c, a, Some("m2"), &crate::outbox::Op::SetRead { value: true }, std::time::Duration::ZERO).unwrap();
        assert_eq!(next, 8);
    }

    #[test]
    fn new_and_current_databases_are_not_backed_up() {
        let tmp = TempDir::new("current");
        let path = tmp.0.join("peetmail.db");
        assert_eq!(Db::open(&path).unwrap().migrated_from(), None, "a new database isn't a migration");
        assert_eq!(Db::open(&path).unwrap().migrated_from(), None);
        assert!(backups(&tmp.0).is_empty());
    }

    #[test]
    fn only_the_newest_backups_are_kept() {
        let tmp = TempDir::new("prune");
        for v in [1, 2, 5, 7] {
            std::fs::write(tmp.0.join(format!("peetmail.db.v{v}.bak")), b"x").unwrap();
        }
        std::fs::write(tmp.0.join("other.db.v1.bak"), b"x").unwrap();
        prune_backups(&tmp.0, "peetmail.db", 2);
        assert_eq!(backups(&tmp.0), ["other.db.v1.bak", "peetmail.db.v5.bak", "peetmail.db.v7.bak"]);
    }

    fn seed() -> (Db, i64, i64) {
        let db = Db::open_in_memory().unwrap();
        let (a, f) = db
            .with(|c| {
                let a = upsert_account(c, "microsoft", "boris@example.com", Some("Boris"), b"x")?;
                let f = insert_folder(c, a.id, "inbox-remote", "inbox", "Inbox")?;
                Ok((a.id, f.id))
            })
            .unwrap();
        (db, a, f)
    }

    fn msg(id: &str, conv: &str, at: &str, read: bool) -> MessageUpsert {
        MessageUpsert {
            remote_id: id.into(),
            conversation_id: Some(conv.into()),
            subject: Some(format!("subject {id}")),
            received_at: Some(at.into()),
            is_read: Some(read),
            ..Default::default()
        }
    }

    #[test]
    fn unread_messages_are_the_views_own() {
        let (db, a, inbox) = seed();
        db.with(|c| {
            let archive = insert_folder(c, a, "archive-remote", "archive", "Archive")?.id;
            upsert_message(c, a, inbox, &msg("1", "c1", "2026-10-01T10:00:00Z", false))?;
            upsert_message(c, a, inbox, &msg("2", "c1", "2026-10-01T11:00:00Z", false))?;
            upsert_message(c, a, inbox, &msg("3", "c2", "2026-10-01T12:00:00Z", true))?;
            upsert_message(c, a, inbox, &msg("4", "c3", "2026-10-01T13:00:00Z", false))?;
            upsert_message(c, a, archive, &msg("5", "c4", "2026-10-01T14:00:00Z", false))?;
            // The rest of a conversation, archived or deleted, isn't what the inbox shows.
            upsert_message(c, a, archive, &msg("6", "c1", "2026-09-30T10:00:00Z", false))?;
            let found = |c: &Connection, q: &str| -> Result<Vec<(i64, String, String)>> {
                Ok(unread_messages(c, Scope::Inbox, &crate::query::compile(q))?.into_iter().map(|(a, conv, m)| (a, conv, m.remote_id)).collect())
            };
            let of = |conv: &str, id: &str| (a, conv.to_string(), id.to_string());
            assert_eq!(found(c, "")?, [of("c1", "1"), of("c1", "2"), of("c3", "4")]);
            assert_eq!(found(c, "subject:2")?, [of("c1", "2")]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn threads_group_by_conversation_newest_first() {
        let (db, a, f) = seed();
        db.with(|c| {
            upsert_message(c, a, f, &msg("m1", "c1", "2026-10-01T10:00:00Z", true))?;
            upsert_message(c, a, f, &msg("m2", "c1", "2026-10-03T10:00:00Z", false))?;
            upsert_message(c, a, f, &msg("m3", "c2", "2026-10-02T10:00:00Z", false))?;
            let t = list_threads(c, Scope::Folder(f), &crate::query::compile(""), None, 10)?;
            assert_eq!(t.len(), 2);
            assert_eq!(t[0].conversation_id, "c1");
            assert_eq!(t[0].subject, "subject m2");
            assert_eq!(t[0].message_count, 2);
            assert_eq!(t[0].unread_count, 1);
            assert_eq!(t[1].conversation_id, "c2");

            let cur = Cursor { sort_at: t[0].sort_at.clone(), message_id: t[0].message_id };
            let page2 = list_threads(c, Scope::Folder(f), &crate::query::compile(""), Some(&cur), 10)?;
            assert_eq!(page2.len(), 1);
            assert_eq!(page2[0].conversation_id, "c2");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn server_search_results_survive_the_prune_until_the_search_closes() {
        let (db, a, f) = seed();
        db.with(|c| {
            // m1 is cached; the server search finds it and m2 (older than the window), and
            // opening m2's conversation brings m3.
            upsert_message(c, a, f, &msg("m1", "c1", "2026-10-01T10:00:00Z", true))?;
            keep_search_result(c, a, f, &msg("m1", "c1", "2026-10-01T10:00:00Z", true), true)?;
            keep_search_result(c, a, f, &msg("m2", "c2", "2025-01-01T10:00:00Z", true), true)?;
            keep_search_result(c, a, f, &msg("m3", "c2", "2025-01-02T10:00:00Z", true), false)?;
            assert!(has_added_search_mail(c, a, "c2")?);
            assert!(!has_added_search_mail(c, a, "c1")?, "c1 was all cached already");

            // Sync's prune leaves them alone while the search is open.
            assert_eq!(prune_older_than(c, f, "2026-09-01T00:00:00Z")?, 0);

            // Results are the hits (local matches or not), not the rest of their conversation.
            let hits = crate::query::with_server_hits(crate::query::compile("nomatch"), "nomatch");
            let rows = list_threads(c, Scope::AllMail, &hits, None, 10)?;
            let convs: Vec<&str> = rows.iter().map(|t| t.conversation_id.as_str()).collect();
            assert_eq!(convs, ["c1", "c2"]);
            assert_eq!(rows[1].message_count, 1, "m3 is in c2's conversation but not a hit");
            assert_eq!(get_thread(c, a, "c2", None)?.len(), 2, "the reader shows the whole conversation");

            // Closing the search drops what it added and keeps what was cached.
            assert_eq!(clear_search_cache(c)?, 2);
            let left: Vec<String> = c.prepare("SELECT remote_id FROM messages")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            assert_eq!(left, ["m1"]);
            assert_eq!(c.query_row("SELECT COUNT(*) FROM search_cache", [], |r| r.get::<_, i64>(0))?, 0);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn ids_freed_by_closing_a_search_are_never_handed_out_again() {
        let (db, a, f) = seed();
        db.with(|c| {
            upsert_message(c, a, f, &msg("m1", "c1", "2026-10-01T10:00:00Z", true))?;
            keep_search_result(c, a, f, &msg("old", "c2", "2025-01-01T10:00:00Z", true), true)?;
            let freed: i64 = c.query_row("SELECT id FROM messages WHERE remote_id = 'old'", [], |r| r.get(0))?;
            clear_search_cache(c)?;
            // A draft replying to the search result still holds `freed`: new mail mustn't take it.
            upsert_message(c, a, f, &msg("new", "c3", "2026-10-02T10:00:00Z", false))?;
            let id: i64 = c.query_row("SELECT id FROM messages WHERE remote_id = 'new'", [], |r| r.get(0))?;
            assert!(id > freed, "{id} must be above the freed {freed}");
            assert!(message_remote(c, freed)?.is_none(), "the draft finds its original gone, not another message");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn mail_sync_stores_is_not_dropped_when_the_search_closes() {
        let (db, a, f) = seed();
        db.with(|c| {
            // The search found it before sync did (first sync, or a message just arriving).
            keep_search_result(c, a, f, &msg("m1", "c1", "2026-10-01T10:00:00Z", false), true)?;
            upsert_message(c, a, f, &msg("m1", "c1", "2026-10-01T10:00:00Z", false))?;
            assert_eq!(clear_search_cache(c)?, 0);
            assert_eq!(c.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get::<_, i64>(0))?, 1);

            // A partial update (opening it marked it read) isn't sync storing it.
            keep_search_result(c, a, f, &msg("m2", "c2", "2025-01-01T10:00:00Z", false), true)?;
            upsert_message(c, a, f, &MessageUpsert { remote_id: "m2".into(), is_read: Some(true), ..Default::default() })?;
            assert_eq!(clear_search_cache(c)?, 1);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_snoozed_search_result_stays_when_the_search_closes() {
        let (db, a, f) = seed();
        db.with(|c| {
            keep_search_result(c, a, f, &msg("m1", "c1", "2025-01-01T10:00:00Z", true), true)?;
            let snoozed = ensure_local_folder(c, a, crate::actions::SNOOZED_ROLE, "Snoozed")?.id;
            c.execute("UPDATE messages SET folder_id = ?1", [snoozed])?;
            assert_eq!(clear_search_cache(c)?, 0);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_panic_while_holding_the_connection_doesnt_break_every_later_call() {
        let db = Db::open_in_memory().unwrap();
        let hit = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = db.with(|c| {
                let tx = c.transaction()?;
                tx.execute("INSERT INTO settings (key, value) VALUES ('cache_days', 'done')", [])?;
                panic!("bug inside a transaction");
                #[allow(unreachable_code)]
                Ok(())
            });
        }));
        assert!(hit.is_err());
        // The lock is usable again, and the half-done transaction was rolled back.
        assert_eq!(db.with(|c| get_setting(c, "cache_days")).unwrap(), None);
        db.with(|c| set_setting(c, "cache_days", "ok")).unwrap();
        assert_eq!(db.with(|c| get_setting(c, "cache_days")).unwrap().as_deref(), Some("ok"));
    }

    #[test]
    fn unified_inbox_spans_signed_in_accounts() {
        let (db, a, f) = seed();
        db.with(|c| {
            let b = upsert_account(c, "microsoft", "boris@work.example", None, b"t")?.id;
            let fb = insert_folder(c, b, "B-INBOX", "inbox", "Inbox")?.id;
            let b_sent = insert_folder(c, b, "B-SENT", "sentitems", "Sent")?.id;
            upsert_message(c, a, f, &msg("m1", "c1", "2026-10-01T10:00:00Z", false))?;
            upsert_message(c, b, fb, &msg("w1", "c1", "2026-10-02T10:00:00Z", true))?; // same conversation id, other account
            upsert_message(c, b, b_sent, &msg("w2", "c9", "2026-10-03T10:00:00Z", true))?;
            let all = |q: &str| list_threads(c, Scope::Role("inbox"), &crate::query::compile(q), None, 10).unwrap();

            let t = all("");
            assert_eq!(t.iter().map(|t| (t.account_id, t.conversation_id.as_str())).collect::<Vec<_>>(), vec![(b, "c1"), (a, "c1")]);
            assert!(t.iter().all(|t| t.message_count == 1), "conversations don't merge across accounts");
            assert_eq!(count_threads(c, Scope::Role("inbox"), &crate::query::compile(""))?, (2, 1));
            assert_eq!(all("account:work").iter().map(|t| t.account_id).collect::<Vec<_>>(), vec![b]);
            assert_eq!(all("-account:work").iter().map(|t| t.account_id).collect::<Vec<_>>(), vec![a]);

            // A signed-out account's cached mail leaves the unified inbox.
            c.execute("UPDATE accounts SET token_blob = NULL WHERE id = ?1", [b])?;
            assert_eq!(all("").len(), 1);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn partial_update_keeps_cached_fields() {
        let (db, a, f) = seed();
        db.with(|c| {
            upsert_message(c, a, f, &msg("m1", "c1", "2026-10-01T10:00:00Z", false))?;
            upsert_message(c, a, f, &MessageUpsert { remote_id: "m1".into(), is_read: Some(true), ..Default::default() })?;
            let t = get_thread(c, a, "c1", None)?;
            assert_eq!(t.len(), 1);
            assert!(t[0].is_read);
            assert_eq!(t[0].subject, "subject m1");
            // A partial update for an unknown message must not create a row.
            upsert_message(c, a, f, &MessageUpsert { remote_id: "ghost".into(), is_read: Some(true), ..Default::default() })?;
            let n: i64 = c.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))?;
            assert_eq!(n, 1);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn clearing_tokens_signs_out_but_keeps_mail() {
        let (db, a, f) = seed();
        db.with(|c| {
            upsert_message(c, a, f, &msg("m1", "c1", "2026-10-01T10:00:00Z", false))?;
            clear_app_tokens(c, "microsoft", "builtin")?;
            let accounts = list_accounts(c)?;
            assert!(!accounts[0].signed_in);
            assert!(get_token_blob(c, a)?.is_none());
            // Signing in again with the same mailbox reuses the row and its cache.
            let again = upsert_account(c, "microsoft", "boris@example.com", None, b"y")?;
            assert_eq!(again.id, a);
            assert!(list_accounts(c)?[0].signed_in);
            assert_eq!(list_threads(c, Scope::Folder(f), &crate::query::compile(""), None, 10)?.len(), 1);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn prefetch_picks_newest_and_unread_without_cached_bodies() {
        let (db, a, f) = seed();
        db.with(|c| {
            for i in 1..=6 {
                // m1 (oldest) and m2 are unread; the rest are read.
                upsert_message(c, a, f, &msg(&format!("m{i}"), &format!("c{i}"), &format!("2026-10-0{i}T10:00:00Z"), i > 2))?;
            }
            put_body(c, 6, "cached", "")?; // m6 is newest but already cached
            // newest 2 = m6 (cached, skipped), m5; plus unread m2, m1
            assert_eq!(bodies_to_prefetch(c, 2, 10)?, vec![5, 2, 1]);
            assert_eq!(bodies_to_prefetch(c, 2, 2)?, vec![5, 2]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_conversation_row_is_its_newest_message_with_counts() {
        let (db, a, f) = seed();
        db.with(|c| {
            upsert_message(c, a, f, &msg("m1", "c1", "2026-10-01T10:00:00Z", false))?;
            upsert_message(c, a, f, &msg("m2", "c1", "2026-10-02T10:00:00Z", true))?;
            let row = conversation_row(c, a, "c1")?.expect("found");
            assert_eq!(row.subject, "subject m2");
            assert_eq!((row.message_count, row.unread_count), (2, 1));
            assert!(conversation_row(c, a, "nope")?.is_none());
            let trash = ensure_local_folder(c, a, "deleteditems", "Deleted Items")?;
            set_folder(c, 1, trash.id)?;
            set_folder(c, 2, trash.id)?;
            assert!(conversation_row(c, a, "c1")?.is_none(), "deleted conversations don't open");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn recent_opens_are_newest_first_survive_archive_and_dedupe() {
        let (db, a, f) = seed();
        db.with(|c| {
            upsert_message(c, a, f, &msg("m1", "c1", "2026-10-01T10:00:00Z", false))?;
            upsert_message(c, a, f, &msg("m2", "c1", "2026-10-02T10:00:00Z", false))?;
            upsert_message(c, a, f, &msg("m3", "c2", "2026-10-03T10:00:00Z", true))?;
            record_open(c, a, "c1")?;
            std::thread::sleep(std::time::Duration::from_millis(5));
            record_open(c, a, "c2")?;
            let r = recent_opens(c, 10)?;
            assert_eq!(r.iter().map(|x| x.thread.conversation_id.as_str()).collect::<Vec<_>>(), vec!["c2", "c1"]);
            assert_eq!(r[1].thread.subject, "subject m2", "shows the conversation's newest message");
            assert_eq!(r[1].thread.message_count, 2);

            // Reopening moves it back to the top without duplicating it.
            std::thread::sleep(std::time::Duration::from_millis(5));
            record_open(c, a, "c1")?;
            let r = recent_opens(c, 10)?;
            assert_eq!(r.len(), 2);
            assert_eq!(r[0].thread.conversation_id, "c1");

            // Archived conversations stay; deleted ones drop out.
            let archive = ensure_local_folder(c, a, "archive", "Archive")?;
            let trash = ensure_local_folder(c, a, "deleteditems", "Deleted Items")?;
            set_folder(c, 1, archive.id)?;
            set_folder(c, 2, archive.id)?;
            set_folder(c, 3, trash.id)?;
            let r = recent_opens(c, 10)?;
            assert_eq!(r.iter().map(|x| x.thread.conversation_id.as_str()).collect::<Vec<_>>(), vec!["c1"]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn body_eviction_is_lru() {
        let (db, a, f) = seed();
        db.with(|c| {
            for (i, id) in ["m1", "m2", "m3"].iter().enumerate() {
                upsert_message(c, a, f, &msg(id, id, &format!("2026-10-0{}T10:00:00Z", i + 1), true))?;
            }
            for (id, ch) in [(1, "a"), (2, "b"), (3, "c")] {
                put_body(c, id, &ch.repeat(100), "")?;
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            get_body(c, 1)?; // touch m1, so m2 is now the oldest
            assert_eq!(evict_bodies(c, 200)?, 1);
            assert!(get_body(c, 2)?.is_none());
            assert!(get_body(c, 1)?.is_some());
            assert!(get_body(c, 3)?.is_some());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_placeholder_folder_gets_its_server_id_and_keeps_its_mail() {
        let (db, a, _) = seed();
        db.with(|c| {
            let archive = ensure_local_folder(c, a, "archive", "Archive")?;
            assert!(archive.remote_id.starts_with(PLACEHOLDER_PREFIX));
            upsert_message(c, a, archive.id, &msg("m1", "c1", "2026-10-01T10:00:00Z", true))?;
            set_delta_link(c, archive.id, Some("stale"))?;

            let real = resolve_placeholder(c, archive.id, "AAMk-archive", "Archive")?;
            assert_eq!((real.id, real.remote_id.as_str(), real.delta_link.as_deref()), (archive.id, "AAMk-archive", None));
            assert_eq!(folder_by_role(c, a, "archive")?.unwrap().remote_id, "AAMk-archive");
            assert_eq!(list_threads(c, Scope::Folder(archive.id), &crate::query::compile(""), None, 10)?.len(), 1);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn mailboxes_list_their_folders_across_accounts() {
        let (db, a, inbox) = seed();
        db.with(|c| {
            let b = upsert_account(c, "google", "boris@gmail.com", None, b"x")?.id;
            let folder = |acct, role: &str| ensure_local_folder(c, acct, role, role).map(|f| f.id);
            let (sent, archive, archive_b) = (folder(a, "sentitems")?, folder(a, "archive")?, folder(b, "archive")?);
            let deleted = folder(b, "deleteditems")?;
            let junk = folder(a, JUNK_ROLE)?;
            upsert_message(c, a, inbox, &msg("i1", "c-inbox", "2026-10-05T10:00:00Z", false))?;
            upsert_message(c, a, junk, &msg("j1", "c-junk", "2026-10-01T08:00:00Z", false))?;
            upsert_message(c, a, sent, &msg("s1", "c-sent", "2026-10-04T10:00:00Z", true))?;
            upsert_message(c, a, archive, &msg("a1", "c-done", "2026-10-03T10:00:00Z", true))?;
            upsert_message(c, b, archive_b, &msg("a2", "c-done-b", "2026-10-02T10:00:00Z", true))?;
            upsert_message(c, b, deleted, &msg("d1", "c-trash", "2026-10-01T10:00:00Z", true))?;
            // An archived conversation someone replied to is back in the inbox, not Done.
            upsert_message(c, a, archive, &msg("a3", "c-inbox", "2026-10-01T09:00:00Z", true))?;

            let convs = |m: Mailbox| -> Vec<String> {
                list_threads(c, m.scope(), &crate::query::compile(""), None, 10).unwrap().into_iter().map(|t| t.conversation_id).collect()
            };
            assert_eq!(convs(Mailbox::Inbox), ["c-inbox"]);
            assert_eq!(convs(Mailbox::Sent), ["c-sent"]);
            // Sent says who each went to; other lists who it's from.
            for (id, to, cc, shown) in [
                ("s1", r#"[{"name":"Priya","address":"p@x.com"},{"name":null,"address":"s@x.com"}]"#, "[]", "Priya +1"),
                ("s1", "[]", r#"[{"name":null,"address":"s@x.com"}]"#, "s@x.com"),
                ("s1", "[]", "[]", "undisclosed recipients"),
            ] {
                c.execute("UPDATE messages SET to_json = ?2, cc_json = ?3 WHERE remote_id = ?1", params![id, to, cc])?;
                let to = |m: Mailbox| list_threads(c, m.scope(), &crate::query::compile(""), None, 10).unwrap().into_iter().find(|t| t.conversation_id == "c-sent").unwrap().sent_to;
                assert_eq!((to(Mailbox::Sent).as_deref(), to(Mailbox::All)), (Some(shown), None));
            }
            assert_eq!(convs(Mailbox::Done), ["c-done", "c-done-b"]);
            assert_eq!(convs(Mailbox::Trash), ["c-trash"]);
            assert_eq!(convs(Mailbox::Junk), ["c-junk"]);
            // Junk stays out of All mail (and so search), like Trash.
            assert_eq!(convs(Mailbox::All), ["c-inbox", "c-sent", "c-done", "c-done-b"]);

            // The Trash view's reader shows the deleted message; elsewhere it's hidden.
            assert!(get_thread(c, b, "c-trash", None)?.is_empty());
            assert_eq!(get_thread(c, b, "c-trash", Some(Mailbox::Trash))?.len(), 1);
            assert!(get_thread(c, b, "c-trash", Some(Mailbox::Junk))?.is_empty());
            // Likewise junk, only from the Junk view.
            assert!(get_thread(c, a, "c-junk", None)?.is_empty());
            assert!(get_thread(c, a, "c-junk", Some(Mailbox::Inbox))?.is_empty());
            assert_eq!(get_thread(c, a, "c-junk", Some(Mailbox::Junk))?.len(), 1);

            // A signed-out account's mail leaves every mailbox.
            c.execute("UPDATE accounts SET token_blob = NULL WHERE id = ?1", [b])?;
            assert_eq!(convs(Mailbox::Done), ["c-done"]);
            assert!(convs(Mailbox::Trash).is_empty());
            assert_eq!(convs(Mailbox::All), ["c-inbox", "c-sent", "c-done"]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn junk_senders_are_not_suggested_as_contacts() {
        let (db, a, inbox) = seed();
        db.with(|c| {
            let junk = ensure_local_folder(c, a, JUNK_ROLE, "Junk Email")?.id;
            let from = |id: &str, address: &str| MessageUpsert {
                from_name: Some(address.into()),
                from_address: Some(address.into()),
                ..msg(id, id, "2026-10-01T10:00:00Z", true)
            };
            upsert_message(c, a, inbox, &from("i1", "sam@contoso.com"))?;
            for i in 0..3 {
                upsert_message(c, a, junk, &from(&format!("j{i}"), "sales@scam.example"))?;
            }
            let found = |p: &str| suggest_contacts(c, p, 8, None).unwrap().into_iter().map(|x| x.address).collect::<Vec<_>>();
            assert_eq!(found("sam"), ["sam@contoso.com"]);
            assert!(found("scam").is_empty());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn saved_contacts_are_suggested_after_the_people_you_write_with() {
        let (db, a, inbox) = seed();
        db.with(|c| {
            let from = MessageUpsert { from_name: Some("Sam Carter".into()), from_address: Some("Sam@contoso.com".into()), ..msg("i1", "i1", "2026-10-01T10:00:00Z", true) };
            upsert_message(c, a, inbox, &from)?;
            let saved = |list: &[(&str, Option<&str>)]| replace_saved_contacts(c, a, &list.iter().map(|(x, n)| (x.to_string(), n.map(String::from))).collect::<Vec<_>>());
            saved(&[("abby@home.com", Some("Abby Samson")), ("sam@contoso.com", Some("Sammy from work")), ("abby@home.com", None)])?;
            let found = |p: &str| suggest_contacts(c, p, 8, None).unwrap().into_iter().map(|x| (x.name.unwrap(), x.address, x.source)).collect::<Vec<_>>();
            assert_eq!(found("sam"), [("Sam Carter".into(), "sam@contoso.com".into(), "mail"), ("Abby Samson".into(), "abby@home.com".into(), "contacts")]);
            // By the name you saved them under, too.
            assert_eq!(found("from work"), [("Sammy from work".into(), "sam@contoso.com".into(), "contacts")]);
            // One deleted from your contacts goes.
            saved(&[])?;
            assert_eq!(found("abby"), []);
            // So do they all with the account.
            saved(&[("abby@home.com", Some("Abby"))])?;
            c.execute("DELETE FROM accounts", [])?;
            assert_eq!(c.query_row("SELECT COUNT(*) FROM saved_contacts", [], |r| r.get::<_, i64>(0))?, 0);
            Ok(())
        })
        .unwrap();
    }
}
