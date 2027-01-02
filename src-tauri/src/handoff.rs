//! What the desktop hands PeetMail from outside: an email link (`mailto:`, when PeetMail is
//! the default mail app) and a clicked notification. It waits here until the page asks
//! (`commands::take_pending`); the `handoff` event says there's something to ask for.
//! Android has its own way in (PeetPlugin.kt), with the same command at the end of it.

use std::sync::{Mutex, PoisonError};

use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::ActionPerformed;

use crate::notify::{Target, ACTION_JOIN};

const EVENT: &str = "handoff";

#[derive(Debug, Default, PartialEq)]
pub struct Handoff {
    /// Whole `mailto:` URLs, oldest first. Whoever made a link chose what's in it: never logged.
    pub mailto: Vec<String>,
    /// What a notification was about.
    pub open: Option<Target>,
}

static PENDING: Mutex<Handoff> = Mutex::new(Handoff { mailto: Vec::new(), open: None });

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
        with_pending(|p| p.mailto.push(url));
    }
}

/// PeetMail launched again while it runs: the window comes back, with the link if there is one.
/// Unless it was to start in the tray, where it already is or doesn't have to go.
pub fn launched_again(app: &AppHandle, args: &[String]) {
    started_with(args);
    if shows(args) {
        arrived(app);
    }
}

fn shows(args: &[String]) -> bool {
    mailto_arg(args).is_some() || !args.iter().any(|a| a == "--minimized")
}

/// A click on a notification: the window comes back, on the conversation or event it was
/// about (a summary of several has none). Join on a meeting's reminder goes straight to
/// the meeting, and a chat's notification to the chat window.
pub fn notification_action(app: &AppHandle, action: &ActionPerformed) {
    let target = target(action);
    match action.action_id() {
        "tap" => {}
        ACTION_JOIN => {
            let Some(Target::Event(account_id, id)) = &target else { return };
            match join_url(app, *account_id, id) {
                Ok(Some(url)) => match crate::commands::open_external(app.clone(), url) {
                    Ok(()) => return,
                    // The event has the link too, and shows what went wrong if it's tried again.
                    Err(e) => log::warn!("joining a meeting: {e}"),
                },
                // Changed since the reminder: show the event instead.
                Ok(None) => {}
                Err(e) => log::warn!("looking up a meeting to join: {e}"),
            }
        }
        _ => return,
    }
    if let Some(Target::Chat(account)) = target {
        crate::chat::live::want(app, account);
        let app = app.clone();
        // Off the event loop, like the tray menu's (lib.rs).
        tauri::async_runtime::spawn(async move {
            if let Err(e) = crate::show_chat_window(&app) {
                log::error!("chat window: {e}");
            }
        });
        return;
    }
    if let Some(target) = target {
        with_pending(|p| p.open = Some(target));
    }
    arrived(app);
}

/// What `notify::show` put in the notification.
fn target(action: &ActionPerformed) -> Option<Target> {
    let extra = action.notification()?.extra();
    if extra.get("chat").and_then(|v| v.as_bool()) == Some(true) {
        return Some(Target::Chat(extra.get("chatAccount").and_then(|v| v.as_str()).and_then(|a| a.parse().ok())));
    }
    let account_id = extra.get("accountId")?.as_i64()?;
    let id = |key: &str| extra.get(key).and_then(|v| v.as_str()).map(String::from);
    id("conversationId").map(|c| Target::Conversation(account_id, c)).or_else(|| id("eventId").map(|e| Target::Event(account_id, e)))
}

fn join_url(app: &AppHandle, account_id: i64, event_id: &str) -> crate::error::Result<Option<String>> {
    let state = app.state::<crate::state::AppState>();
    Ok(state.db.with(|c| crate::calendar::event_by_remote(c, account_id, event_id))?.and_then(|e| e.join_url))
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
    fn launched_again_to_wait_in_the_tray_the_window_stays_as_it_is() {
        assert!(shows(&args(&["peetmail"])));
        assert!(!shows(&args(&["peetmail", "--minimized"])));
        assert!(shows(&args(&["peetmail", "--minimized", "mailto:sam@x.com"])));
    }

    #[test]
    fn keeps_every_email_link_until_the_page_asks() {
        started_with(&args(&["peetmail", "mailto:a@x.com"]));
        started_with(&args(&["peetmail"]));
        started_with(&args(&["peetmail", "mailto:b@x.com"]));
        assert_eq!(take().mailto, ["mailto:a@x.com", "mailto:b@x.com"]);
        assert_eq!(take(), Handoff::default());
    }

    #[test]
    fn a_notification_says_which_conversation_or_event_it_was_about() {
        let tap = |extra: serde_json::Value| serde_json::from_value::<ActionPerformed>(json!({
            "actionId": "tap", "inputValue": null, "notification": { "id": 7, "title": "Priya", "extra": extra },
        })).unwrap();
        assert_eq!(target(&tap(json!({ "accountId": 2, "conversationId": "c1" }))), Some(Target::Conversation(2, "c1".into())));
        assert_eq!(target(&tap(json!({ "accountId": 2, "eventId": "e1" }))), Some(Target::Event(2, "e1".into())));
        assert_eq!(target(&tap(json!({ "chat": true }))), Some(Target::Chat(None)));
        assert_eq!(target(&tap(json!({}))), None, "a summary is about several");
        // And what notify.rs puts in one comes back as it was.
        for t in [Target::Conversation(2, "c1".into()), Target::Event(3, "e1".into()), Target::Chat(None), Target::Chat(Some(crate::chat::AccountId::teams(3)))] {
            let extra: serde_json::Map<_, _> = t.extra().into_iter().map(|(k, v)| (k.to_string(), v)).collect();
            assert_eq!(target(&tap(extra.into())), Some(t));
        }
    }
}
