//! Automatic updates from GitHub Releases, on one of two channels:
//!
//! - **stable**: tagged releases, read from the repo's latest release
//!   (`releases/latest/download/latest.json`).
//! - **canary**: a build of every push to `master`, read from the fixed `canary` pre-release
//!   (`releases/download/canary/latest.json`), which CI repoints after each build.
//!
//! Updates are checked in the background, staged according to local download preferences,
//! and installed only when the user asks (footer button or `Ctrl+Shift+U`). Builds without
//! a repo compiled in (local and dev builds) never check.
//!
//! On Linux only the AppImage updates itself: the new AppImage replaces the file in place
//! (no root needed) and PeetMail relaunches. Any other install (built from source, a distro
//! package) is left to whatever installed it.
//!
//! Android has no Tauri updater: the APK installer takes its place (docs/ANDROID.md,
//! Stage 6). Until then updates there are off, with the reason shown in Settings.

use std::sync::Mutex;
#[cfg(desktop)]
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
#[cfg(desktop)]
mod desktop;
#[cfg(target_os = "linux")]
pub use desktop::change_installation;
#[cfg(desktop)]
pub use desktop::{cancel, check, install};
#[cfg(any(desktop, test))]
use url::Url;

use crate::db;
use crate::error::{AppError, Result};

use crate::state::AppState;
use crate::testenv;

pub const EVENT_UPDATE_STATUS: &str = "update-status";
const KEY_CHANNEL: &str = "update_channel";
pub const CHANNELS: [&str; 2] = ["stable", "canary"];

/// First check this long after start (sync gets the network first), then every few hours.
#[cfg(desktop)]
const FIRST_CHECK_SECS: u64 = 60;
#[cfg(desktop)]
const CHECK_EVERY_SECS: u64 = 6 * 60 * 60;

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    /// Increases with every change, so the UI can drop a status older than one it has.
    pub seq: u64,
    pub state: &'static str,
    pub channel: String,
    pub installed_channel: String,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub automatic: bool,
    pub metered: bool,
    pub restarted: bool,
    pub current_version: String,
    /// The version found (downloading or ready).
    pub version: Option<String>,
    pub notes: Option<String>,
    pub message: Option<String>,
    /// When the last check finished (RFC 3339, UTC).
    pub last_check: Option<String>,
}

#[derive(Default)]
pub struct Updates {
    status: Mutex<UpdateStatus>,
    #[cfg(desktop)]
    worker: desktop::Worker,
}

/// The channel this binary was built for (set by CI); `None` for local builds.
fn build_channel() -> Option<&'static str> {
    if testenv::flag("PEETMAIL_TEST_CANARY") { return Some("canary"); }
    option_env!("PEETMAIL_CHANNEL").filter(|c| CHANNELS.contains(c))
}

/// The saved choice, else the channel the build came from, else stable.
pub fn resolve_channel(saved: Option<&str>, build: Option<&str>) -> &'static str {
    let pick = |c: Option<&str>| c.and_then(|c| CHANNELS.iter().copied().find(|k| *k == c));
    pick(saved).or(pick(build)).unwrap_or("stable")
}

/// Where a channel's manifest lives. `test_base` (debug builds only) replaces GitHub.
#[cfg(any(desktop, test))]
pub fn feed_url(channel: &str, repo: Option<&str>, test_base: Option<&str>) -> Option<Url> {
    let url = if let Some(base) = test_base {
        format!("{}/{channel}/latest.json", base.trim_end_matches('/'))
    } else {
        let repo = repo.filter(|r| r.contains('/'))?;
        match channel {
            "canary" => format!("https://github.com/{repo}/releases/download/canary/latest.json"),
            _ => format!("https://github.com/{repo}/releases/latest/download/latest.json"),
        }
    };
    Url::parse(&url).ok()
}

fn channel(app: &AppHandle) -> String {
    let saved = app.state::<AppState>().db.with(|c| db::get_setting(c, KEY_CHANNEL)).ok().flatten();
    resolve_channel(saved.as_deref(), build_channel()).to_string()
}

