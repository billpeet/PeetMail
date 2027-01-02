//! Putting `peetmail-cli` where agents find it, while agent access is on: a copy in
//! `~/.local/bin`, as an AppImage's own is only there while it runs. On Windows in a folder of
//! its own beside PeetMail, which goes on the user's `PATH`. PeetMail's own folder would bring
//! `uninstall.exe` along.

use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::db;
use crate::state::AppState;

/// A digest of the copy PeetMail made, to know it by. Anything else of that name isn't ours to
/// touch.
const KEY_AGENT_PROGRAM: &str = "agent_program";
const NAME: &str = if cfg!(windows) { "peetmail-cli.exe" } else { "peetmail-cli" };

/// For Settings: whether agents can run it, and how.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Program {
    pub state: State,
    /// Where it is, or what's in its way.
    pub path: String,
    /// A terminal finds it by its name.
    pub on_path: bool,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Ready,
    /// Another file has its name.
    InTheWay,
    /// It couldn't be put there, or this PeetMail came without it.
    Failed,
}

/// Where the copy goes.
struct Place {
    folder: PathBuf,
    /// Whether the folder has to be put on `PATH` for it.
    path: bool,
}

/// The one that came with this PeetMail.
fn ours() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.with_file_name(NAME)).filter(|p| p.is_file())
}

/// None: a dev build, whose program is used from where it was built.
fn place() -> Option<Place> {
    if let Some(folder) = crate::testenv::get("PEETMAIL_BIN_DIR") {
        return Some(Place { folder: folder.into(), path: false });
    }
    if tauri::is_dev() || crate::testenv::get("PEETMAIL_DATA_DIR").is_some() {
        return None;
    }
    if cfg!(windows) { Some(Place { folder: std::env::current_exe().ok()?.with_file_name("bin"), path: true }) } else { Some(Place { folder: std::env::home_dir()?.join(".local/bin"), path: false }) }
}

fn digest(file: &Path) -> Result<String> {
    Ok(Sha256::digest(std::fs::read(file)?).iter().map(|b| format!("{b:02x}")).collect())
}

/// Puts it there, or the newer one in place of the one PeetMail put there before.
pub fn put(state: &AppState) -> Program {
    let failed = |path: String, e: &dyn std::fmt::Display| Program { state: State::Failed, path, on_path: false, problem: Some(e.to_string()) };
    let Some(ours) = ours() else { return failed(NAME.into(), &"This copy of PeetMail came without it. Install PeetMail again to get it.") };
    let Some(place) = place() else { return Program { state: State::Ready, path: shown(&ours), on_path: false, problem: None } };
    let copy = place.folder.join(NAME);
    match put_in(state, &ours, &copy).and_then(|()| if place.path { set_path(&place.folder, true) } else { Ok(()) }) {
        Ok(()) => Program { state: State::Ready, path: shown(&copy), on_path: is_on_path(&place), problem: None },
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Program { state: State::InTheWay, path: shown(&copy), on_path: false, problem: None },
        Err(e) => {
            log::warn!("agents: putting peetmail-cli in place: {e}");
            failed(shown(&copy), &e)
        }
    }
}

/// Takes it away again, if PeetMail put it there.
pub fn take_away(state: &AppState) {
    let Some(place) = place() else { return };
    let copy = place.folder.join(NAME);
    if let Err(e) = take_from(state, &copy).and_then(|()| if place.path { set_path(&place.folder, false) } else { Ok(()) }) {
        log::warn!("agents: taking peetmail-cli away: {e}");
    }
}

fn shown(path: &Path) -> String {
    path.to_string_lossy().into()
}

fn known(state: &AppState) -> Result<Option<String>> {
    state.db.with(|c| db::get_setting(c, KEY_AGENT_PROGRAM)).map_err(Error::other)
}

