// The WhatsApp library's types nest deeper than the compiler looks by default.
#![recursion_limit = "512"]

mod actions;
#[cfg(desktop)]
mod agent;
#[cfg(target_os = "android")]
mod android;
mod auth;
mod availability;
mod background;
mod calendar;
mod chat;
mod commands;
mod context;
mod crash;
mod datadir;
mod db;
mod default_mail;
mod draft_files;
mod draft_sync;
mod drafts;
mod error;
mod event_edit;
mod followups;
mod gcal;
mod gmail;
mod gmail_send;
mod graph;
mod graph_send;
#[cfg(desktop)]
mod handoff;
mod health;
#[cfg(target_os = "linux")]
mod integration;
mod items;
mod labels;
mod lifecycle;
mod logging;
mod mail;
mod mail_folders;
mod meeting_links;
mod notify;
mod ops;
mod out_of_office;
mod outbox;
mod people;
mod pictures;
mod query;
mod recurrence;
mod reminders;
mod rooms;
mod sanitize;
mod screen;
mod scrub;
mod secure;
mod server_search;
mod shared_mailboxes;
mod state;
mod support;
mod sync;
mod telemetry;
mod testenv;
mod themes;
mod unsubscribe;
mod update;

use std::time::Duration;

use tauri::Manager;

/// Delta polls are cheap; Graph change notifications need a public webhook,
/// which a desktop app doesn't have.
const DEFAULT_SYNC_INTERVAL_SECS: u64 = 60;

/// The main window is built in code (not tauri.conf.json) so the test harness can
/// run it headless: off-screen, out of the taskbar, and never stealing focus.
/// Panics normally go only to stderr, which is gone once the terminal (or the window, for
/// an installed app) closes. Put them in the log file too, with where and a backtrace, so
/// a crash leaves evidence. The default hook still runs (stderr output unchanged).
fn install_panic_logging() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let backtrace = std::backtrace::Backtrace::force_capture();
        log::error!("PANIC in thread '{}': {info}\n{backtrace}", thread.name().unwrap_or("unnamed"));
        log::logger().flush();
        default_hook(info);
    }));
}

/// Early dev builds used another identifier, so their data sits in sibling folders. Moves
/// it over once; a failure (say the old build is still running) is logged and we start fresh.
fn adopt_legacy_data(roaming: &std::path::Path, local: &std::path::Path) {
    for (dir, names) in [(roaming, datadir::DB_FILES), (local, datadir::WEBVIEW_FILES)] {
        match datadir::adopt_legacy(dir, names) {
            Ok(true) => log::info!("moved {} from {}", names[0], datadir::LEGACY_IDENTIFIER),
            Ok(false) => {}
            Err(e) => log::error!("couldn't move {} from {}: {e}", names[0], datadir::LEGACY_IDENTIFIER),
        }
    }
}

/// PeetMail can't start (e.g. its database is from a newer version). Says why in a message
/// box rather than vanishing, then exits. Headless test runs only log it.
fn fatal_startup_error(message: &str) -> ! {
    log::error!("cannot start: {message}");
    log::logger().flush();
    if !testenv::flag("PEETMAIL_HEADLESS") {
        show_error_box("PeetMail can't start", message);
    }
    std::process::exit(1);
}

#[cfg(windows)]
fn show_error_box(caption: &str, message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (text, caption) = (wide(message), wide(caption));
    // SAFETY: both strings are NUL-terminated UTF-16 that outlive the call.
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), MB_OK | MB_ICONERROR) };
}

/// Linux has no system message box API; the desktop's dialog tools do the job (zenity on
/// GNOME and most others, kdialog on KDE). Without either the reason is only in the log
/// and on stderr.
#[cfg(target_os = "linux")]
fn show_error_box(caption: &str, message: &str) {
    use std::process::Command;
    eprintln!("{caption}: {message}");
    // Inside an AppImage these point GTK and GIO at the bundled copies, which the system's
    // zenity mustn't load.
    const APPIMAGE_ENV: [&str; 10] = [
        "LD_LIBRARY_PATH", "GTK_PATH", "GTK_EXE_PREFIX", "GTK_DATA_PREFIX", "GTK_IM_MODULE_FILE",
        "GDK_PIXBUF_MODULE_FILE", "GIO_MODULE_DIR", "GSETTINGS_SCHEMA_DIR", "GI_TYPELIB_PATH", "GDK_BACKEND",
    ];
    let tries: [(&str, Vec<&str>); 2] = [
        ("zenity", vec!["--error", "--title", caption, "--text", message, "--no-markup"]),
        ("kdialog", vec!["--title", caption, "--error", message]),
    ];
    for (tool, args) in tries {
        let mut cmd = Command::new(tool);
        cmd.args(args);
        if std::env::var_os("APPIMAGE").is_some() {
            for k in APPIMAGE_ENV {
                cmd.env_remove(k);
            }
        }
        // The dialog showed (closing it with Esc also exits non-zero): don't show a second.
        if cmd.status().is_ok_and(|s| s.code() != Some(127) && s.code().is_some()) {
            return;
        }
    }
}

