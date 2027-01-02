//! What the bridge remembers, in a folder of its own.
//!
//! - `bridge.json`: what it needs to ask for the unlock key, as it is, and its keys, encrypted
//!   with that. Replaced in one go.
//! - `state.db`: everything else, a row each, encrypted with a key from there. What the rows are
//!   called says what they are and nothing about what's in them.
//! - `signal-<n>.db`, `whatsapp-<n>.db`: the helpers' own, which they encrypt themselves.
//! - `tmp/`: its temporary files.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use peetmail_bridge_protocol::bridge::{Locked, Running};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::service::Service;

pub type Result<T> = std::result::Result<T, String>;

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub struct Disk {
    dir: PathBuf,
    db: Connection,
}

/// `bridge.json`.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Kept {
    /// The SHA-256 of the code it was paired with. That code may stay in the container's settings
    /// for good: only another one means anything.
    pub code: String,
    /// The token is still the one from the code.
    pub first_token: bool,
    saved: String,
}

impl Kept {
    /// For a bridge that's being paired with this code.
    pub fn new(code: String) -> Self {
        Self { code, first_token: true, saved: String::new() }
    }
}

/// A row to write, or with None to delete.
pub struct Row(String, Option<Vec<u8>>);

impl Row {
    pub fn put(r: &Running, name: &str, what: &impl Serialize) -> Self {
        Self(name.into(), Some(r.lock_file(name, &serde_json::to_vec(what).expect("our own types are JSON"))))
    }

    pub fn gone(name: &str) -> Self {
        Self(name.into(), None)
    }
}

impl Disk {
    pub fn open(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir).map_err(text)?;
        let db = Connection::open(dir.join("state.db")).map_err(text)?;
        // What's committed has to outlive the power going: the service forgets it after that.
        db.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA secure_delete = ON; PRAGMA temp_store = MEMORY;
             CREATE TABLE IF NOT EXISTS kept (name TEXT PRIMARY KEY, what BLOB NOT NULL) WITHOUT ROWID;",
        )
        .map_err(text)?;
        Ok(Self { dir: dir.into(), db })
    }

    pub fn load(&self) -> Result<Option<(Kept, Locked)>> {
        let raw = match fs::read(self.dir.join("bridge.json")) {
            Ok(raw) => raw,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(text(e)),
        };
        let kept: Kept = serde_json::from_slice(&raw).map_err(text)?;
        let locked = Locked::load(kept.saved.as_bytes()).map_err(text)?;
        Ok(Some((kept, locked)))
    }

    pub fn save(&self, kept: &mut Kept, r: &Running) -> Result<()> {
        kept.saved = String::from_utf8(r.save()).expect("it's JSON");
        let (path, new) = (self.dir.join("bridge.json"), self.dir.join("bridge.json.new"));
        let write = || -> io::Result<()> {
            let mut f = File::create(&new)?;
            f.write_all(&serde_json::to_vec(kept)?)?;
            f.sync_all()?;
            fs::rename(&new, &path)?;
            // The name has to be on the disk as well. Windows doesn't open folders, or need this.
            #[cfg(unix)]
            File::open(&self.dir)?.sync_all()?;
            Ok(())
        };
        write().map_err(text)
    }

    pub fn write(&mut self, rows: Vec<Row>) -> Result<()> {
        let tx = self.db.transaction().map_err(text)?;
        for Row(name, what) in rows {
            match what {
                Some(what) => tx.execute("INSERT OR REPLACE INTO kept (name, what) VALUES (?1, ?2)", params![name, what]),
                None => tx.execute("DELETE FROM kept WHERE name = ?1", [name]),
            }
            .map_err(text)?;
        }
        tx.commit().map_err(text)
    }

    pub fn read<T: DeserializeOwned>(&self, r: &Running, name: &str) -> Result<Option<T>> {
        let blob: Option<Vec<u8>> = self.db.query_row("SELECT what FROM kept WHERE name = ?1", [name], |r| r.get(0)).optional().map_err(text)?;
        blob.map(|b| opened(r, name, &b)).transpose()
    }

    /// Every row whose name starts with this, by name.
    pub fn all<T: DeserializeOwned>(&self, r: &Running, start: &str) -> Result<Vec<(String, T)>> {
        let mut q = self.db.prepare("SELECT name, what FROM kept WHERE substr(name, 1, length(?1)) = ?1 ORDER BY name").map_err(text)?;
        let rows = q.query_map([start], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))).map_err(text)?;
        rows.map(|row| {
            let (name, blob) = row.map_err(text)?;
            let what = opened(r, &name, &blob)?;
            Ok((name, what))
        })
        .collect()
    }

    /// Encrypts every row anew, after the keys were replaced. Those from before can go then.
    pub fn lock_again(&mut self, r: &Running) -> Result<()> {
        let all: Vec<(String, Vec<u8>)> = {
            let mut q = self.db.prepare("SELECT name, what FROM kept").map_err(text)?;
            let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(text)?;
            rows.collect::<rusqlite::Result<_>>().map_err(text)?
        };
        let rows = all.into_iter().map(|(name, blob)| {
            let what = r.unlock_file(&name, &blob).map_err(text)?;
            let blob = r.lock_file(&name, &what);
            Ok(Row(name, Some(blob)))
        });
        self.write(rows.collect::<Result<_>>()?)
    }

    /// Starts over: another code was given, and what there was is for keys nobody will send again.
    pub fn clear(&mut self) -> Result<()> {
        self.db.execute("DELETE FROM kept", []).map_err(text)?;
        self.tidy(&[])
    }

    /// A folder for the temporary files of one run of the helper.
    pub fn tmp(&self, run: u64) -> PathBuf {
        self.dir.join("tmp").join(run.to_string())
    }

    /// What was left there when the bridge was stopped.
    pub fn clear_tmp(&self) -> Result<()> {
        match fs::remove_dir_all(self.dir.join("tmp")) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(text(e)),
            _ => Ok(()),
        }
    }

    pub fn session(&self, service: Service, n: u64) -> PathBuf {
        self.dir.join(format!("{}-{n}.db", service.name()))
    }

    /// Deletes every session's files but these. Their numbers are one row for all services.
    pub fn tidy(&self, keep: &[u64]) -> Result<()> {
        for f in fs::read_dir(&self.dir).map_err(text)?.flatten() {
            let name = f.file_name();
            let n = name.to_str().and_then(|n| {
                let (service, rest) = n.split_once('-')?;
                Service::named(service)?;
                rest.split_once(".db")?.0.parse::<u64>().ok()
            });
            if n.is_some_and(|n| !keep.contains(&n)) {
                fs::remove_file(f.path()).map_err(text)?;
            }
        }
        Ok(())
    }
}

fn opened<T: DeserializeOwned>(r: &Running, name: &str, blob: &[u8]) -> Result<T> {
    let what = r.unlock_file(name, blob).map_err(|e| format!("{name}: {e}"))?;
    serde_json::from_slice(&what).map_err(|e| format!("{name}: {e}"))
}
