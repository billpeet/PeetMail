//! Putting `peetmail-cli` where agents find it, while agent access is on: a copy in
//! `~/.local/bin`, as an AppImage's own is only there while it runs. On Windows in a folder of
//! its own beside PeetMail, which goes on the user's `PATH`. PeetMail's own folder would bring
//! `uninstall.exe` along. The uninstaller takes that folder away (installer/hooks.nsh).

use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use peetmail_cli::copy::{self, tidy, FOLDER, NAME};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::access::Access;
use crate::db;
use crate::state::AppState;

/// A digest of the copy PeetMail made, to know it by. Anything else of that name isn't ours to
/// touch. While it's being replaced, those of the old one and the new one.
const KEY_AGENT_PROGRAM: &str = "agent_program";

/// For Settings: whether agents can run it, and how.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Program {
    pub state: State,
    /// Where it is, or what's in its way.
    pub path: String,
    /// The data folder it has to be told of, for a dev build: that isn't where it looks.
    pub data: Option<String>,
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
    /// The folder is PeetMail's own, and has to be put on `PATH`.
    own: bool,
}

/// One at a time: PeetMail starting and Settings can both be at it, and turning it off must
/// not be undone by either.
static TURN: Mutex<()> = Mutex::new(());

fn turn() -> MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

/// The one that came with this PeetMail.
fn ours() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.with_file_name(NAME)).filter(|p| p.is_file())
}

/// None: a dev build, whose program is used from where it was built.
fn place() -> Option<Place> {
    let test = crate::testenv::get("PEETMAIL_BIN_DIR");
    match test {
        // CI's own installed PeetMail does all of it.
        Some(folder) if folder == "installed" => {}
        Some(folder) => return Some(Place { folder: folder.into(), own: false }),
        None if tauri::is_dev() || crate::testenv::get("PEETMAIL_DATA_DIR").is_some() => return None,
        None => {}
    }
    if cfg!(windows) { Some(Place { folder: std::env::current_exe().ok()?.with_file_name(FOLDER), own: true }) } else { Some(Place { folder: std::env::home_dir()?.join(".local/bin"), own: false }) }
}

fn digest(file: &Path) -> Result<String> {
    Ok(Sha256::digest(std::fs::read(file)?).iter().map(|b| format!("{b:02x}")).collect())
}

/// Makes it as the setting says: there, and the newest, or gone. None: it's off.
pub fn settle(state: &AppState) -> Option<Program> {
    let _turn = turn();
    // Only now: it can have changed while this waited.
    match state.db.with(|c| Access::is_on(c)) {
        Ok(true) => Some(put(state)),
        Ok(false) => {
            take_away(state);
            None
        }
        Err(e) => Some(Program { state: State::Failed, path: NAME.into(), data: None, on_path: false, problem: Some(e.to_string()) }),
    }
}

/// PeetMail is being removed, whatever the setting says.
#[cfg(target_os = "linux")]
pub fn remove(state: &AppState) {
    let _turn = turn();
    take_away(state);
}