/// Android has no message box a native library can raise before the webview is up; the
/// reason goes to the log (logcat). TODO(android stage 1): show it in the webview.
#[cfg(target_os = "android")]
fn show_error_box(caption: &str, message: &str) {
    log::error!("{caption}: {message}");
}

/// Brings the main window back (tray click, second launch, tray menu, a clicked notification).
#[cfg(desktop)]
fn show_main_window(app: &tauri::AppHandle) {
    // A headless test's window stays hidden.
    if testenv::flag("PEETMAIL_HEADLESS") {
        return;
    }
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// A window's webview: every window has to be made with the same profile and browser
/// arguments, or WebView2 refuses the second one.
#[cfg(desktop)]
fn window_builder<'a, M: Manager<tauri::Wry>>(app: &'a M, label: &str, url: tauri::WebviewUrl) -> tauri::WebviewWindowBuilder<'a, tauri::Wry, M> {
    let mut builder = tauri::WebviewWindowBuilder::new(app, label, url)
        // The title bar is drawn by the app (TitleBar.svelte); keep the native shadow.
        .decorations(false)
        .shadow(true)
        .background_color(themes::window_background(&app.state::<state::AppState>()))
        // Files dropped on the window reach the page as HTML drag and drop (the composer).
        .disable_drag_drop_handler();
    // WebKit can mask the platform in its user agent. Send only the control style.
    #[cfg(target_os = "linux")]
    {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        builder = builder.initialization_script(if kde_session(&desktop) {
            "window.__PEETMAIL_CONTROLS__ = 'breeze';"
        } else {
            "window.__PEETMAIL_CONTROLS__ = 'linux';"
        });
    }
    // A dev build gets a WebView profile (localStorage) of its own, apart from the installed app's.
    if dev_data() {
        builder = builder.data_directory(datadir::dev_dir().join("webview"));
    }
    // Tests: WebView2's browser arguments (the DevTools port), set on the window itself.
    // WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS can't be relied on: whether WebView2 lets it
    // override the app's own arguments varies (on CI it never did).
    if let Some(args) = testenv::get("PEETMAIL_WEBVIEW2_ARGS") {
        builder = builder.additional_browser_args(&args);
    }
    if testenv::flag("PEETMAIL_HEADLESS") {
        // Never shown: WebView2 keeps rendering (screenshots, input over CDP) for a
        // hidden window, and nothing flashes up or steals focus.
        builder = builder.visible(false).focused(false).skip_taskbar(true);
    }
    builder
}

/// The smallest a window may be. A tiling desktop picks the size itself and squashes the
/// picture of a window that won't go that small, so there the page adapts instead.
#[cfg(desktop)]
fn min_size(width: f64, height: f64) -> (f64, f64) {
    #[cfg(target_os = "linux")]
    if tiling_session(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default()) {
        return (320.0, 240.0);
    }
    (width, height)
}

#[cfg(target_os = "linux")]
fn tiling_session(desktop: &str) -> bool {
    desktop.split(':').any(|d| ["hyprland", "sway", "niri", "river", "i3"].iter().any(|t| d.eq_ignore_ascii_case(t)))
}

/// The chat window (chat/mod.rs): opens it, or brings it to the front.
#[cfg(desktop)]
fn show_chat_window(app: &tauri::AppHandle) -> tauri::Result<()> {
    if let Some(w) = app.get_webview_window("chat") {
        w.unminimize()?;
        w.show()?;
        return w.set_focus();
    }
    // Wider than the phone layout's limit (layout.svelte.ts), which has no title bar.
    let chat_min = min_size(700.0, 480.0);
    window_builder(app, "chat", tauri::WebviewUrl::App("chat".into())).title("PeetMail Chat").inner_size(1000.0, 720.0).min_inner_size(chat_min.0, chat_min.1).build()?;
    Ok(())
}

