//! The way in for `peetmail-cli`: a Unix socket, or a named pipe on Windows, that only this user
//! of this PC can open. One JSON object per line each way.
//!
//! Not a TCP port, which any page in a browser and any user of the PC can reach. No password
//! either: every program that runs as the user could read it.

use std::io::{Error, Result};
use std::path::Path;
use std::time::Duration;

use peetmail_cli::{Answer, Ask, Code, Failure, Outcome, Request, MAX_LINE, PROTOCOL};
use sha2::{Digest, Sha256};
use tauri::async_runtime;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::task::JoinSet;

use crate::context::Core;

/// Connections at once. The next one waits for one of them to end.
const MOST: usize = 32;
/// How long a connection may go without asking anything.
const IDLE: Duration = Duration::from_secs(60);
/// How long it may take to read its answer.
const SLOW: Duration = Duration::from_secs(20);

/// A socket that's open until this is dropped, which also ends its connections.
pub struct Open {
    listening: async_runtime::JoinHandle<()>,
    #[cfg(unix)]
    address: String,
}

impl Open {
    pub fn new(core: Core, address: &str) -> Result<Self> {
        // Making one takes a runtime, and PeetMail starts on a thread without.
        let runtime = async_runtime::handle();
        let _in = runtime.inner().enter();
        let listener = Listener::new(address)?;
        Ok(Self {
            listening: async_runtime::spawn(listen(listener, core)),
            #[cfg(unix)]
            address: address.into(),
        })
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        self.listening.abort();
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.address);
    }
}

