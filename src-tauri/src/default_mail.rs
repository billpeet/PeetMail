//! Being the desktop's default mail app: the one an email link opens. The installer
//! (Windows: installer/hooks.nsh) or the launcher (Linux: integration.rs) says PeetMail can
//! open them; this asks whether it's the one that does, and helps make it so.

use tauri::{AppHandle, State};

use crate::db;
use crate::error::Result;
use crate::state::AppState;

/// Tests keep the choice in settings, away from the real desktop's (PEETMAIL_FAKE_DEFAULT_MAIL=1).
fn fake() -> bool {
    crate::testenv::flag("PEETMAIL_FAKE_DEFAULT_MAIL")
}

/// Dev and test builds aren't what the desktop would open.
#[cfg(desktop)]
fn installed_build() -> bool {
    !tauri::is_dev() && crate::testenv::get("PEETMAIL_DATA_DIR").is_none()
}

/// Whether email links open in PeetMail; None where it can't be (not installed, or Android).
#[tauri::command]
pub fn default_mail_app(app: AppHandle, state: State<'_, AppState>) -> Result<Option<bool>> {
    if fake() {
        return Ok(Some(state.db.with(|c| db::get_setting(c, "fake_default_mail"))?.as_deref() == Some("1")));
    }
    #[cfg(windows)]
    {
        let _ = app;
        Ok((installed_build() && windows::registered()).then(windows::is_default))
    }
    #[cfg(target_os = "linux")]
    {
        Ok(if installed_build() { crate::integration::default_mail(&app) } else { None })
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = app;
        Ok(None)
    }
}

/// Linux: makes PeetMail the default. Windows lets only the user do that, so it opens the
/// page of Windows' settings where they can.
#[tauri::command]
pub fn make_default_mail_app(app: AppHandle, state: State<'_, AppState>) -> Result<()> {
    if fake() {
        return state.db.with(|c| db::set_setting(c, "fake_default_mail", "1"));
    }
    #[cfg(windows)]
    {
        use tauri_plugin_opener::OpenerExt;
        app.opener()
            .open_url("ms-settings:defaultapps?registeredAppUser=PeetMail", None::<&str>)
            .map_err(|e| crate::error::AppError::Other(format!("couldn't open Windows' settings: {e}")))
    }
    #[cfg(target_os = "linux")]
    {
        crate::integration::make_default_mail(&app)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = app;
        Ok(())
    }
}

#[cfg(windows)]
mod windows {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    use windows_sys::Win32::UI::Shell::{ASSOCF_IS_PROTOCOL, ASSOCSTR_PROGID, AssocQueryStringW};

    /// What installer/hooks.nsh calls PeetMail's email links.
    const PROG_ID: &str = "PeetMail.Url.mailto";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// The installer told Windows about PeetMail (a copied exe hasn't).
    pub fn registered() -> bool {
        let (key, value) = (wide("Software\\RegisteredApplications"), wide("PeetMail"));
        // SAFETY: NUL-terminated wide strings; no output buffers, only whether it's there.
        unsafe {
            RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) == 0
        }
    }

    pub fn is_default() -> bool {
        let scheme = wide("mailto");
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        // SAFETY: a NUL-terminated scheme, and `buf` holds `len` characters.
        let hr = unsafe { AssocQueryStringW(ASSOCF_IS_PROTOCOL, ASSOCSTR_PROGID, scheme.as_ptr(), std::ptr::null(), buf.as_mut_ptr(), &mut len) };
        hr == 0 && String::from_utf16_lossy(&buf[..(len as usize).saturating_sub(1).min(buf.len())]) == PROG_ID
    }
}
