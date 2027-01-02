//! One download at a time. Switching feeds invalidates both the running task
//! and the staged installer. Only the updater plugin ever installs bytes.
use super::*;
use crate::outbox;
use base64::{Engine, engine::general_purpose::STANDARD};
use minisign_verify::{PublicKey, Signature};
use serde::Deserialize;
use serde_json::Value;
use std::{fs, path::PathBuf};
use tauri_plugin_updater::{Update, Updater, UpdaterExt};

#[derive(Default)]
pub(super) struct Worker {
    dir: PathBuf,
    ready: Mutex<Option<Update>>,
    checking: tokio::sync::Mutex<()>,
    generation: tokio::sync::watch::Sender<u64>,
}

impl Worker {
    pub(super) fn new(dir: PathBuf) -> Self {
        Self { dir, ..Self::default() }
    }

    fn clear(&self) {
        for name in ["pending.json", "package"] {
            let _ = fs::remove_file(self.dir.join(name));
        }
    }

    fn stage(&self, channel: &str, update: &Update, bytes: &[u8]) -> Result<()> {
        fs::create_dir_all(&self.dir)?;
        self.clear();
        fs::write(self.dir.join("package"), bytes)?;
        let record = serde_json::json!({"channel": channel, "manifest": update.raw_json});
        // Write metadata last. A partial write is discarded on the next start.
        fs::write(self.dir.join("pending.json"), serde_json::to_vec(&record)?)?;
        Ok(())
    }

    fn restore(&self, app: &AppHandle, current: &UpdateStatus) -> Result<Option<Update>> {
        let record: Value = serde_json::from_slice(&fs::read(self.dir.join("pending.json"))?)?;
        if record["channel"] != current.channel { return Ok(None); }
        let Some(update) = updater(app, current)?.restore_update(record["manifest"].clone()).map_err(other)? else {
            return Ok(None);
        };
        if !compatible(app, &update, current)? { return Ok(None); }
        update.verify(&fs::read(self.dir.join("package"))?).map_err(other)?;
        Ok(Some(update))
    }
}

fn other(e: impl std::fmt::Display) -> AppError { AppError::Other(e.to_string()) }

#[derive(Deserialize)]
struct Compatibility {
    version: String,
    channel: String,
    schema: usize,
    format: usize,
}

fn signed_metadata(proof: &Value, key: &str) -> Option<Compatibility> {
    fn decode(s: &str) -> Option<String> {
        String::from_utf8(STANDARD.decode(s.trim()).ok()?).ok()
    }
    let payload = proof["payload"].as_str()?;
    let signature = Signature::decode(&decode(proof["signature"].as_str()?)?).ok()?;
    let key = PublicKey::decode(&decode(key)?).ok()?;
    key.verify(payload.as_bytes(), &signature, true).ok()?;
    serde_json::from_str(payload).ok()
}

fn returning_to_stable(s: &UpdateStatus) -> bool {
    s.installed_channel == "canary" && s.channel == "stable"
}

fn candidate(current: &semver::Version, target: &semver::Version, returning: bool) -> bool {
    target > current || (returning && target < current && target.pre.is_empty())
}

fn compatible(app: &AppHandle, update: &Update, current: &UpdateStatus) -> Result<bool> {
    let proof = &update.raw_json["compatibility"];
    let older = semver::Version::parse(&update.version).map_err(other)? < app.package_info().version;
    if proof.is_null() {
        // Legacy feeds have no compatibility declaration. Never roll back on one.
        return Ok(!older && !returning_to_stable(current));
    }
    let key = app.config().plugins.0.get("updater").and_then(|v| v["pubkey"].as_str()).unwrap_or_default();
    let data = signed_metadata(proof, key).ok_or_else(|| other("Invalid release compatibility signature."))?;
    supports(&data, &update.version, &current.channel)
}

fn supports(data: &Compatibility, version: &str, channel: &str) -> Result<bool> {
    if data.version != version || data.channel != channel {
        return Err(other("The signed release doesn't match this version and channel."));
    }
    Ok(data.schema >= db::MIGRATIONS.len() && data.format >= include_str!("../../data-format-version").trim().parse::<usize>().map_err(other)?)
}