/// Tray icon: click to open; menu with Open, Sync now, Quit.
#[cfg(desktop)]
fn create_tray(app: &tauri::App) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    let open = MenuItem::with_id(app, "open", "Open PeetMail", true, None::<&str>)?;
    let chat = MenuItem::with_id(app, "chat", "Open chat", true, None::<&str>)?;
    let sync = MenuItem::with_id(app, "sync", "Sync now", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit PeetMail", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &chat, &sync, &PredefinedMenuItem::separator(app)?, &quit])?;
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip("PeetMail")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id.as_ref() {
            "open" => show_main_window(app),
            // Off the event loop: making a window from a menu handler deadlocks on Windows.
            "chat" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = show_chat_window(&app) {
                        log::error!("chat window: {e}");
                    }
                });
            }
            "sync" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    outbox::kick(&app);
                    let _ = mail::sync_all(&app).await;
                });
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                show_main_window(tray.app_handle());
            }
        });
    // The hand-tuned small icon (scripts/icons.ts): the window icon scaled down to tray size
    // goes blurry.
    match tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png")) {
        Ok(icon) => tray = tray.icon(icon),
        Err(e) => {
            log::warn!("tray icon: {e}");
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
        }
    }
    tray.build(app)?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn kde_session(desktop: &str) -> bool {
    // XDG_CURRENT_DESKTOP is a colon-separated list, including on derivative desktops.
    desktop.split(':').any(|name| name.eq_ignore_ascii_case("KDE") || name.eq_ignore_ascii_case("Plasma"))
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn detects_plasma_in_desktop_lists() {
    assert!(kde_session("KDE"));
    assert!(kde_session("vendor:plasma"));
    assert!(!kde_session("ubuntu:GNOME"));
    assert!(!kde_session("notKDE"));
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn detects_tiling_desktops() {
    assert!(tiling_session("Hyprland"));
    assert!(tiling_session("sway:wlroots"));
    assert!(!tiling_session("KDE"));
    assert!(!tiling_session("ubuntu:GNOME"));
    assert!(!tiling_session(""));
}

#[cfg(desktop)]
fn create_main_window(app: &tauri::App) -> tauri::Result<()> {
    let headless = testenv::flag("PEETMAIL_HEADLESS");
    // Started at sign-in (autostart): wait in the tray.
    // A restart to update keeps the old arguments (Linux), but the user just asked for it,
    // so the window shows.
    let after_update = update::after_update(app.handle());
    let minimized = std::env::args().any(|a| a == "--minimized") && !after_update;
    let min = min_size(900.0, 560.0);
    let mut builder = window_builder(app, "main", tauri::WebviewUrl::default()).title("PeetMail").inner_size(1280.0, 820.0).min_inner_size(min.0, min.1);
    // Tests and the drive CLI: a phone-sized window, so the page lays out compact for good
    // (a viewport override lasts only as long as one DevTools connection).
    if let Some((w, h)) = testenv::window_size() {
        builder = builder.min_inner_size(w, h).inner_size(w, h);
    }
    if !headless {
        builder = builder.visible(!minimized).center();
    }
    builder.build()?;
    Ok(())
}

/// A phone has one full-screen window: no size, decorations, tray or profile to choose.
#[cfg(mobile)]
fn create_main_window(app: &tauri::App) -> tauri::Result<()> {
    tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::default()).build()?;
    Ok(())
}

/// A dev build (`pnpm tauri dev`, which loads the Vite server) works on its own copy of the
/// installed app's data, so its migrations never lock the installed version out. Test builds
/// embed the frontend and always pass PEETMAIL_DATA_DIR, so they never do.
///
/// A phone running `tauri android dev` has no checkout to keep `.peetmail-dev` in, and no
/// installed copy beside it to protect: it uses its own app data folder.
fn dev_data() -> bool {
    cfg!(desktop) && tauri::is_dev() && testenv::get("PEETMAIL_DATA_DIR").is_none()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let started = std::time::Instant::now();
    let mut data_dir_override = testenv::get("PEETMAIL_DATA_DIR").map(std::path::PathBuf::from);
    let is_test = data_dir_override.is_some();
    let dev_data = dev_data();
    #[cfg(target_os = "linux")]
    if !tauri::is_dev() && !is_test { integration::prepare(); }
    // Logging isn't up yet: how the copy went is reported in setup.
    let mut dev_seed = Ok(false);
    if dev_data {
        let dev = datadir::dev_dir();
        if let Some(prod) = datadir::app_data_dir() {
            dev_seed = datadir::seed_dev(&prod, &dev);
        }
        data_dir_override = Some(dev);
    }
    // First, before Tauri: crash reporting covers startup, and the crash reporter process
    // (this binary run again) stops inside here.
    #[cfg(desktop)]
    if let Some(dir) = data_dir_override.clone().or_else(datadir::app_data_dir) {
        crash::init_early(&dir.join("peetmail.db"));
    }
    let sync_interval = Duration::from_secs(
        testenv::get("PEETMAIL_SYNC_INTERVAL_SECS")
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_SYNC_INTERVAL_SECS),
    );

    let mut log = tauri_plugin_log::Builder::new().level(log::LevelFilter::Info);
    if let Some(dir) = &data_dir_override {
        // Keep test logs next to the test database instead of mixing them with the real app's.
        log = log.clear_targets().targets([
            tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::Stdout),
            tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::Folder {
                path: dir.join("logs"),
                file_name: Some("PeetMail".into()),
            }),
        ]);
    }

    // Tests run several copies at once (and alongside the real app), so only a real
    // install is single-instance: a second launch just shows the running window. A dev
    // build shares the installed app's identifier, so it skips this too (else launching it
    // would just bring up the installed app).
    #[cfg_attr(all(mobile, not(target_os = "android")), allow(unused_mut))]
    let mut builder = tauri::Builder::default();
    #[cfg(desktop)]
    {
        if data_dir_override.is_none() {
            builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _cwd| handoff::launched_again(app, &args)));
        }
        builder = builder
            .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec!["--minimized"])))
            .plugin(tauri_plugin_updater::Builder::new().build());
    }
    #[cfg(target_os = "android")]
    {
        builder = builder.plugin(android::plugin());
    }
    builder
        .plugin(tauri_plugin_notification::init())
        .on_window_event(|window, event| {
            lifecycle::on_window_event(window.app_handle(), event);
            // Coming back to PeetMail is a good moment to pick up settings changed elsewhere.
            if let tauri::WindowEvent::Focused(true) = event {
                sync::store::WAKE.notify_one();
            }
            // Closing the main window hides it to the tray (unless that's turned off); the
            // chat window just closes.
            #[cfg(desktop)]
            if let tauri::WindowEvent::CloseRequested { api, .. } = event
                && window.label() == "main"
            {
                let state = window.app_handle().state::<state::AppState>();
                if state.preferences().map(|p| p.close_to_tray).unwrap_or(true) {
                    api.prevent_close();
                    let _ = window.hide();
                } else if let Some(chat) = window.app_handle().get_webview_window("chat") {
                    // Quitting: PeetMail runs as long as it has a window.
                    let _ = chat.close();
                }
            }
        })
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
            // The log plugin is added here (not with the others) so its logger can be wrapped:
            // recent lines ride along with crash reports as breadcrumbs (see crash.rs).
            let (log_plugin, max_level, logger) = log.split(app.handle())?;
            app.handle().plugin(log_plugin)?;
            // Never fatal: starting without a log beats not starting.
            if let Err(e) = logging::install(Box::new(crash::TrailLogger(logger)), max_level) {
                eprintln!("PeetMail: no log this run: {e}");
            }
            install_panic_logging();
            let dir = match data_dir_override {
                Some(dir) => dir,
                None => {
                    let dir = app.path().app_data_dir()?;
                    adopt_legacy_data(&dir, &app.path().app_local_data_dir()?);
                    dir
                }
            };
            std::fs::create_dir_all(&dir)?;
            // Desktop starts crash reporting before Tauri (datadir::app_data_dir); Android's
            // data folder is only known from here.
            #[cfg(target_os = "android")]
            crash::init_early(&dir.join("peetmail.db"));
            // Mail, logs and the database live here. Some distros make home folders readable
            // by everyone; this folder isn't (Windows' %APPDATA% already isn't).
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Err(e) = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)) {
                    log::warn!("couldn't make the data folder private: {e}");
                }
            }
            // A dev or test build isn't single-instance (above), and two on one folder would both
            // send what's waiting. `peetmail-cli` can start one just as another comes up.
            #[cfg(desktop)]
            if is_test || dev_data {
                let running = std::fs::File::create(dir.join("running.lock"))?;
                if let Err(std::fs::TryLockError::WouldBlock) = running.try_lock() {
                    log::warn!("PeetMail is already running on {}", dir.display());
                    log::logger().flush();
                    std::process::exit(0);
                }
                // Until this process ends.
                std::mem::forget(running);
            }
            match &dev_seed {
                Ok(true) => log::info!("dev build: copied the installed app's database to {}", dir.display()),
                Ok(false) => {}
                // Carrying on would start an empty mailbox that every later run keeps.
                Err(e) => fatal_startup_error(&format!("This dev build couldn't copy the installed app's database to {}: {e}", dir.display())),
            }
            secure::init(&dir, !is_test);
            // Android: the key comes out of the Keystore through Kotlin, which can't be asked
            // from the main thread (sync commands). Fetch it now, once, off that thread.
            #[cfg(target_os = "android")]
            std::thread::spawn(|| {
                if let Err(e) = secure::warm() {
                    log::warn!("couldn't load the key for saved sign-ins: {e}");
                }
            });
            let db = match db::Db::open(&dir.join("peetmail.db")) {
                Ok(db) => db,
                Err(e) => fatal_startup_error(&e.to_string()),
            };
            // Sends a process stopped midway go again. Not while a background job (Android)
            // in this process is sending right now: it finishes them.
            match state::OUTBOX_LOCK.try_lock() {
                Ok(_idle) => db.with(|c| outbox::reset_inflight(c))?,
                Err(_) => log::info!("a background check is sending; leaving its sends to it"),
            }
            // A server search still open when the app closed: what it fetched goes again.
            db.with(|c| db::clear_search_cache(c))?;
            // Drafts changed here that never reached the server get another go.
            if let Err(e) = db.with(|c| {
                for (account_id, id) in drafts::unpushed(c)? {
                    outbox::enqueue_push_draft(c, account_id, id)?;
                }
                Ok(())
            }) {
                log::warn!("queueing draft pushes: {e}");
            }
            #[cfg(desktop)]
            if let Err(e) = db.with(|c| agent::forget_old_steps(c)) {
                log::warn!("forgetting agents' old steps: {e}");
            }
            match db.with(|c| draft_files::purge_orphans(c)) {
                Ok(n) if n > 0 => log::info!("dropped {n} attached files no send needs"),
                Ok(_) => {}
                Err(e) => log::warn!("purging attached files: {e}"),
            }
            crash::after_db(&db);
            match db.with(|c| Ok((crash::install_id(c)?, db::get_setting(c, telemetry::KEY_USAGE_DATA)?))) {
                Ok((install_id, usage)) => telemetry::init(&install_id, usage.as_deref() != Some("off")),
                Err(e) => log::error!("telemetry: reading settings: {e}"),
            }
            app.manage(state::AppState::new(db));
            #[cfg(target_os = "android")]
            {
                background::set_app(app.handle());
                let handle = app.handle().clone();
                // Blocks on Kotlin: off the main thread.
                std::thread::spawn(move || background::schedule(&handle.state::<state::AppState>()));
            }
            // Keep large installers out of roaming profiles. Harness and dev
            // instances must never see an installed app's pending package.
            let cache = if is_test || dev_data { dir.clone() } else { app.path().app_cache_dir().unwrap_or_else(|_| dir.clone()) };
            update::init(app.handle(), cache.join("updates"));
            health::start(app.handle());
            #[cfg(desktop)]
            {
                // A restart to update keeps the old arguments (Linux): that link was dealt with.
                if !update::after_update(app.handle()) {
                    handoff::started_with(&std::env::args().collect::<Vec<_>>());
                }
                use tauri_plugin_notification::NotificationExt;
                let handle = app.handle().clone();
                notify::register_buttons(app.handle())?;
                app.notification().on_action(move |a| handoff::notification_action(&handle, a))?;
            }
            create_main_window(app)?;
            telemetry::record_ms("app.startup", started.elapsed().as_secs_f64() * 1000.0, &[]);
            telemetry::start_sampling(app.handle().clone());
            // Headless test runs mustn't put icons in the user's taskbar.
            #[cfg(desktop)]
            if !testenv::flag("PEETMAIL_HEADLESS") {
                create_tray(app)?;
            }

            // Snoozes wake on time: a cheap indexed check each second. Meeting reminders, set
            // in whole minutes, are looked for less often.
            let core = context::Core::from(app.handle());
            let chats = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut until_reminders = 0;
                loop {
                    background::wake_snoozes(&core);
                    background::check_followups(&core);
                    chat::live::wake_snoozes(&chats);
                    #[cfg(desktop)]
                    chat::phone::expire(&chats);
                    if until_reminders == 0 {
                        reminders::remind(&core);
                        until_reminders = 5;
                    }
                    until_reminders -= 1;
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
            });

            sync::engine::start(app.handle(), sync_interval);
            chat::teams::live::start(app.handle());
            #[cfg(desktop)]
            {
                chat::whatsapp::start(app.handle());
                chat::signal::start(app.handle());
                chat::bridge::start(app.handle());
            }

            #[cfg(desktop)]
            agent::start(&context::Core::from(app.handle()));

            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    // A phone in the background has no network (lifecycle.rs); coming back
                    // syncs at once instead.
                    if !lifecycle::in_front() {
                        tokio::time::sleep(sync_interval).await;
                        continue;
                    }
                    // Retry anything queued while offline before pulling changes.
                    outbox::kick(&handle);
                    if let Err(e) = mail::sync_all(&handle).await {
                        log::error!("background sync: {e}");
                    }
                    tokio::time::sleep(sync_interval).await;
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::bootstrap,
            commands::set_client_id,
            commands::sign_in,
            commands::cancel_sign_in,
            commands::sign_out,
            commands::add_shared_mailbox,
            commands::set_shared_mailbox_notify,
            commands::list_folders,
            commands::list_threads,
            commands::get_thread,
            commands::search_server,
            commands::fetch_search_conversation,
            commands::clear_server_search,
            commands::get_message_body,
            commands::sync_now,
            sync::commands::settings_sync_status,
            sync::commands::synced_accounts,
            sync::commands::dismiss_synced_account,
            sync::commands::settings_sync_connect,
            sync::commands::settings_sync_join,
            sync::commands::settings_sync_create,
            sync::commands::settings_sync_cancel,
            sync::commands::settings_sync_now,
            sync::commands::settings_sync_devices,
            sync::commands::settings_sync_revoke,
            sync::commands::settings_sync_identities,
            sync::commands::settings_sync_unlink,
            sync::commands::settings_sync_change_passphrase,
            sync::commands::settings_sync_recovery_key,
            sync::commands::settings_sync_disable,
            sync::commands::settings_sync_delete_account,
            commands::set_cache_limits,
            themes::get_themes,
            themes::set_theme,
            themes::save_theme,
            themes::delete_theme,
            themes::paint_window,
            commands::set_preferences,
            commands::record_open,
            commands::recent_opens,
            commands::list_events,
            commands::fetch_events,
            commands::invite_event,
            commands::respond_to_event,
            commands::event_detail,
            commands::event_for_edit,
            commands::list_rooms,
            commands::availability,
            commands::search_events,
            commands::search_events_server,
            commands::list_calendars,
            commands::set_calendar_shown,
            commands::meeting_provider,
            commands::reconnect_account,
            commands::out_of_office,
            commands::connect_out_of_office,
            commands::set_out_of_office,
            commands::update_event,
            commands::delete_calendar_event,
            commands::create_event,
            commands::snooze_thread,
            commands::snooze_threads,
            commands::move_threads,
            commands::list_mail_folders,
            commands::label_threads,
            commands::labels_on,
            commands::create_label,
            commands::unsnooze_thread,
            commands::remind_threads,
            commands::list_snoozed,
            commands::unsubscribe_way,
            commands::unsubscribe_one_click,
            commands::list_snippets,
            commands::list_signatures,
            commands::set_google_client,
            commands::desktop_installation,
            commands::change_desktop_installation,
            commands::get_autostart,
            commands::set_autostart,
            commands::quit_app,
            commands::move_to_background,
            commands::take_pending,
            commands::notification_permission,
            commands::open_notification_settings,
            commands::open_battery_settings,
            commands::open_external,
            commands::debug_panic,
            commands::debug_launch,
            commands::debug_notification_action,
            commands::set_clock,
            default_mail::default_mail_app,
            default_mail::make_default_mail_app,
            commands::set_snippets,
            commands::set_signatures,
            commands::cancel_send,
            commands::add_draft_file,
            commands::draft_picture,
            commands::remove_draft_files,
            commands::save_draft,
            commands::list_drafts,
            commands::writing_draft,
            commands::delete_draft,
            commands::scheduled_sends,
            commands::thread_action,
            commands::threads_action,
            commands::mark_view_read,
            commands::mail_rules,
            commands::mute_threads,
            commands::block_sender,
            commands::unblock_sender,
            commands::always_load_images,
            commands::undo,
            commands::outbox_status,
            commands::send_message,
            commands::suggest_contacts,
            commands::search_people,
            commands::people_access,
            commands::connect_people,
            commands::list_splits,
            commands::set_splits,
            commands::get_message_body_with_images,
            commands::list_attachments,
            commands::download_attachment,
            commands::open_attachment,
            commands::attachment_preview,
            commands::save_all_attachments,
            commands::message_web_link,
            commands::update_status,
            commands::privacy,
            commands::set_crash_reports,
            commands::dismiss_privacy_notice,
            commands::changelog_seen,
            commands::set_changelog_seen,
            commands::feedback_options,
            commands::health_issues,
            commands::export_diagnostics,
            commands::send_feedback,
            commands::report_error,
            commands::set_usage_data,
            commands::ui_events,
            commands::debug_flush_telemetry,
            commands::debug_crash,
            commands::check_for_updates,
            commands::install_update,
            commands::set_update_channel,
            commands::update_preferences,
            commands::cancel_update,
            chat::open_chat,
            chat::chat_accounts,
            chat::chat_connect,
            chat::chat_start,
            chat::chat_refresh,
            chat::chat_list_more,
            chat::chat_cached,
            chat::chat_sync,
            chat::chat_older,
            chat::chat_send,
            chat::chat_retry,
            chat::chat_discard,
            chat::chat_draft,
            chat::chat_edit,
            chat::chat_delete,
            chat::chat_react,
            chat::chat_mark,
            chat::chat_done,
            chat::chat_snooze,
            chat::live::chat_live,
            chat::live::chat_wanted,
            chat::live::chat_handed,
            chat::live::chat_mute,
            chat::chat_search,
            chat::chat_people,
            chat::chat_create,
            chat::chat_image,
            chat::chat_file,
            #[cfg(desktop)]
            agent::settings::agents,
            #[cfg(desktop)]
            agent::settings::set_agents,
            #[cfg(desktop)]
            agent::settings::tick_agents,
            #[cfg(desktop)]
            agent::settings::let_agents_change,
            #[cfg(desktop)]
            agent::settings::agent_steps,
            #[cfg(desktop)]
            agent::settings::undo_agent_step,
            #[cfg(desktop)]
            agent::requests::agent_requests,
            #[cfg(desktop)]
            agent::requests::agent_request,
            #[cfg(desktop)]
            agent::requests::approve_agent_request,
            #[cfg(desktop)]
            agent::requests::approve_agent_request_in_chat,
            #[cfg(desktop)]
            agent::requests::decline_agent_request,
            #[cfg(desktop)]
            agent::requests::take_over_agent_request,
            #[cfg(desktop)]
            chat::chat_linkable,
            #[cfg(desktop)]
            chat::bridge::chat_bridge,
            #[cfg(desktop)]
            chat::bridge::chat_bridge_pair,
            #[cfg(desktop)]
            chat::bridge::chat_bridge_cancel,
            #[cfg(desktop)]
            chat::bridge::chat_bridge_remove,
            #[cfg(desktop)]
            chat::bridge::chat_bridge_replace,
            #[cfg(desktop)]
            chat::bridge::chat_bridge_use,
            #[cfg(desktop)]
            chat::bridge::chat_bridge_older,
            #[cfg(desktop)]
            chat::bridge::chat_bridge_older_do,
            #[cfg(desktop)]
            chat::chat_link,
            #[cfg(desktop)]
            chat::chat_link_cancel,
            #[cfg(desktop)]
            chat::chat_unlink,
            chat::chat_now,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|_app, event| {
            if let tauri::RunEvent::Exit = event {
                #[cfg(desktop)]
                {
                    agent::quit();
                    chat::whatsapp::quit();
                }
                telemetry::shutdown();
                crash::flush();
            }
        });
}
