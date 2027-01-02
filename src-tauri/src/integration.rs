//! Per-user installation for the Linux AppImage. Never replace an existing
//! executable from a second download. Subsequent versions go through the updater.
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};
use gio::prelude::AppInfoExt;
use tauri_plugin_autostart::ManagerExt;
use tempfile::NamedTempFile;

use crate::datadir::IDENTIFIER;
use crate::error::{AppError, Result};

const MAILTO: &str = "x-scheme-handler/mailto";
const ICON: &[u8] = include_bytes!("../icons/128x128@2x.png");

struct Paths {
    image: PathBuf,
    launcher: PathBuf,
    icon: PathBuf,
}

impl Paths {
    fn new(home: &Path, data: &Path) -> Self {
        Self {
            image: home.join(".local/opt/peetmail/PeetMail.AppImage"),
            launcher: data.join("applications/com.peetsoftware.peetmail.desktop"),
            icon: data.join("icons/hicolor/256x256/apps/com.peetsoftware.peetmail.png"),
        }
    }

    fn entry(&self, login: bool) -> Result<String> {
        self.render_entry(login, &self.icon_fields()?, !login)
    }

    fn icon_fields(&self) -> Result<String> {
        // A new hicolor icon may not be in the shell's theme cache yet.
        let icon = self.icon.to_str().filter(|p| !p.contains(['\n', '\r', '\t']))
            .ok_or_else(|| AppError::Other("Invalid desktop icon path.".into()))?;
        let icon = icon.replace('\\', "\\\\");
        Ok(format!("{icon}\nStartupWMClass={IDENTIFIER}"))
    }

    /// The launchers earlier versions installed.
    fn old_entries(&self) -> Result<[String; 2]> {
        Ok([self.render_entry(false, IDENTIFIER, false)?, self.render_entry(false, &self.icon_fields()?, false)?])
    }

    /// `mailto`: it opens email links too, handed over as an argument (handoff.rs).
    fn render_entry(&self, login: bool, icon_fields: &str, mailto: bool) -> Result<String> {
        let path = self.image.to_str().filter(|p| !p.contains(['\n', '\r', '\t']))
            .ok_or_else(|| AppError::Other("This folder name can't be used in a desktop launcher.".into()))?;
        // Exec has two levels of escaping: argument quoting, then desktop string escaping.
        let quoted = path.replace('\\', "\\\\").replace('"', "\\\"").replace('$', "\\$").replace('`', "\\`")
            .replace('\\', "\\\\").replace('%', "%%");
        let args = if login { " --minimized" } else if mailto { " %u" } else { "" };
        let types = if mailto { format!("MimeType={MAILTO};\n") } else { String::new() };
        Ok(format!("[Desktop Entry]\nType=Application\nName=PeetMail\nComment=Mail and calendar\nExec=\"{quoted}\"{args}\nIcon={icon_fields}\nTerminal=false\nCategories=Office;Email;Calendar;\n{types}"))
    }

    fn upgrade_launcher(&self) -> Result<()> {
        // Only replace the exact file written by an older version.
        if self.launcher.is_symlink() || !self.old_entries()?.contains(&fs::read_to_string(&self.launcher)?) {
            return Ok(());
        }
        let mut temp = staging(&self.launcher)?;
        temp.write_all(self.entry(false)?.as_bytes())?;
        temp.as_file().set_permissions(fs::Permissions::from_mode(0o644))?;
        temp.persist(&self.launcher).map_err(|e| e.error)?;
        Ok(())
    }

