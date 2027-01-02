//! Windows' `PATH` for this user, where PeetMail adds the folder with `peetmail-cli` in it. Also
//! used by `peetmail-cli --uninstall`, which PeetMail's uninstaller runs: NSIS can't hold a long
//! `PATH`, and would cut it off.

/// Windows doesn't care about case, and people add a `\` at the end.
fn same(a: &str, b: &str) -> bool {
    let plain = |s: &str| s.trim().trim_matches('"').trim_end_matches(['\\', '/']).to_lowercase();
    plain(a) == plain(b)
}

/// Its folders, as they're written. One in quotes can have a `;` in its name.
fn folders(path: &str) -> Vec<&str> {
    let mut quoted = false;
    path.split(|c| {
        quoted ^= c == '"';
        c == ';' && !quoted
    })
    .collect()
}

/// A quote that isn't closed: programs don't agree on what's in it, so it's left as it is.
pub fn is_odd(path: &str) -> bool {
    !path.matches('"').count().is_multiple_of(2)
}

pub fn has(path: &str, folder: &str) -> bool {
    folders(path).into_iter().any(|p| same(p, folder))
}

/// Whether it can be on `PATH` as it is. One with a `;` in its name is two to most programs.
pub fn fits(folder: &str) -> bool {
    !folder.contains([';', '%', '"'])
}

/// `PATH` with the folder at its end, or without it. None: that's how it is. Taking it out again
/// gives what was there, to the letter.
pub fn changed(path: &str, folder: &str, on: bool) -> Option<String> {
    if has(path, folder) == on {
        return None;
    }
    Some(if !on {
        folders(path).into_iter().filter(|p| !same(p, folder)).collect::<Vec<_>>().join(";")
    } else if path.is_empty() {
        folder.into()
    } else {
        format!("{path};{folder}")
    })
}

/// Where Windows keeps it, under the user's own settings.
#[cfg(windows)]
pub const KEY: &str = "Environment";

#[cfg(windows)]
mod registry {
    use std::io::{Error, Result};
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_EXPAND_SZ, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ};
    use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE};

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// As it's written, `%USERPROFILE%` and all, and the kind of value it is.
    pub fn read(key: &str) -> Result<(String, u32)> {
        let (key, name) = (wide(key), wide("Path"));
        let how = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
        let (mut kind, mut bytes) = (REG_EXPAND_SZ, 0);
        // SAFETY: NUL-terminated names, and places for the kind and the size that outlive the call.
        match unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), how, &mut kind, null_mut(), &mut bytes) } {
            ERROR_SUCCESS => {}
            // Nothing else means it's empty: writing it back would lose what's there.
            ERROR_FILE_NOT_FOUND => return Ok((String::new(), REG_EXPAND_SZ)),
            e => return Err(Error::from_raw_os_error(e as i32)),
        }
        // Room for a NUL it may add.
        let mut text = vec![0u16; bytes as usize / 2 + 1];
        bytes = (text.len() * 2) as u32;
        // SAFETY: as above, and the buffer is as long as it's said to be.
        let e = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), how, &mut kind, text.as_mut_ptr().cast(), &mut bytes) };
        if e != ERROR_SUCCESS {
            return Err(Error::from_raw_os_error(e as i32));
        }
        let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
        // Something after its end would be lost.
        if text[end..].iter().any(|c| *c != 0) {
            return Err(Error::other("PATH can't be read"));
        }
        let text = String::from_utf16(&text[..end]).map_err(|_| Error::other("PATH can't be read"))?;
        Ok((text, kind))
    }

    pub fn write(key: &str, path: &str, kind: u32) -> Result<()> {
        // The most a variable can hold.
        if path.encode_utf16().count() > 32_000 {
            return Err(Error::other("PATH is full"));
        }
        let (key, name, path) = (wide(key), wide("Path"), wide(path));
        // SAFETY: NUL-terminated strings, and the value's size in bytes.
        let e = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), kind, path.as_ptr().cast(), (path.len() * 2) as u32) };
        if e != ERROR_SUCCESS {
            return Err(Error::from_raw_os_error(e as i32));
        }
        Ok(())
    }

    /// New terminals hear of it. Ones that are open don't.
    pub fn tell() {
        let what = wide("Environment");
        // SAFETY: a NUL-terminated string that outlives the call, which waits for the answers.
        unsafe { SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, what.as_ptr() as isize, SMTO_ABORTIFHUNG, 200, null::<usize>().cast_mut()) };
    }
}

