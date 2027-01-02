//! PeetMail's chat bridge (docs/CHAT-BRIDGE.md): the one linked device, on Signal and
//! on WhatsApp, for all of a person's PCs. It stores what arrives on their sync server, encrypted to a key only the PCs
//! have, and does what they ask for.

mod account;
mod bridge;
mod disk;
mod helper;
mod log;
mod server;
mod service;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

/// Docker starts it again at once, and nothing gets better that quickly.
const PAUSE: Duration = Duration::from_secs(20);

fn config() -> Result<bridge::Config, String> {
    let get = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let server = get("SERVER").ok_or("SERVER isn't set: where the sync server's BRIDGE_PORT is, such as http://peetmail-sync:3001.")?;
    if !server.starts_with("http://") {
        return Err("SERVER has to start with http://. The bridge only connects over a private network.".into());
    }
    let code = get("PAIRING_CODE").map(|c| c.trim().parse().map_err(|_| "PAIRING_CODE isn't a code from PeetMail. Copy all of it.")).transpose()?;
    Ok(bridge::Config { server, code, dir: PathBuf::from(get("DATA_DIR").unwrap_or_else(|| "/data".into())), signal: get("HELPER").unwrap_or_else(|| "peetmail-signal".into()), whatsapp: get("WHATSAPP_HELPER").unwrap_or_else(|| "peetmail-whatsapp".into()) })
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let config = match config() {
        Ok(c) => c,
        Err(e) => {
            log::say(e);
            return ExitCode::from(2);
        }
    };
    tokio::select! {
        why = bridge::run(config) => {
            log::say(why);
            if !cfg!(debug_assertions) {
                tokio::time::sleep(PAUSE).await;
            }
            ExitCode::FAILURE
        }
        // It may be stopped at any moment: there's nothing to finish.
        () = stopped() => ExitCode::SUCCESS,
    }
}

/// Docker's `stop`. The first process in a container has to listen for it.
#[cfg(unix)]
async fn stopped() {
    use tokio::signal::unix::{SignalKind, signal};
    match signal(SignalKind::terminate()) {
        Ok(mut s) => drop(s.recv().await),
        Err(_) => std::future::pending().await,
    }
}

#[cfg(not(unix))]
async fn stopped() {
    std::future::pending().await
}