    fn status(&self, source: &Path) -> &'static str {
        if self.image == source {
            "installed"
        } else if self.image.exists() {
            "elsewhere"
        } else {
            "portable"
        }
    }

    fn install(&self, source: &Path, login: Option<&Path>) -> Result<()> {
        let entry = self.entry(false)?;
        let mut input = File::open(source)?;
        let mut header = [0; 11];
        input.read_exact(&mut header)?;
        if !header.starts_with(b"\x7fELF") || &header[8..] != b"AI\x02" {
            return Err(AppError::Other("This file isn't a PeetMail AppImage.".into()));
        }
        let mut created = Vec::new();
        let result = (|| {
            let mut temp = staging(&self.image)?;
            temp.write_all(&header)?;
            std::io::copy(&mut input, &mut temp)?;
            temp.as_file().set_permissions(fs::Permissions::from_mode(0o755))?;
            commit(temp, &self.image)?;
            created.push(&self.image);
            for (path, bytes) in [(&self.icon, ICON), (&self.launcher, entry.as_bytes())] {
                let mut temp = staging(path)?;
                temp.write_all(bytes)?;
                temp.as_file().set_permissions(fs::Permissions::from_mode(0o644))?;
                commit(temp, path)?;
                created.push(path);
            }
            // Replace only an already enabled PeetMail login entry, last.
            if let Some(path) = login {
                let mut temp = staging(path)?;
                temp.write_all(self.entry(true)?.as_bytes())?;
                temp.persist(path).map_err(|e| e.error)?;
            }
            Ok(())
        })();
        if result.is_err() {
            for path in created.into_iter().rev() {
                let _ = fs::remove_file(path);
            }
        }
        result
    }

    fn remove(&self, source: &Path) -> Result<()> {
        if self.image != source || fs::read_to_string(&self.launcher)? != self.entry(false)? {
            return Err(AppError::Other("The launcher has changed. Remove the desktop files manually.".into()));
        }
        fs::remove_file(&self.image)?;
        fs::remove_file(&self.launcher)?;
        if fs::read(&self.icon).is_ok_and(|bytes| bytes == ICON) {
            fs::remove_file(&self.icon)?;
        }
        Ok(())
    }
}

// GTK uses the program name for the Wayland app ID and X11 resource name.
// Set it before GTK starts, without registering a second single-instance service.
pub fn prepare() {
    let Some(source) = std::env::var_os("APPIMAGE") else { return };
    let paths = Paths::new(&glib::home_dir(), &glib::user_data_dir());
    if paths.image != Path::new(&source) { return; }
    glib::set_prgname(Some(IDENTIFIER));
    if let Err(e) = paths.upgrade_launcher() {
        eprintln!("PeetMail: could not update the desktop launcher: {e}");
    }
}

fn staging(path: &Path) -> Result<NamedTempFile> {
    let dir = path.parent().expect("installation path has a parent");
    fs::create_dir_all(dir)?;
    Ok(NamedTempFile::new_in(dir)?)
}

fn commit(temp: NamedTempFile, path: &Path) -> Result<()> {
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(())
}

fn launcher_id() -> String {
    format!("{IDENTIFIER}.desktop")
}

/// Whether email links open in PeetMail. None unless this is the installed copy with its own
/// launcher: one that was edited might not pass the link on.
pub fn default_mail(app: &AppHandle) -> Option<bool> {
    let (paths, source) = locations(app)?;
    let ours = paths.image == source && fs::read_to_string(&paths.launcher).ok()? == paths.entry(false).ok()?;
    ours.then(is_default_mail)
}

fn is_default_mail() -> bool {
    gio::AppInfo::default_for_type(MAILTO, false).and_then(|a| a.id()).is_some_and(|id| id == launcher_id())
}

pub fn make_default_mail(app: &AppHandle) -> Result<()> {
    if default_mail(app).is_none() {
        return Err(AppError::Other("Install PeetMail first (Settings → Updates).".into()));
    }
    set_default_mail()
}

/// Saved in the desktop's mimeapps.list, which GNOME, KDE and xdg-open all read.
fn set_default_mail() -> Result<()> {
    let app = gio_unix::DesktopAppInfo::new(&launcher_id()).ok_or_else(|| AppError::Other("Your desktop doesn't list PeetMail yet. Try again in a moment.".into()))?;
    app.set_as_default_for_type(MAILTO).map_err(|e| AppError::Other(format!("Couldn't make PeetMail the default: {e}")))
}

