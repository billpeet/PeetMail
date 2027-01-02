//! Who a process runs as. A pipe's name can be taken by another user of the PC, so the two ends
//! make sure of each other.

use std::io::{Error, Result};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{LocalFree, HANDLE};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};

fn ok(result: i32) -> Result<()> {
    if result == 0 { Err(Error::last_os_error()) } else { Ok(()) }
}

/// The SID of this user, as text ("S-1-5-21-…").
pub fn my_sid() -> Result<String> {
    // SAFETY: the pseudo handle of this process is always valid and isn't closed.
    sid_of(unsafe { GetCurrentProcess() })
}

/// The SID of whoever serves the pipe this is the client's end of.
pub fn server_sid(pipe: &impl AsRawHandle) -> Result<String> {
    let mut pid = 0;
    // SAFETY: `pipe` is open for the call, and `pid` outlives it.
    ok(unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) })?;
    // SAFETY: plain values.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(Error::last_os_error());
    }
    // SAFETY: just opened, and nobody else's.
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    sid_of(process.as_raw_handle())
}

fn sid_of(process: HANDLE) -> Result<String> {
    let mut token = null_mut();
    // SAFETY: `process` is open, and `token` outlives the call.
    ok(unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) })?;
    // SAFETY: just opened, and nobody else's.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    // A TOKEN_USER and the SID it points to, which is at most 68 bytes. u64s, for its alignment.
    let mut buffer = [0u64; 32];
    let mut length = 0;
    // SAFETY: the buffer is as long as it's said to be.
    ok(unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, buffer.as_mut_ptr().cast(), size_of_val(&buffer) as u32, &mut length) })?;
    // SAFETY: that filled in a TOKEN_USER, whose SID is in the same buffer.
    let sid = unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut text = null_mut();
    // SAFETY: a valid SID; the text it allocates is freed below.
    ok(unsafe { ConvertSidToStringSidW(sid, &mut text) })?;
    // SAFETY: a NUL-terminated string, until it's freed.
    let name = unsafe {
        let length = (0..).take_while(|&i| *text.add(i) != 0).count();
        let name = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
        LocalFree(text.cast());
        name
    };
    Ok(name)
}
