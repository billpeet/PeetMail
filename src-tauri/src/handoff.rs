//! What the desktop hands PeetMail from outside: an email link (`mailto:`, when PeetMail is
//! the default mail app) and a clicked notification. It waits here until the page asks
//! (`commands::take_pending`); the `handoff` event says there's something to ask for.
//! Android has its own way in (PeetPlugin.kt), with the same command at the end of it.

use std::sync::{Mutex, PoisonError};

use tauri::{AppHandle, Emitter};
use tauri_plugin_notification::ActionPerformed;

const EVENT: &str = "handoff";

#[derive(Debug, Default, PartialEq)]
pub struct Handoff {
    /// The whole `mailto:` URL. Whoever made the link chose what's in it: never logged.
    pub mailto: Option<String>,
    /// The account and conversation a notification was about.
    pub open: Option<(i64, String)>,
}

static PENDING: Mutex<Handoff> = Mutex::new(Handoff { mailto: None, open: None });

fn with_pending<T>(f: impl FnOnce(&mut Handoff) -> T) -> T {
    f(&mut PENDING.lock().unwrap_or_else(PoisonError::into_inner))
}

/// What arrived since the last call.
pub fn take() -> Handoff {
    with_pending(std::mem::take)
}

/// The email link among a launch's arguments, if it was launched to open one.
fn mailto_arg(args: &[String]) -> Option<String> {
    args.iter().skip(1).find(|a| a.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("mailto:"))).cloned()
}

/// PeetMail's own launch: the page asks for the link once it's up.
pub fn started_with(args: &[String]) {
    if let Some(url) = mailto_arg(args) {
        with_pending(|p| p.mailto = Some(url));
    }
}

/// PeetMail launched again while it runs: the window comes back, with the link if there is one.
pub fn launched_again(app: &AppHandle, args: &[String]) {
    started_with(args);
    arrived(app);
}

/// A click on a notification: the window comes back, on the conversation it was about
/// (a summary of several messages has none).
pub fn notification_action(app: &AppHandle, action: &ActionPerformed) {
    if action.action_id() != "tap" {
        return;
    }
    if let Some(target) = target(action) {
        with_pending(|p| p.open = Some(target));
    }
    arrived(app);
}

/// The conversation `notify::show` put in the notification.
fn target(action: &ActionPerformed) -> Option<(i64, String)> {
    let extra = action.notification()?.extra();
    Some((extra.get("accountId")?.as_i64()?, extra.get("conversationId")?.as_str()?.to_string()))
}

fn arrived(app: &AppHandle) {
    crate::show_main_window(app);
    if let Err(e) = app.emit_to("main", EVENT, ()) {
        log::warn!("telling the page something arrived: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn finds_the_email_link_a_launch_was_for() {
        assert_eq!(mailto_arg(&args(&["peetmail", "mailto:sam@x.com"])).as_deref(), Some("mailto:sam@x.com"));
        assert_eq!(mailto_arg(&args(&["peetmail", "--minimized", "MAILTO:sam@x.com"])).as_deref(), Some("MAILTO:sam@x.com"));
        assert_eq!(mailto_arg(&args(&["peetmail", "--minimized"])), None);
        assert_eq!(mailto_arg(&args(&["peetmail", "https://x.com/mailto:a", "é"])), None);
        assert_eq!(mailto_arg(&args(&["mailto:exe-name"])), None, "the first argument is the program");
    }

    #[test]
    fn a_notification_says_which_conversation_it_was_about() {
        let tap = |extra| serde_json::from_value::<ActionPerformed>(json!({
            "actionId": "tap", "inputValue": null, "notification": { "id": 7, "title": "Priya", "extra": extra },
        })).unwrap();
        assert_eq!(target(&tap(json!({ "accountId": 2, "conversationId": "c1" }))), Some((2, "c1".into())));
        assert_eq!(target(&tap(json!({}))), None, "a summary is about several");
    }
}