fn locations(app: &AppHandle) -> Option<(Paths, PathBuf)> {
    if tauri::is_dev() || crate::testenv::get("PEETMAIL_DATA_DIR").is_some() { return None; }
    let source = PathBuf::from(app.env().appimage?);
    if !source.is_absolute() || !source.is_file() { return None; }
    Some((Paths::new(&app.path().home_dir().ok()?, &app.path().data_dir().ok()?), source))
}

pub fn status(app: &AppHandle) -> Option<&'static str> {
    locations(app).map(|(paths, source)| paths.status(&source))
}

pub fn change(app: &AppHandle, remove: bool) -> Result<()> {
    let (paths, source) = locations(app).ok_or_else(|| AppError::Other("Run PeetMail from its AppImage.".into()))?;
    let startup = app.autolaunch();
    let enabled = startup.is_enabled().map_err(|e| AppError::Other(e.to_string()))?;
    if remove {
        paths.remove(&source)?;
        crate::agent::program::take_away(&app.state::<crate::state::AppState>());
        if enabled { startup.disable().map_err(|e| AppError::Other(e.to_string()))?; }
        app.exit(0);
        return Ok(());
    }
    let login = app.path().home_dir().map_err(|e| AppError::Other(e.to_string()))?.join(".config/autostart")
        .join(format!("{}.desktop", app.package_info().name));
    paths.install(&source, enabled.then_some(login.as_path()))?;
    let mut env = app.env();
    env.appimage = Some(paths.image.into_os_string());
    env.args_os.truncate(1);
    crate::telemetry::shutdown();
    crate::crash::flush();
    app.cleanup_before_exit();
    tauri::process::restart(&env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_preserves_the_download_and_moves_login_to_the_managed_image() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("Someone $100% \"name\"");
        let paths = Paths::new(&home, &dir.path().join("xdg"));
        let source = dir.path().join("download");
        let login = dir.path().join("login.desktop");
        let bytes = b"\x7fELF1234AI\x02payload";
        fs::write(&source, bytes).unwrap();
        fs::write(&login, "old").unwrap();
        assert_eq!(paths.status(&source), "portable");
        paths.install(&source, Some(&login)).unwrap();
        assert_eq!(paths.status(&source), "elsewhere");
        assert_eq!(paths.status(&paths.image), "installed");
        assert_eq!(fs::read(&paths.image).unwrap(), bytes);
        assert_eq!(fs::metadata(&paths.image).unwrap().permissions().mode() & 0o777, 0o755);
        let started_at_login = fs::read_to_string(&login).unwrap();
        assert!(started_at_login.contains("PeetMail.AppImage\" --minimized\n"));
        assert!(!started_at_login.contains("MimeType"));
        let launcher = fs::read_to_string(&paths.launcher).unwrap();
        assert!(launcher.contains(r#"Someone \\$100%% \\"name\\""#));
        assert!(!launcher.contains("--minimized"));
        assert!(launcher.contains("PeetMail.AppImage\" %u\n"), "email links are passed on");
        assert!(launcher.contains("\nMimeType=x-scheme-handler/mailto;\n"));
        assert!(launcher.contains(&format!("\nIcon={}\n", paths.icon.display())));
        assert!(launcher.contains(&format!("\nStartupWMClass={IDENTIFIER}\n")));
        assert_eq!(paths.launcher.file_stem().unwrap(), IDENTIFIER);
        assert!(paths.remove(&source).is_err());
        paths.remove(&paths.image).unwrap();
        assert!(!paths.image.exists() && !paths.icon.exists() && !paths.launcher.exists());
        assert_eq!(fs::read(source).unwrap(), bytes);
    }

    #[test]
    fn installed_window_uses_the_launcher_id_before_gtk_starts() {
        // GLib caches home paths and the program name is process-wide.
        if std::env::var_os("PEETMAIL_ICON_TEST_CHILD").is_some() {
            prepare();
            assert_eq!(glib::prgname().as_deref(), Some(IDENTIFIER));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path(), &dir.path().join("xdg"));
        fs::create_dir_all(paths.launcher.parent().unwrap()).unwrap();
        fs::write(&paths.launcher, &paths.old_entries().unwrap()[0]).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "integration::tests::installed_window_uses_the_launcher_id_before_gtk_starts"])
            .env("PEETMAIL_ICON_TEST_CHILD", "1")
            .env("HOME", dir.path())
            .env("XDG_DATA_HOME", dir.path().join("xdg"))
            .env("APPIMAGE", &paths.image)
            .status().unwrap();
        assert!(status.success());
        assert_eq!(fs::read_to_string(&paths.launcher).unwrap(), paths.entry(false).unwrap());
    }

    #[test]
    fn upgrades_only_launchers_peetmail_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path(), &dir.path().join("data folder"));
        fs::create_dir_all(paths.launcher.parent().unwrap()).unwrap();
        for old in paths.old_entries().unwrap() {
            assert!(!old.contains("mailto"));
            fs::write(&paths.launcher, &old).unwrap();
            paths.upgrade_launcher().unwrap();
            assert_eq!(fs::read_to_string(&paths.launcher).unwrap(), paths.entry(false).unwrap());
        }
        let custom = paths.entry(false).unwrap() + "X-Custom=true\n";
        fs::write(&paths.launcher, &custom).unwrap();
        paths.upgrade_launcher().unwrap();
        assert_eq!(fs::read_to_string(&paths.launcher).unwrap(), custom);
    }

    #[test]
    fn becomes_the_default_mail_app() {
        // GLib reads the home folders once per process.
        if std::env::var_os("PEETMAIL_MAILTO_TEST_CHILD").is_some() {
            assert!(!is_default_mail());
            set_default_mail().unwrap();
            assert!(is_default_mail());
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (data, config) = (dir.path().join("data"), dir.path().join("config"));
        let paths = Paths::new(dir.path(), &data);
        for path in [&paths.launcher, &paths.image] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        // GIO skips a launcher whose program isn't there.
        fs::write(&paths.image, "").unwrap();
        fs::set_permissions(&paths.image, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(&paths.launcher, paths.entry(false).unwrap()).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "integration::tests::becomes_the_default_mail_app"])
            .env("PEETMAIL_MAILTO_TEST_CHILD", "1")
            .env("HOME", dir.path())
            .env("XDG_DATA_HOME", &data)
            .env("XDG_CONFIG_HOME", &config)
            .status().unwrap();
        assert!(status.success());
        assert!(fs::read_to_string(config.join("mimeapps.list")).unwrap().contains("x-scheme-handler/mailto=com.peetsoftware.peetmail.desktop"));
    }

    #[test]
    fn conflict_rolls_back_only_files_created_by_this_install() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path(), dir.path());
        let source = dir.path().join("download");
        fs::write(&source, "not an AppImage").unwrap();
        assert!(paths.install(&source, None).is_err());
        fs::write(&source, b"\x7fELF1234AI\x02payload").unwrap();
        fs::create_dir_all(paths.launcher.parent().unwrap()).unwrap();
        fs::write(&paths.launcher, "custom").unwrap();
        assert!(paths.install(&source, None).is_err());
        assert!(!paths.image.exists() && !paths.icon.exists());
        assert_eq!(fs::read_to_string(&paths.launcher).unwrap(), "custom");
        fs::write(&paths.image, "previous").unwrap();
        assert!(paths.install(&source, None).is_err());
        assert_eq!(fs::read_to_string(paths.image).unwrap(), "previous");
    }
}