fn updater(app: &AppHandle, current: &UpdateStatus) -> Result<Updater> {
    let returning = returning_to_stable(current);
    let url = feed(&current.channel).ok_or_else(|| other("Missing update feed."))?;
    app.updater_builder()
        .endpoints(vec![url]).map_err(other)?
        .version_comparator(move |from, release| candidate(&from, &release.version, returning))
        .timeout(Duration::from_secs(30))
        .on_before_exit(|| {
            log::logger().flush();
            crate::telemetry::shutdown();
            crate::crash::flush();
        })
        .build().map_err(other)
}

#[cfg(windows)]
async fn is_metered() -> bool {
    use windows::Networking::Connectivity::{NetworkCostType, NetworkInformation};
    NetworkInformation::GetInternetConnectionProfile()
        .and_then(|p| p.GetConnectionCost())
        .is_ok_and(|cost| {
            matches!(cost.NetworkCostType(), Ok(NetworkCostType::Fixed | NetworkCostType::Variable))
                || cost.Roaming().unwrap_or(false) || cost.OverDataLimit().unwrap_or(false)
        })
}

#[cfg(target_os = "linux")]
async fn is_metered() -> bool {
    let query = async {
        let bus = zbus::Connection::system().await.ok()?;
        let proxy = zbus::Proxy::new(&bus, "org.freedesktop.NetworkManager",
            "/org/freedesktop/NetworkManager", "org.freedesktop.NetworkManager").await.ok()?;
        proxy.get_property::<u32>("Metered").await.ok()
    };
    // NM_METERED_YES and NM_METERED_GUESS_YES.
    matches!(tokio::time::timeout(Duration::from_secs(2), query).await, Ok(Some(1 | 3)))
}

#[cfg(not(any(windows, target_os = "linux")))]
async fn is_metered() -> bool { false }

pub(super) fn start(app: AppHandle, failed: bool) {
    tauri::async_runtime::spawn(async move {
        {
            let updates = app.state::<Updates>();
            let worker = &updates.worker;
            let mut ready = worker.ready.lock().unwrap();
            let current = status(&app);
            if !failed && current.state == "idle" && worker.dir.join("pending.json").exists() {
                if let Ok(Some(update)) = worker.restore(&app, &current) {
                    set(&app, |s| mark_ready(s, &update));
                    *ready = Some(update);
                } else {
                    worker.clear();
                }
            } else if failed || current.state == "idle" {
                worker.clear();
            }
        }
        let first = testenv::get("PEETMAIL_UPDATE_FIRST_CHECK_SECS").and_then(|v| v.parse().ok()).unwrap_or(FIRST_CHECK_SECS);
        tokio::time::sleep(Duration::from_secs(first)).await;
        loop {
            run(&app, false).await;
            tokio::time::sleep(Duration::from_secs(CHECK_EVERY_SECS)).await;
        }
    });
}

fn mark_ready(s: &mut UpdateStatus, update: &Update) {
    s.state = "ready";
    s.version = Some(update.version.clone());
    s.notes = update.body.clone().filter(|n| !n.trim().is_empty());
    s.message = None;
}

pub fn cancel(app: &AppHandle) -> UpdateStatus {
    let updates = app.state::<Updates>();
    let worker = &updates.worker;
    let _ready = worker.ready.lock().unwrap();
    let current = status(app);
    if !matches!(current.state, "checking" | "downloading" | "verifying") {
        return current;
    }
    worker.generation.send_modify(|n| *n += 1);
    set(app, |s| {
        s.state = if s.version.is_some() { "available" } else { "idle" };
        s.downloaded = 0;
        s.total = None;
    })
}

pub(super) fn switch(app: &AppHandle, channel: &str) -> Result<UpdateStatus> {
    let updates = app.state::<Updates>();
    let worker = &updates.worker;
    let mut ready = worker.ready.lock().unwrap();
    if status(app).state == "installing" { return Err(other("Already installing.")); }
    app.state::<AppState>().db.with(|c| db::set_setting(c, KEY_CHANNEL, channel))?;
    worker.generation.send_modify(|n| *n += 1);
    *ready = None;
    worker.clear();
    let out = set(app, |s| {
        s.channel = channel.to_string();
        s.state = "idle";
        s.version = None;
        s.notes = None;
        s.message = None;
        s.last_check = None;
        s.downloaded = 0;
        s.total = None;
    });
    drop(ready);
    let app = app.clone();
    tauri::async_runtime::spawn(async move { run(&app, false).await });
    Ok(out)
}