fn put_in(state: &AppState, ours: &Path, copy: &Path) -> Result<()> {
    let new = digest(ours)?;
    if let Ok(there) = std::fs::symlink_metadata(copy) {
        let is = if there.is_file() { Some(digest(copy)?) } else { None };
        if is.as_ref() != Some(&new) && (is.is_none() || is != known(state)?) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        if is.as_ref() == Some(&new) {
            return remember(state, &new);
        }
    }
    std::fs::create_dir_all(copy.parent().unwrap_or(copy))?;
    let (fresh, old) = (copy.with_extension("new"), copy.with_extension("old"));
    std::fs::copy(ours, &fresh)?;
    #[cfg(unix)]
    std::fs::set_permissions(&fresh, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    // First, so that it's still known if this stops halfway: then it's the old one or this one.
    let before = known(state)?;
    remember(state, &new)?;
    // Windows doesn't replace a program that's running, but lets it be moved out of the way.
    let _ = std::fs::remove_file(&old);
    if cfg!(windows) && copy.exists() {
        std::fs::rename(copy, &old)?;
    }
    if let Err(e) = std::fs::rename(&fresh, copy) {
        let _ = std::fs::rename(&old, copy);
        let _ = std::fs::remove_file(&fresh);
        if let Some(before) = before {
            remember(state, &before)?;
        }
        return Err(e);
    }
    let _ = std::fs::remove_file(&old);
    Ok(())
}

fn remember(state: &AppState, digest: &str) -> Result<()> {
    state.db.with(|c| db::set_setting(c, KEY_AGENT_PROGRAM, digest)).map_err(Error::other)
}

fn take_from(state: &AppState, copy: &Path) -> Result<()> {
    let is_ours = std::fs::symlink_metadata(copy).is_ok_and(|m| m.is_file()) && known(state)? == Some(digest(copy)?);
    if is_ours {
        let old = copy.with_extension("old");
        // One that's running can only be moved on Windows. It goes the next time.
        std::fs::remove_file(copy).or_else(|_| std::fs::rename(copy, &old))?;
        let _ = std::fs::remove_file(&old);
    }
    state.db.with(|c| db::delete_setting(c, KEY_AGENT_PROGRAM)).map_err(Error::other)
}

#[cfg(windows)]
fn set_path(folder: &Path, on: bool) -> Result<()> {
    use peetmail_cli::path::{set, KEY};
    set(KEY, &folder.to_string_lossy(), on).map(drop)
}

#[cfg(not(windows))]
fn set_path(_: &Path, _: bool) -> Result<()> {
    Ok(())
}

fn is_on_path(place: &Place) -> bool {
    // As this was started with. A terminal can have more on it.
    place.path || std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|p| p == place.folder))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;

    #[test]
    fn the_copy_is_kept_up_to_date_and_somebody_elses_is_left_alone() {
        let state = AppState::new(Db::open_in_memory().unwrap());
        let dir = std::env::temp_dir().join(format!("peetmail-program-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (ours, copy) = (dir.join("ours"), dir.join("bin").join(NAME));
        let says = || std::fs::read_to_string(&copy).unwrap();
        std::fs::write(&ours, "one").unwrap();
        put_in(&state, &ours, &copy).unwrap();
        assert_eq!(says(), "one");
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&copy).unwrap().permissions()) & 0o777, 0o755);
        // An update, and the same again.
        std::fs::write(&ours, "two").unwrap();
        put_in(&state, &ours, &copy).unwrap();
        put_in(&state, &ours, &copy).unwrap();
        assert_eq!(says(), "two");
        assert_eq!(std::fs::read_dir(dir.join("bin")).unwrap().count(), 1, "nothing is left over");
        // One that was there, or that somebody changed.
        std::fs::write(&copy, "theirs").unwrap();
        assert_eq!(put_in(&state, &ours, &copy).unwrap_err().kind(), ErrorKind::AlreadyExists);
        take_from(&state, &copy).unwrap();
        assert_eq!(says(), "theirs");
        assert_eq!(put_in(&state, &ours, &copy).unwrap_err().kind(), ErrorKind::AlreadyExists);
        std::fs::remove_file(&copy).unwrap();
        // A folder or a link isn't ours either.
        std::fs::create_dir(&copy).unwrap();
        assert_eq!(put_in(&state, &ours, &copy).unwrap_err().kind(), ErrorKind::AlreadyExists);
        std::fs::remove_dir(&copy).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&ours, &copy).unwrap();
            assert_eq!(put_in(&state, &ours, &copy).unwrap_err().kind(), ErrorKind::AlreadyExists);
            std::fs::remove_file(&copy).unwrap();
        }
        put_in(&state, &ours, &copy).unwrap();
        take_from(&state, &copy).unwrap();
        assert!(!copy.exists() && known(&state).unwrap().is_none());
        // Nothing there, nothing to do.
        take_from(&state, &copy).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }
}