fn put(state: &AppState) -> Program {
    let program = |state, path: &Path, on_path, problem| Program { state, path: path.to_string_lossy().into(), data: None, on_path, problem };
    let Some(ours) = ours() else {
        return program(State::Failed, Path::new(NAME), false, Some("This copy of PeetMail came without it. Install PeetMail again to get it.".into()));
    };
    let Some(place) = place() else {
        let data = state.db.path().and_then(|p| p.parent()).map(|d| d.to_string_lossy().into());
        return Program { data, ..program(State::Ready, &ours, false, None) };
    };
    let copy = place.folder.join(NAME);
    match put_in(state, &ours, &copy) {
        Ok(()) => {
            // Without it, agents still get there with the whole path.
            let on_path = if place.own { set_path(&place.folder, true) } else { is_on_path(&place.folder) };
            program(State::Ready, &copy, on_path, None)
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => program(State::InTheWay, &copy, false, None),
        Err(e) => {
            log::warn!("agents: putting peetmail-cli in place: {e}");
            program(State::Failed, &copy, false, Some(e.to_string()))
        }
    }
}

/// If PeetMail put it there. One that can't go now goes the next time PeetMail starts.
fn take_away(state: &AppState) {
    let Some(place) = place() else { return };
    if let Err(e) = take_from(state, &place.folder.join(NAME)) {
        log::warn!("agents: taking peetmail-cli away: {e}");
    }
    if place.own {
        set_path(&place.folder, false);
        // If there's nothing else in it.
        let _ = std::fs::remove_dir(&place.folder);
    }
}

fn known(state: &AppState) -> Result<Vec<String>> {
    let known = state.db.with(|c| db::get_setting(c, KEY_AGENT_PROGRAM)).map_err(Error::other)?;
    Ok(known.unwrap_or_default().split_whitespace().map(String::from).collect())
}

fn remember(state: &AppState, digests: &[&str]) -> Result<()> {
    let all = digests.join(" ");
    state.db.with(|c| if all.is_empty() { db::delete_setting(c, KEY_AGENT_PROGRAM) } else { db::set_setting(c, KEY_AGENT_PROGRAM, &all) }).map_err(Error::other)
}

/// The digest of what has the program's name. None: nothing. A folder or a link is somebody's.
fn there(copy: &Path) -> Result<Option<String>> {
    match std::fs::symlink_metadata(copy) {
        Ok(m) if m.is_file() => digest(copy).map(Some),
        Ok(_) => Err(ErrorKind::AlreadyExists.into()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// `AlreadyExists`: something that isn't PeetMail's has its name.
fn put_in(state: &AppState, ours: &Path, copy: &Path) -> Result<()> {
    let (new, old) = (digest(ours)?, there(copy)?);
    let known = known(state)?;
    if let Some(old) = &old {
        let is_ours = known.contains(old);
        if *old == new {
            // The user's own, of this very version, does as well. It stays theirs.
            return if is_ours {
                // One that was running when it was replaced can go by now.
                tidy(copy.parent().unwrap_or(copy));
                runnable(copy)?;
                remember(state, &[&new])
            } else if can_run(copy)? {
                Ok(())
            } else {
                Err(ErrorKind::AlreadyExists.into())
            };
        }
        if !is_ours {
            return Err(ErrorKind::AlreadyExists.into());
        }
    }
    let folder = copy.parent().unwrap_or(copy);
    std::fs::create_dir_all(folder)?;
    tidy(folder);
    let fresh = halfway(folder, "new")?;
    let replaced = replace(state, ours, &fresh, copy, &new, old.as_deref());
    if replaced.is_err() {
        let _ = std::fs::remove_file(&fresh);
        // Both stay known, unless it's certainly as it was before.
        if there(copy).is_ok_and(|now| now == old) {
            let _ = remember(state, &old.iter().map(String::as_str).collect::<Vec<_>>());
        }
    }
    tidy(folder);
    replaced
}

fn replace(state: &AppState, ours: &Path, fresh: &Path, copy: &Path, new: &str, old: Option<&str>) -> Result<()> {
    // Never through a link, or over a file that's there.
    let mut out = std::fs::OpenOptions::new().write(true).create_new(true).open(fresh)?;
    std::io::copy(&mut std::fs::File::open(ours)?, &mut out)?;
    drop(out);
    runnable(fresh)?;
    // First, so that it's known whenever this stops.
    remember(state, &old.into_iter().chain([new]).collect::<Vec<_>>())?;
    // Somebody can have put theirs there meanwhile.
    if there(copy)?.as_deref() != old {
        return Err(ErrorKind::AlreadyExists.into());
    }
    // Windows doesn't replace a program that's running, but lets it be moved out of the way.
    let away = if cfg!(windows) && old.is_some() { Some(halfway(copy.parent().unwrap_or(copy), "old")?) } else { None };
    if let Some(away) = &away {
        std::fs::rename(copy, away)?;
    }
    if let Err(e) = std::fs::rename(fresh, copy) {
        if let Some(away) = &away {
            let _ = std::fs::rename(away, copy);
        }
        return Err(e);
    }
    // It's in place, and known. The old one is forgotten the next time if this fails.
    if let Err(e) = remember(state, &[new]) {
        log::warn!("agents: {e}");
    }
    Ok(())
}

fn take_from(state: &AppState, copy: &Path) -> Result<()> {
    let known = known(state)?;
    let folder = copy.parent().unwrap_or(copy);
    if known.is_empty() {
        tidy(folder);
        return Ok(());
    }
    let now = match there(copy) {
        // A folder or a link: that isn't the copy any more.
        Err(e) if e.kind() == ErrorKind::AlreadyExists => None,
        // It can't be seen just now, so it stays known for the next time.
        now => now?,
    };
    if now.is_some_and(|d| known.contains(&d)) {
        // One that's running can only be moved on Windows. It goes the next time.
        std::fs::remove_file(copy).or_else(|_| std::fs::rename(copy, halfway(folder, "old")?))?;
    }
    tidy(folder);
    remember(state, &[])
}

/// A name nobody else has.
fn halfway(folder: &Path, end: &str) -> Result<PathBuf> {
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(Error::other)?;
    Ok(copy::halfway(folder, u64::from_le_bytes(random), end))
}

#[cfg(unix)]
fn can_run(file: &Path) -> Result<bool> {
    use std::os::unix::fs::PermissionsExt;
    Ok(std::fs::metadata(file)?.permissions().mode() & 0o100 != 0)
}

#[cfg(unix)]
fn runnable(file: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if std::fs::metadata(file)?.permissions().mode() & 0o777 == 0o755 { Ok(()) } else { std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)) }
}

#[cfg(not(unix))]
fn can_run(_: &Path) -> Result<bool> {
    Ok(true)
}

#[cfg(not(unix))]
fn runnable(_: &Path) -> Result<()> {
    Ok(())
}

/// Whether the folder is on it now.
#[cfg(windows)]
fn set_path(folder: &Path, on: bool) -> bool {
    use peetmail_cli::path::{set, KEY};
    match set(KEY, &folder.to_string_lossy(), on) {
        Ok(_) => on,
        Err(e) => {
            log::warn!("agents: changing PATH: {e}");
            false
        }
    }
}

#[cfg(not(windows))]
fn set_path(_: &Path, _: bool) -> bool {
    false
}

/// As PeetMail was started with. A terminal can have more on it.
fn is_on_path(folder: &Path) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|p| p == folder))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;

    struct Folder {
        state: AppState,
        dir: PathBuf,
        ours: PathBuf,
        copy: PathBuf,
    }

    impl Folder {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("peetmail-program-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("bin")).unwrap();
            let (ours, copy) = (dir.join("ours"), dir.join("bin").join(NAME));
            std::fs::write(&ours, "one").unwrap();
            Self { state: AppState::new(Db::open_in_memory().unwrap()), dir, ours, copy }
        }
        fn put(&self) -> Result<()> {
            put_in(&self.state, &self.ours, &self.copy)
        }
        fn take(&self) {
            take_from(&self.state, &self.copy).unwrap();
        }
        fn is_in_the_way(&self) -> bool {
            self.put().is_err_and(|e| e.kind() == ErrorKind::AlreadyExists)
        }
        fn says(&self) -> String {
            std::fs::read_to_string(&self.copy).unwrap()
        }
        fn files(&self) -> Vec<String> {
            let mut all: Vec<String> = std::fs::read_dir(self.dir.join("bin")).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
            all.sort();
            all
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn the_copy_is_kept_up_to_date_and_somebody_elses_is_left_alone() {
        let f = Folder::new("kept");
        f.put().unwrap();
        assert_eq!(f.says(), "one");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = || std::fs::metadata(&f.copy).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(), 0o755);
            std::fs::set_permissions(&f.copy, std::fs::Permissions::from_mode(0o600)).unwrap();
            f.put().unwrap();
            assert_eq!(mode(), 0o755, "one that can't be run is put right");
        }
        // An update, and the same again.
        std::fs::write(&f.ours, "two").unwrap();
        f.put().unwrap();
        f.put().unwrap();
        assert_eq!(f.says(), "two");
        assert_eq!(f.files(), [NAME], "nothing is left over");
        // One that was there, or that somebody changed.
        std::fs::write(&f.copy, "theirs").unwrap();
        assert!(f.is_in_the_way());
        f.take();
        assert_eq!(f.says(), "theirs");
        assert!(f.is_in_the_way());
        std::fs::remove_file(&f.copy).unwrap();
        // A folder or a link isn't ours either.
        std::fs::create_dir(&f.copy).unwrap();
        assert!(f.is_in_the_way());
        std::fs::remove_dir(&f.copy).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&f.ours, &f.copy).unwrap();
            assert!(f.is_in_the_way());
            std::fs::remove_file(&f.copy).unwrap();
        }
        f.put().unwrap();
        f.take();
        assert!(!f.copy.exists() && known(&f.state).unwrap().is_empty());
        // Nothing there, nothing to do.
        f.take();
    }

    #[test]
    fn the_same_program_put_there_by_the_user_is_used_and_stays() {
        let f = Folder::new("same");
        std::fs::copy(&f.ours, &f.copy).unwrap();
        #[cfg(unix)]
        {
            assert!(f.is_in_the_way(), "it can't be run");
            runnable(&f.copy).unwrap();
        }
        f.put().unwrap();
        f.take();
        assert_eq!(f.says(), "one");
    }

    #[test]
    fn other_files_in_the_folder_are_left_alone() {
        let f = Folder::new("others");
        let others = [".peetmail-cli-notes.old", "peetmail-cli.new", "peetmail-cli.old", "zoxide"];
        for name in others {
            std::fs::write(f.copy.with_file_name(name), "theirs").unwrap();
        }
        f.put().unwrap();
        std::fs::write(&f.ours, "two").unwrap();
        f.put().unwrap();
        f.take();
        assert_eq!(f.files(), others);
        assert!(others.iter().all(|name| std::fs::read_to_string(f.copy.with_file_name(name)).unwrap() == "theirs"));
    }

    #[test]
    fn a_change_that_stopped_halfway_is_finished_the_next_time() {
        let f = Folder::new("halfway");
        f.put().unwrap();
        let (one, _) = (digest(&f.ours).unwrap(), std::fs::write(&f.ours, "two").unwrap());
        let two = digest(&f.ours).unwrap();
        // Before the new one was in place: the old one is there, and the new one beside it.
        let stopped = || {
            remember(&f.state, &[&one, &two]).unwrap();
            std::fs::write(halfway(f.copy.parent().unwrap(), "new").unwrap(), "tw").unwrap();
        };
        stopped();
        f.put().unwrap();
        assert_eq!((f.says().as_str(), f.files()), ("two", vec![NAME.to_string()]));
        assert_eq!(known(&f.state).unwrap(), std::slice::from_ref(&two));
        // On Windows, between moving the old one away and the new one in.
        stopped();
        std::fs::rename(&f.copy, halfway(f.copy.parent().unwrap(), "old").unwrap()).unwrap();
        f.put().unwrap();
        assert_eq!((f.says().as_str(), f.files()), ("two", vec![NAME.to_string()]));
        // Or it's turned off then.
        std::fs::write(&f.copy, "one").unwrap();
        stopped();
        f.take();
        assert!(f.files().is_empty() && known(&f.state).unwrap().is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn one_that_cant_be_replaced_is_still_known() {
        use std::os::unix::fs::PermissionsExt;
        let f = Folder::new("cant");
        f.put().unwrap();
        std::fs::write(&f.ours, "two").unwrap();
        let bin = f.copy.parent().unwrap();
        std::fs::set_permissions(bin, std::fs::Permissions::from_mode(0o555)).unwrap();
        let tried = f.put();
        std::fs::set_permissions(bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Root may write there all the same.
        if tried.is_err() {
            assert_eq!(f.says(), "one");
            f.put().unwrap();
        }
        assert_eq!(f.says(), "two");
    }

    #[test]
    fn it_stays_known_when_the_last_thing_goes_wrong() {
        let f = Folder::new("last");
        f.put().unwrap();
        std::fs::write(&f.ours, "two").unwrap();
        let two = digest(&f.ours).unwrap();
        // Forgetting the old one fails, and nothing else.
        let sql = format!("CREATE TRIGGER no BEFORE UPDATE ON settings WHEN new.value = '{two}' BEGIN SELECT RAISE(ABORT, 'no'); END");
        f.state.db.with(|c| Ok(c.execute_batch(&sql)?)).unwrap();
        f.put().unwrap();
        assert!(f.says() == "two" && known(&f.state).unwrap().contains(&two));
        f.take();
        assert!(f.files().is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn one_that_cant_be_read_just_now_goes_the_next_time() {
        use std::os::unix::fs::PermissionsExt;
        let f = Folder::new("unread");
        f.put().unwrap();
        std::fs::set_permissions(&f.copy, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root can read it all the same.
        if take_from(&f.state, &f.copy).is_err() {
            assert!(!known(&f.state).unwrap().is_empty());
            std::fs::set_permissions(&f.copy, std::fs::Permissions::from_mode(0o755)).unwrap();
            f.take();
        }
        assert!(f.files().is_empty());
    }

    #[test]
    fn what_somebody_put_there_meanwhile_isnt_overwritten() {
        let f = Folder::new("meanwhile");
        let fresh = halfway(f.copy.parent().unwrap(), "new").unwrap();
        // Nothing was there when it was looked at.
        std::fs::write(&f.copy, "theirs").unwrap();
        let e = replace(&f.state, &f.ours, &fresh, &f.copy, &digest(&f.ours).unwrap(), None).unwrap_err();
        assert_eq!((e.kind(), f.says().as_str()), (ErrorKind::AlreadyExists, "theirs"));
    }

    #[test]
    fn what_was_still_running_goes_once_it_can() {
        let f = Folder::new("running");
        f.put().unwrap();
        std::fs::write(halfway(f.copy.parent().unwrap(), "old").unwrap(), "zero").unwrap();
        f.put().unwrap();
        assert_eq!(f.files(), [NAME]);
    }
}
