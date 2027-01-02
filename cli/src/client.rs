//! Finds PeetMail on this PC, starts it if it isn't running, and asks it something.

use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Answer, Ask, Code, Failure, Outcome, Request, PROTOCOL};

/// Names PeetMail's data folder (tauri.conf.json `identifier`).
const IDENTIFIER: &str = "com.peetsoftware.peetmail";
/// In the data folder: where PeetMail is (`Left`).
const FILE: &str = "agents.json";

/// How long PeetMail gets to come up.
const START: Duration = Duration::from_secs(30);
/// How long it gets to answer. Agents' shells give up on a command after two minutes.
const PATIENCE: Duration = Duration::from_secs(80);
/// On top of how long it lets an agent wait for the user.
const AFTER_WAIT: Duration = Duration::from_secs(10);

/// What PeetMail leaves in its data folder for `peetmail-cli`. It stays there when PeetMail quits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Left {
    /// Agent access is on.
    pub on: bool,
    /// The socket, or the pipe.
    pub address: String,
    /// The program that starts PeetMail. None: a build that doesn't start by itself.
    pub program: Option<PathBuf>,
}

impl Left {
    /// None: PeetMail never had agent access on.
    pub fn read(data: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(data.join(FILE)).ok()?).ok()
    }

    pub fn write(&self, data: &Path) -> io::Result<()> {
        // Never half of it: `peetmail-cli` can look at any time.
        let new = data.join(format!("{FILE}.new"));
        std::fs::write(&new, serde_json::to_vec(self)?)?;
        std::fs::rename(new, data.join(FILE))
    }
}

/// Where the installed PeetMail keeps its data (datadir.rs, which a test there compares).
pub fn default_data_dir() -> Option<PathBuf> {
    let set = |name| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let base = if cfg!(windows) { set("APPDATA") } else { set("XDG_DATA_HOME").or_else(|| Some(set("HOME")?.join(".local/share"))) };
    Some(base?.join(IDENTIFIER))
}

/// Asks the PeetMail with this data folder.
pub fn ask(data: &Path, request: &Request) -> Result<Value, Failure> {
    let stream = connect(data)?;
    let line = serde_json::to_string(&Ask { protocol: PROTOCOL, request: serde_json::to_value(request).map_err(failed)? }).map_err(failed)?;
    // On a thread of its own: a pipe on Windows can't be read with a time limit.
    let (done, answer) = mpsc::channel();
    std::thread::spawn(move || done.send(exchange(stream, &line)));
    let line = match answer.recv_timeout(if request.waits() { crate::WAIT + AFTER_WAIT } else { PATIENCE }) {
        Ok(Ok(line)) if !line.is_empty() => line,
        // It hung up: agent access was turned off, or PeetMail quit.
        Ok(Ok(_)) => return Err(if Left::read(data).is_some_and(|l| l.on) { Failure::new(Code::NotRunning, "PeetMail stopped before it answered.") } else { off(data) }),
        Ok(Err(e)) => return Err(failed(e)),
        Err(_) => return Err(Failure::new(Code::NotRunning, "PeetMail didn't answer in time. Its server may be slow, so try again later.")),
    };
    let answer: Answer = serde_json::from_str(&line).map_err(|_| version())?;
    match answer.outcome {
        Outcome::Error(e) => Err(e),
        Outcome::Answer(_) if answer.protocol != PROTOCOL => Err(version()),
        Outcome::Answer(v) => Ok(v),
    }
}

fn failed(e: impl std::fmt::Display) -> Failure {
    Failure::new(Code::Failed, format!("Talking to PeetMail failed: {e}"))
}

fn version() -> Failure {
    Failure::new(Code::Version, "peetmail-cli and PeetMail are of different versions. Restart PeetMail.")
}

fn off(data: &Path) -> Failure {
    Failure::new(Code::Off, format!("Agents may not use PeetMail. It's off under Settings → Agents, or this isn't its data folder: {}", data.display()))
}