async fn listen(mut listener: Listener, core: Core) {
    let mut connections = JoinSet::new();
    loop {
        while connections.try_join_next().is_some() {}
        if connections.len() >= MOST {
            connections.join_next().await;
        }
        match listener.next().await {
            Ok(stream) => {
                connections.spawn(serve(stream, core.clone()));
            }
            Err(e) => {
                log::warn!("agents: a connection failed: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

/// Answers one connection's requests, one after the other.
async fn serve(stream: impl AsyncRead + AsyncWrite + Unpin, core: Core) {
    let mut stream = BufReader::new(stream);
    loop {
        let mut line = Vec::new();
        let mut most = (&mut stream).take(MAX_LINE as u64 + 1);
        match tokio::time::timeout(IDLE, most.read_until(b'\n', &mut line)).await {
            Ok(Ok(n)) if n > 0 => {}
            _ => return,
        }
        let outcome = if line.len() > MAX_LINE { Err(Failure::new(Code::Usage, "That's too long.")) } else { answer(&core, &line).await };
        let too_long = line.len() > MAX_LINE;
        let answer = Answer { protocol: PROTOCOL, outcome: outcome.map_or_else(Outcome::Error, Outcome::Answer) };
        let Ok(mut out) = serde_json::to_vec(&answer) else { return };
        out.push(b'\n');
        let sent = tokio::time::timeout(SLOW, async {
            stream.write_all(&out).await?;
            stream.flush().await
        });
        if !matches!(sent.await, Ok(Ok(()))) || too_long {
            return;
        }
    }
}

async fn answer(core: &Core, line: &[u8]) -> super::Answered {
    // Without what was sent, in case it ends up in a log.
    let usage = |_| Failure::new(Code::Usage, "PeetMail doesn't understand that request.");
    let ask: Ask = serde_json::from_slice(line).map_err(usage)?;
    if ask.protocol != PROTOCOL {
        // They're updated together, so one of them is still running from before.
        let message = if ask.protocol > PROTOCOL { "PeetMail was updated. Restart it." } else { "This peetmail-cli is older than PeetMail. Use the one that came with it." };
        return Err(Failure::new(Code::Version, message));
    }
    let request: Request = serde_json::from_value(ask.request).map_err(usage)?;
    super::answer(core, &request).await
}

/// Each data folder's own, so that dev builds, worktrees and tests don't meet.
fn name(data: &Path) -> String {
    let path = data.canonicalize().unwrap_or_else(|_| data.into());
    Sha256::digest(path.as_os_str().as_encoded_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

#[cfg(unix)]
struct Listener(tokio::net::UnixListener);

/// In the user's runtime folder, or the data folder if there's none.
#[cfg(unix)]
pub fn address(data: &Path) -> String {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).filter(|p| p.is_absolute());
    runtime.map_or_else(|| data.join("agents.sock"), |r| r.join("peetmail").join(format!("{}.sock", name(data)))).to_string_lossy().into()
}

#[cfg(unix)]
impl Listener {
    fn new(address: &str) -> Result<Self> {
        use std::io::ErrorKind;
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        let path = Path::new(address);
        if let Some(folder) = path.parent() {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
            let about = std::fs::metadata(folder)?;
            if about.uid() != me() || about.mode() & 0o077 != 0 {
                return Err(Error::new(ErrorKind::PermissionDenied, "others can get at the folder for the socket"));
            }
        }
        // Left behind by a PeetMail that ended badly, unless somebody answers.
        if std::os::unix::net::UnixStream::connect(path).is_ok() {
            return Err(Error::new(ErrorKind::AddrInUse, "another PeetMail is using this data folder"));
        }
        let _ = std::fs::remove_file(path);
        let listener = tokio::net::UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(Self(listener))
    }

    async fn next(&mut self) -> Result<tokio::net::UnixStream> {
        let (stream, _) = self.0.accept().await?;
        // The folder keeps others out. This does too, should that ever go wrong.
        if stream.peer_cred()?.uid() != me() {
            return Err(Error::new(std::io::ErrorKind::PermissionDenied, "it came from another user"));
        }
        Ok(stream)
    }
}

#[cfg(unix)]
fn me() -> u32 {
    // SAFETY: it only returns a number.
    unsafe { libc::geteuid() }
}

#[cfg(windows)]
struct Listener {
    address: String,
    /// The one the next connection gets. There always has to be one, or the pipe is gone.
    waiting: Option<tokio::net::windows::named_pipe::NamedPipeServer>,
}

#[cfg(windows)]
pub fn address(data: &Path) -> String {
    format!(r"\\.\pipe\peetmail-{}", name(data))
}

#[cfg(windows)]
impl Listener {
    fn new(address: &str) -> Result<Self> {
        // Has to be the first of its name: another user can't have made it before us. Turned off and
        // on again, the one from before may need a moment to go.
        let since = std::time::Instant::now();
        loop {
            match pipe(address, true) {
                Err(_) if since.elapsed() < Duration::from_secs(1) => std::thread::sleep(Duration::from_millis(10)),
                made => return Ok(Self { address: address.into(), waiting: Some(made?) }),
            }
        }
    }

    async fn next(&mut self) -> Result<tokio::net::windows::named_pipe::NamedPipeServer> {
        if self.waiting.is_none() {
            self.waiting = Some(pipe(&self.address, false)?);
        }
        let connected = self.waiting.as_ref().expect("one was just made").connect().await;
        let stream = self.waiting.take().expect("still there");
        self.waiting = pipe(&self.address, false).inspect_err(|e| log::warn!("agents: making the next pipe: {e}")).ok();
        connected.map(|()| stream)
    }
}

/// A pipe for this user alone. By default others could read it, and other PCs reach it.
#[cfg(windows)]
fn pipe(address: &str, first: bool) -> Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    let rights: Vec<u16> = format!("D:P(A;;GA;;;{})", peetmail_cli::windows::my_sid()?).encode_utf16().chain([0]).collect();
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: `rights` ends in a NUL; the descriptor it allocates is freed below.
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(rights.as_ptr(), SDDL_REVISION_1, &mut descriptor, std::ptr::null_mut()) } == 0 {
        return Err(Error::last_os_error());
    }
    let mut attributes = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor, bInheritHandle: 0 };
    let mut options = tokio::net::windows::named_pipe::ServerOptions::new();
    options.first_pipe_instance(first).reject_remote_clients(true);
    // SAFETY: valid attributes, which the pipe has copied when this returns.
    let made = unsafe { options.create_with_security_attributes_raw(address, (&raw mut attributes).cast()) };
    // SAFETY: allocated above, and not used any more.
    unsafe { LocalFree(descriptor) };
    made
}