/// Why this install can't update itself, if it can't. Linux needs the AppImage's own path
/// (`APPIMAGE`, set by the AppImage runtime) in a folder it can write to: the updater
/// replaces that file.
pub fn not_installable(os: &str, appimage: bool, folder_writable: bool) -> Option<&'static str> {
    if os == "android" {
        Some("PeetMail on Android can't update itself yet. Install the new APK from the releases page.")
    } else if os != "linux" {
        None
    } else if !appimage {
        Some("PeetMail updates itself only when run as an AppImage. Update this copy the way you installed it.")
    } else if !folder_writable {
        Some("PeetMail can't update itself from this folder. Move the AppImage somewhere you can write to, such as your home folder.")
    } else {
        None
    }
}

fn install_blocker() -> Option<&'static str> {
    let appimage = std::env::var_os("APPIMAGE").map(std::path::PathBuf::from);
    not_installable(std::env::consts::OS, appimage.is_some(), appimage.as_deref().is_some_and(folder_writable))
}

#[cfg(target_os = "linux")]
fn folder_writable(file: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Some(dir) = file.parent() else { return false };
    let Ok(dir) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return false };
    // SAFETY: a NUL-terminated path.
    unsafe { libc::access(dir.as_ptr(), libc::W_OK) == 0 }
}

#[cfg(not(target_os = "linux"))]
fn folder_writable(_: &std::path::Path) -> bool {
    true
}

/// Set just before restarting into an update, read (and cleared) by the next start.
const KEY_RESTART_TO_UPDATE: &str = "restarted_to_update";

/// Whether this start is the restart after installing an update.
#[cfg_attr(mobile, allow(dead_code))] // the restart after an update is desktop only
pub fn after_update(app: &AppHandle) -> bool {
    status(app).restarted
}

#[cfg(desktop)]
fn feed(channel: &str) -> Option<Url> {
    feed_url(channel, option_env!("PEETMAIL_UPDATE_REPO"), testenv::get("PEETMAIL_UPDATE_URL").as_deref())
}

#[cfg(desktop)]
fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn set(app: &AppHandle, f: impl FnOnce(&mut UpdateStatus)) -> UpdateStatus {
    let updates = app.state::<Updates>();
    let mut s = updates.status.lock().unwrap();
    f(&mut s);
    s.seq += 1;
    let out = s.clone();
    drop(s);
    let _ = app.emit(EVENT_UPDATE_STATUS, &out);
    out
}

pub fn status(app: &AppHandle) -> UpdateStatus {
    app.state::<Updates>().status.lock().unwrap().clone()
}

fn install_failed(target: &str, installed: &str, version: &str) -> bool {
    // Old builds saved a boolean marker without a target.
    !matches!(target, "" | "0" | "1") && target != format!("{installed}/{version}")
}

pub fn init(app: &AppHandle, _dir: std::path::PathBuf) {
    app.manage(Updates {
        status: Mutex::default(),
        #[cfg(desktop)]
        worker: desktop::Worker::new(_dir),
    });
    let channel = channel(app);
    let installed = build_channel().unwrap_or("stable");
    let version = app.package_info().version.to_string();
    let (target, automatic, metered) = app.state::<AppState>().db.with(|c| {
        let target = db::get_setting(c, KEY_RESTART_TO_UPDATE)?.unwrap_or_default();
        if !target.is_empty() {
            db::set_setting(c, KEY_RESTART_TO_UPDATE, "")?;
        }
        Ok((target, db::get_setting(c, "update_automatic")?.as_deref() != Some("off"),
            db::get_setting(c, "update_metered")?.as_deref() == Some("on")))
    }).unwrap_or_default();
    let blocker = install_blocker();
    #[cfg(desktop)]
    let enabled = feed(&channel).is_some() && blocker.is_none();
    #[cfg(mobile)]
    let enabled = false;
    let failed = install_failed(&target, installed, &version);
    set(app, |s| {
        s.state = if !enabled { "disabled" } else if failed { "error" } else { "idle" };
        s.message = if failed { Some(format!("The installation didn't finish. Still running {version}. Try again.")) }
            else { blocker.map(String::from) };
        s.restarted = !matches!(target.as_str(), "" | "0");
        s.automatic = automatic;
        s.metered = metered;
        s.channel = channel;
        s.installed_channel = installed.into();
        s.current_version = version;
    });
    #[cfg(desktop)]
    if enabled {
        desktop::start(app.clone(), failed);
    }
}