pub async fn check(app: &AppHandle) -> UpdateStatus { run(app, true).await }

enum Outcome {
    Current,
    Waiting,
    Available(String),
    Downloaded(Box<Update>, Vec<u8>),
}

async fn run(app: &AppHandle, manual: bool) -> UpdateStatus {
    let updates = app.state::<Updates>();
    let worker = &updates.worker;
    let mut generation = worker.generation.subscribe();
    let _guard = worker.checking.lock().await;
    let current = {
        let ready = worker.ready.lock().unwrap();
        let s = status(app);
        if generation.has_changed().unwrap_or(true) || ready.is_some() || matches!(s.state, "disabled" | "installing") {
            return s;
        }
        set(app, |s| {
            s.state = "checking";
            s.message = None;
            s.version = None;
            s.downloaded = 0;
            s.total = None;
        })
    };
    let result = tokio::select! {
        _ = generation.changed() => return status(app),
        result = prepare(app, &current, manual) => result,
    };
    let mut ready = worker.ready.lock().unwrap();
    if generation.has_changed().unwrap_or(true) { return status(app); }
    let result = result.and_then(|outcome| {
        if let Outcome::Downloaded(update, bytes) = &outcome {
            worker.stage(&current.channel, update, bytes)?;
        }
        Ok(outcome)
    });
    crate::telemetry::count("peetmail.update.checks", 1, &[
        crate::telemetry::attr(crate::telemetry::Key::Channel, if current.channel == "canary" { "canary" } else { "stable" }),
        crate::telemetry::attr(crate::telemetry::Key::Outcome, match &result {
            Ok(Outcome::Current) => "up_to_date",
            Ok(Outcome::Waiting) => "waiting",
            Ok(Outcome::Available(_)) => "available",
            Ok(Outcome::Downloaded(..)) => "downloaded",
            Err(_) => "error",
        }),
    ]);
    set(app, |s| {
        s.last_check = Some(now());
        match result {
            Ok(Outcome::Current) => s.state = "upToDate",
            Ok(Outcome::Waiting) => s.state = "waiting",
            Ok(Outcome::Available(version)) => {
                s.state = "available";
                s.version = Some(version);
            }
            Ok(Outcome::Downloaded(update, _)) => {
                mark_ready(s, &update);
                *ready = Some(*update);
            }
            Err(e) => {
                s.state = "error";
                s.message = Some(e.to_string());
            }
        }
    })
}

async fn prepare(app: &AppHandle, current: &UpdateStatus, manual: bool) -> Result<Outcome> {
    let Some(mut update) = updater(app, current)?.check().await.map_err(other)? else {
        return Ok(if returning_to_stable(current) { Outcome::Waiting } else { Outcome::Current });
    };
    if !compatible(app, &update, current)? { return Ok(Outcome::Waiting); }
    let prefs = status(app);
    if !manual && (!prefs.automatic || (!prefs.metered && is_metered().await)) {
        return Ok(Outcome::Available(update.version));
    }
    update.timeout = Some(Duration::from_secs(300));
    let progress = |state, downloaded, total| {
        set(app, |s| {
            if s.channel != current.channel || !matches!(s.state, "checking" | "downloading") { return; }
            s.state = state;
            s.version = Some(update.version.clone());
            s.downloaded = downloaded;
            s.total = total;
        });
    };
    progress("downloading", 0, None);
    let mut bytes = 0;
    let mut last = 0;
    let data = update.download(|size, total| {
        bytes += size as u64;
        if last == 0 || bytes - last >= 256 * 1024 {
            progress("downloading", bytes, total);
            last = bytes;
        }
    }, || { set(app, |s| {
        if s.channel == current.channel && s.state == "downloading" { s.state = "verifying"; }
    }); }).await.map_err(other)?;
    Ok(Outcome::Downloaded(Box::new(update), data))
}

#[cfg(target_os = "linux")]
pub fn change_installation(app: &AppHandle, remove: bool) -> Result<()> {
    let updates = app.state::<Updates>();
    let _guard = updates.worker.ready.try_lock().map_err(|_| other("An update is in progress. Try again shortly."))?;
    if app.state::<AppState>().db.with(|c| outbox::sends_in_progress(c))? > 0 {
        return Err(other("A message is still sending. Try again in a few seconds."));
    }
    crate::integration::change(app, remove)
}