fn exchange(mut stream: Stream, line: &str) -> io::Result<String> {
    stream.write_all(format!("{line}\n").as_bytes())?;
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer)?;
    Ok(answer)
}

/// Connects to PeetMail, and starts it first if it isn't running.
fn connect(data: &Path) -> Result<Stream, Failure> {
    // Two agents can find it closed at the same moment. One starts it and keeps this locked until
    // it's up (or the one that did has gone), and the other waits with it.
    let mut lock = None;
    let (mut mine, mut started) = (false, false);
    let mut waiting: Option<Instant> = None;
    loop {
        // Each time: starting, it may say something else than before.
        let left = Left::read(data).filter(|l| l.on).ok_or_else(|| off(data))?;
        match open(&left.address) {
            Ok(stream) => return Ok(stream),
            Err(e) if !matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => return Err(failed(e)),
            Err(_) => {}
        }
        let since = *waiting.get_or_insert_with(Instant::now);
        let starting = lock.get_or_insert_with(|| std::fs::File::create(data.join("agents.lock")));
        if !mine && starting.as_ref().is_ok_and(|f| f.try_lock().is_ok()) {
            // Somebody may have started it since it was last looked for: once more, then.
            mine = true;
            continue;
        }
        if !started && (mine || starting.is_err()) {
            let program = left.program.ok_or_else(|| Failure::new(Code::NotRunning, "PeetMail isn't running. Start it, then ask again."))?;
            start(&program, data).map_err(|e| Failure::new(Code::NotRunning, format!("PeetMail isn't running, and starting it failed: {e}")))?;
            started = true;
        } else if since.elapsed() > START {
            return Err(Failure::new(Code::NotRunning, "PeetMail was started, but doesn't answer. Have a look at it."));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Starts PeetMail in the tray. It stays when the agent's shell goes.
fn start(program: &Path, data: &Path) -> io::Result<()> {
    let mut command = Command::new(program);
    command.arg("--minimized").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // Only debug builds look at this. Without it, one of those would start on the user's own data.
    command.env("PEETMAIL_DATA_DIR", data);
    // Not in the agent's folder, which couldn't be deleted on Windows for as long as PeetMail runs.
    command.current_dir(data);
    detached(command)
}

#[cfg(unix)]
type Stream = std::os::unix::net::UnixStream;

#[cfg(unix)]
fn open(address: &str) -> io::Result<Stream> {
    Stream::connect(address)
}

#[cfg(unix)]
fn detached(mut command: Command) -> io::Result<()> {
    use std::os::unix::process::CommandExt;
    // SAFETY: both are safe to call between fork and exec.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            // Nor anything the agent's shell has open, which could be waiting for it to close.
            for open in 3..1024 {
                libc::fcntl(open, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            Ok(())
        });
    }
    command.spawn().map(drop)
}

#[cfg(windows)]
type Stream = std::fs::File;

#[cfg(windows)]
fn open(address: &str) -> io::Result<Stream> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;
    use windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
    let tries = Instant::now();
    let pipe = loop {
        // Whoever is behind it may see who we are, and not act as us.
        match std::fs::OpenOptions::new().read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION).open(address) {
            // Somebody else was quicker. The next one is on its way.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && tries.elapsed() < Duration::from_secs(10) => std::thread::sleep(Duration::from_millis(10)),
            opened => break opened?,
        }
    };
    if crate::windows::server_sid(&pipe)? != crate::windows::my_sid()? {
        return Err(io::Error::other("another user of this PC is posing as PeetMail"));
    }
    Ok(pipe)
}