pub fn preferences(app: &AppHandle, automatic: bool, metered: bool) -> Result<UpdateStatus> {
    app.state::<AppState>().db.with(|c| {
        db::set_setting(c, "update_automatic", if automatic { "on" } else { "off" })?;
        db::set_setting(c, "update_metered", if metered { "on" } else { "off" })
    })?;
    Ok(set(app, |s| {
        s.automatic = automatic;
        s.metered = metered;
    }))
}

#[cfg(mobile)]
pub fn cancel(app: &AppHandle) -> UpdateStatus { status(app) }

#[cfg(mobile)]
pub async fn check(app: &AppHandle) -> UpdateStatus { status(app) }

#[cfg(mobile)]
pub fn install(_: &AppHandle) -> Result<()> { Err(AppError::Other("Install the new APK.".into())) }

pub fn set_channel(app: &AppHandle, channel: &str) -> Result<UpdateStatus> {
    if !CHANNELS.contains(&channel) || status(app).state == "disabled" {
        return Err(AppError::Other("Update channel unavailable.".into()));
    }
    #[cfg(desktop)]
    return desktop::switch(app, channel);
    #[cfg(mobile)]
    Ok(status(app))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirms_both_channel_and_version_after_restart() {
        assert!(!install_failed("stable/1.2.0", "stable", "1.2.0"));
        assert!(!install_failed("1", "stable", "1.2.0"));
        assert!(install_failed("stable/1.2.0", "canary", "1.2.0"));
        assert!(install_failed("stable/1.2.0", "stable", "1.1.0"));
    }

    #[test]
    fn channel_prefers_the_saved_choice_then_the_build() {
        assert_eq!(resolve_channel(Some("canary"), Some("stable")), "canary");
        assert_eq!(resolve_channel(None, Some("canary")), "canary");
        assert_eq!(resolve_channel(Some("nightly"), Some("canary")), "canary");
        assert_eq!(resolve_channel(None, None), "stable");
    }

    #[test]
    fn feeds_point_at_the_right_release() {
        let repo = Some("peetsoftware/peetmail");
        assert_eq!(
            feed_url("stable", repo, None).unwrap().as_str(),
            "https://github.com/peetsoftware/peetmail/releases/latest/download/latest.json"
        );
        assert_eq!(
            feed_url("canary", repo, None).unwrap().as_str(),
            "https://github.com/peetsoftware/peetmail/releases/download/canary/latest.json"
        );
        assert_eq!(feed_url("canary", repo, Some("http://127.0.0.1:4100/")).unwrap().as_str(), "http://127.0.0.1:4100/canary/latest.json");
    }

    #[test]
    fn canary_versions_sort_between_stable_releases() {
        // The version scheme from scripts/version.ts, compared the way the updater compares.
        let v = |s: &str| semver::Version::parse(s).unwrap();
        assert!(v("0.2.0") < v("0.2.1-canary.9"), "a canary is newer than the stable it follows");
        assert!(v("0.2.1-canary.9") < v("0.2.1-canary.10"), "run numbers compare as numbers");
        assert!(v("0.2.1-canary.10") < v("0.2.1"), "the next stable is newer than its canaries");
        assert!(v("0.3.0-beta.1") < v("0.3.0-canary.7"), "a canary of a beta sorts after the beta");
    }

    #[test]
    fn self_update_needs_windows_or_a_writable_appimage() {
        assert!(not_installable("windows", false, false).is_none());
        assert!(not_installable("linux", true, true).is_none());
        assert!(not_installable("linux", false, true).is_some_and(|m| m.contains("AppImage")));
        assert!(not_installable("linux", true, false).is_some_and(|m| m.contains("write to")));
        assert!(not_installable("android", false, false).is_some_and(|m| m.contains("APK")));
    }

    #[test]
    fn no_repo_means_no_updates() {
        assert!(feed_url("stable", None, None).is_none());
        assert!(feed_url("stable", Some(""), None).is_none());
    }
}