#[cfg(windows)]
pub fn is_set(key: &str, folder: &str) -> std::io::Result<bool> {
    Ok(has(&registry::read(key)?.0, folder))
}

/// Adds the folder, or takes it out. Whether anything had to change.
#[cfg(windows)]
pub fn set(key: &str, folder: &str, on: bool) -> std::io::Result<bool> {
    if on && !fits(folder) {
        return Err(std::io::Error::other("PeetMail's folder has a name that can't be on PATH"));
    }
    let (path, kind) = registry::read(key)?;
    if is_odd(&path) {
        return Err(std::io::Error::other("PATH has a quote that isn't closed"));
    }
    let Some(new) = changed(&path, folder, on) else { return Ok(false) };
    registry::write(key, &new, kind)?;
    if key == KEY {
        registry::tell();
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BIN: &str = r"C:\Users\Ana\AppData\Local\PeetMail\peetmail-cli";

    #[test]
    fn the_folder_is_added_once_and_taken_out_without_touching_the_rest() {
        let path = r"%USERPROFILE%\bin;C:\Tools;;D:\x y";
        let with = changed(path, BIN, true).unwrap();
        assert_eq!(with, format!("{path};{BIN}"));
        assert_eq!(changed(&with, BIN, true), None);
        assert_eq!(changed(&with, BIN, false).unwrap(), path);
        assert_eq!(changed(path, BIN, false), None);
        assert_eq!(changed("", BIN, true).unwrap(), BIN);
        for path in ["", r"C:\Tools;", r"C:\Tools;;", ";", r#""D:\a;b";C:\Tools"#] {
            assert_eq!(changed(&changed(path, BIN, true).unwrap(), BIN, false).unwrap(), path);
        }
        // Another folder that starts with the same letters, in quotes.
        let path = format!(r#""{BIN};archive";C:\Tools"#);
        assert!(!has(&path, BIN) && !is_odd(&path) && is_odd(r#""C:\a;C:\b"#));
        assert_eq!(changed(&changed(&path, BIN, true).unwrap(), BIN, false).unwrap(), path);
        assert!(fits(BIN) && !fits(r"D:\Work;Apps\PeetMail") && !fits(r"D:\100%\PeetMail"));
        assert!(has(&format!("C:\\Tools;\"{}\\\"", BIN.to_uppercase()), BIN));
        assert!(!has(&format!(r"{BIN}2"), BIN));
    }

    #[test]
    #[cfg(windows)]
    fn it_is_written_as_it_was_found() {
        use windows_sys::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER, REG_SZ};
        let key = format!(r"Software\PeetMailTest{}", std::process::id());
        assert!(!is_set(&key, BIN).unwrap(), "nothing there is an empty one");
        registry::write(&key, r"%USERPROFILE%\é", REG_SZ).unwrap();
        assert!(set(&key, BIN, true).unwrap() && !set(&key, BIN, true).unwrap() && is_set(&key, BIN).unwrap());
        assert_eq!(registry::read(&key).unwrap(), (format!(r"%USERPROFILE%\é;{BIN}"), REG_SZ));
        assert!(set(&key, BIN, false).unwrap());
        assert_eq!(registry::read(&key).unwrap().0, r"%USERPROFILE%\é");
        let wide: Vec<u16> = key.encode_utf16().chain([0]).collect();
        // SAFETY: a NUL-terminated name of this test's own key.
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide.as_ptr()) };
    }
}