#[cfg(windows)]
fn detached(mut command: Command) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    use windows_sys::Win32::System::Threading::{CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};
    // PeetMail would keep the agent's pipes open, and the agent wait for them to close.
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: one of this process's own handles, or an invalid one, which it turns down.
        unsafe { SetHandleInformation(GetStdHandle(which), HANDLE_FLAG_INHERIT, 0) };
    }
    let alone = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    // Out of the job the agent's shell is in, which can end with it. Not every job lets go.
    command.creation_flags(alone | CREATE_BREAKAWAY_FROM_JOB).spawn().or_else(|_| command.creation_flags(alone).spawn()).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("peetmail-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn code(data: &Path) -> Code {
        ask(data, &Request::Accounts).unwrap_err().code
    }

    #[test]
    fn it_is_off_unless_peetmail_says_otherwise() {
        let data = folder("off");
        assert_eq!(code(&data), Code::Off);
        let mut left = Left { on: false, address: data.join("s").display().to_string(), program: None };
        left.write(&data).unwrap();
        assert_eq!(code(&data), Code::Off);
        left.on = true;
        left.address = if cfg!(windows) { r"\\.\pipe\peetmail-nobody-has-this".into() } else { left.address };
        left.write(&data).unwrap();
        assert_eq!(Left::read(&data), Some(left.clone()));
        assert_eq!(code(&data), Code::NotRunning, "it's on, but not running, and can't be started from here");
        left.program = Some(data.join("no-such-program"));
        left.write(&data).unwrap();
        assert_eq!(code(&data), Code::NotRunning);
        let _ = std::fs::remove_dir_all(data);
    }

    /// A stand-in for PeetMail that notes how it was started, and says it's off so that
    /// nobody waits for it.
    #[test]
    #[cfg(unix)]
    fn peetmail_is_started_in_the_tray_on_the_same_data_and_outlives_the_shell() {
        use std::os::unix::fs::PermissionsExt;
        let data = folder("start");
        let program = data.join("peetmail");
        let noted = data.join("noted");
        let script = format!("#!/bin/sh\necho \"$* $PEETMAIL_DATA_DIR $$ $(ps -o sid= -p $$) $(pwd) $([ -e /dev/fd/77 ] && echo open || echo closed)\" > {0}.new\nmv {0}.new {0}\necho '{{\"on\":false,\"address\":\"\"}}' > {1}\n", noted.display(), data.join(FILE).display());
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        Left { on: true, address: data.join("s").display().to_string(), program: Some(program) }.write(&data).unwrap();
        // As a shell can have something open that its programs get.
        // SAFETY: nobody else here has a 77.
        unsafe { libc::dup2(1, 77) };
        assert_eq!(code(&data), Code::Off);
        unsafe { libc::close(77) };
        let noted = std::fs::read_to_string(noted).unwrap();
        let [flag, folder, pid, session, place, other] = noted.split_whitespace().collect::<Vec<_>>()[..] else { panic!("{noted}") };
        assert_eq!((flag, folder), ("--minimized", data.to_str().unwrap()));
        assert_eq!(pid, session, "it leads a session of its own");
        assert_eq!((place, other), (data.to_str().unwrap(), "closed"));
        let _ = std::fs::remove_dir_all(data);
    }

    #[test]
    #[cfg(unix)]
    fn two_that_find_it_closed_start_it_once() {
        use std::os::unix::fs::PermissionsExt;
        let data = folder("twice");
        let (program, noted) = (data.join("peetmail"), data.join("noted"));
        // Takes a moment to say something.
        let script = format!("#!/bin/sh\necho started >> {}\nsleep 0.5\necho '{{\"on\":false,\"address\":\"\"}}' > {}\n", noted.display(), data.join(FILE).display());
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        Left { on: true, address: data.join("s").display().to_string(), program: Some(program) }.write(&data).unwrap();
        std::thread::scope(|s| (0..8).for_each(|_| drop(s.spawn(|| assert_eq!(code(&data), Code::Off)))));
        assert_eq!(std::fs::read_to_string(noted).unwrap(), "started\n");
        let _ = std::fs::remove_dir_all(data);
    }
}