pub fn install(app: &AppHandle) -> Result<()> {
    let updates = app.state::<Updates>();
    let worker = &updates.worker;
    let mut ready = worker.ready.lock().unwrap();
    let update = ready.as_ref().ok_or_else(|| other("No update is ready to install."))?;
    let db = &app.state::<AppState>().db;
    let bytes = fs::read(worker.dir.join("package")).map_err(other).and_then(|bytes| {
        update.verify(&bytes).map_err(other)?;
        Ok(bytes)
    });
    let bytes = match bytes {
        Ok(bytes) => bytes,
        Err(e) => {
            *ready = None;
            worker.clear();
            set(app, |s| { s.state = "error"; s.message = Some(e.to_string()); });
            return Err(e);
        }
    };
    if db.with(|c| outbox::sends_in_progress(c))? > 0 {
        return Err(other("A message is still sending. Try again in a few seconds."));
    }
    if let Some(path) = testenv::get("PEETMAIL_FAKE_UPDATE_INSTALL") {
        let record = serde_json::json!({ "version": update.version, "bytes": bytes.len() });
        fs::write(path, record.to_string())?;
        return Ok(());
    }
    let target = format!("{}/{}", status(app).channel, update.version);
    db.with(|c| db::set_setting(c, KEY_RESTART_TO_UPDATE, &target))?;
    set(app, |s| s.state = "installing");
    let core = crate::context::Core::from(app);
    crate::agent::updating(&core);
    if let Err(e) = update.install(&bytes) {
        if let Err(e) = crate::agent::refresh(&core) {
            log::warn!("agents: {e}");
        }
        let _ = db.with(|c| db::set_setting(c, KEY_RESTART_TO_UPDATE, ""));
        set(app, |s| mark_ready(s, update));
        return Err(other(format!("Couldn't start the installer: {e}")));
    }
    log::logger().flush();
    crate::telemetry::shutdown();
    crate::crash::flush();
    app.restart();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_releases_only_qualify_on_an_explicit_return_to_stable() {
        let version = |s: &str| semver::Version::parse(s).unwrap();
        let current = version("1.2.0-canary.3");
        assert!(!candidate(&current, &version("1.1.9"), false));
        assert!(!candidate(&current, &version("1.2.0-canary.2"), true));
        assert!(!candidate(&current, &current, true));
        assert!(candidate(&current, &version("1.1.9"), true));
        assert!(candidate(&current, &version("1.2.0"), false));
        let mut s = UpdateStatus { installed_channel: "canary".into(), channel: "stable".into(), ..Default::default() };
        assert!(returning_to_stable(&s));
        s.installed_channel = "stable".into();
        assert!(!returning_to_stable(&s));
    }

    #[test]
    fn signature_covers_the_compatibility_claims() {
        let key = include_str!("../../../tests/harness/updater/test.key.pub");
        let mut proof = serde_json::json!({
            "payload": include_str!("../../../tests/harness/updater/compatibility.json"),
            "signature": include_str!("../../../tests/harness/updater/compatibility.json.sig")
        });
        let mut data = signed_metadata(&proof, key).unwrap();
        assert!(supports(&data, "0.1.0", "canary").is_err());
        assert!(supports(&data, "0.1.1", "stable").is_err());
        data.schema = db::MIGRATIONS.len();
        data.format = usize::MAX;
        assert!(supports(&data, "0.1.0", "stable").unwrap());
        data.format = 0;
        assert!(!supports(&data, "0.1.0", "stable").unwrap());
        data.format = usize::MAX;
        data.schema -= 1;
        assert!(!supports(&data, "0.1.0", "stable").unwrap());
        proof["payload"] = Value::String(format!("{} ", proof["payload"].as_str().unwrap()));
        assert!(signed_metadata(&proof, key).is_none());
    }

    #[test]
    fn release_script_counts_the_same_migrations_as_the_app() {
        let files = fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/migrations")).unwrap();
        assert_eq!(files.filter(|f| f.as_ref().unwrap().path().extension().is_some_and(|e| e == "sql")).count(), db::MIGRATIONS.len());
    }
}
