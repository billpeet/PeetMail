//! What the services that go through a bridge each do their own way. Everything else about them is
//! the same.

use serde_json::{json, Value};
use tauri::AppHandle;

use super::db::{About, From, Named};
use crate::chat::kept::Linked;
use crate::chat::provider::{AccountId, Provider};
use crate::chat::{signal, whatsapp};
use crate::error::{AppError, Result};
use crate::state::AppState;

pub const ALL: [Provider; 2] = [Provider::Signal, Provider::WhatsApp];

/// Its name in the store, and in a log.
pub fn name(p: Provider) -> &'static str {
    if p == Provider::WhatsApp { whatsapp::SERVICE } else { signal::SERVICE }
}

/// As people know it.
pub fn title(p: Provider) -> &'static str {
    if p == Provider::WhatsApp { "WhatsApp" } else { "Signal" }
}

pub fn named(service: &str) -> Option<Provider> {
    ALL.into_iter().find(|p| name(*p) == service)
}

/// The service of an account, by what that's called in the store.
pub fn of(acct: &str) -> Provider {
    named(acct.split(':').next().unwrap_or_default()).unwrap_or(Provider::Signal)
}

pub fn id(a: &Linked) -> AccountId {
    AccountId { provider: of(&a.acct), id: a.id }
}

pub fn connect(app: &AppHandle, a: AccountId) {
    if a.provider == Provider::WhatsApp { whatsapp::link::connect(app, a.id) } else { signal::link::connect(app, a.id) }
}

/// Ends its session, and leaves all else as it is.
pub fn leave(a: AccountId) {
    if a.provider == Provider::WhatsApp {
        whatsapp::link::session(a.id).iter().for_each(|s| s.end());
    } else {
        signal::link::session(a.id).iter().for_each(|s| s.leave());
    }
}

fn nowhere(a: AccountId) -> AppError {
    AppError::Other(format!("PeetMail isn't connected to {} at the moment, so messages may be waiting for this PC. Connect again first.", title(a.provider)))
}

/// Whether everything that's only for this PC is here.
pub fn ready(a: AccountId) -> Result<()> {
    if a.provider == Provider::WhatsApp {
        whatsapp::link::session(a.id).ok_or_else(|| nowhere(a))?.ready()
    } else {
        signal::link::session(a.id).ok_or_else(|| nowhere(a))?.ready()
    }
}

/// Takes this PC off the phone's list. An error leaves all as it was.
pub async fn let_go(a: AccountId) -> Result<()> {
    if a.provider == Provider::WhatsApp {
        whatsapp::link::session(a.id).ok_or_else(|| nowhere(a))?.let_go().await
    } else {
        signal::link::session(a.id).ok_or_else(|| nowhere(a))?.let_go().await
    }
}

/// Keeps whose account it is, from what the log says of when the phone was linked. False when that
/// isn't understood.
pub fn linked(state: &AppState, p: Provider, id: i64, v: &Value) -> Result<bool> {
    if p == Provider::WhatsApp {
        let Ok(me) = serde_json::from_value::<whatsapp::parse::Me>(v.clone()) else { return Ok(false) };
        state.chats.wa_linked(id, &me)?;
    } else {
        let (Some(aci), number) = (v["aci"].as_str(), v["number"].as_str().unwrap_or_default()) else { return Ok(false) };
        state.chats.sg_linked(id, aci, v["pni"].as_str(), number)?;
    }
    Ok(true)
}

/// What the bridge couldn't do, in words.
pub fn words(p: Provider, code: &str) -> String {
    if p == Provider::WhatsApp { whatsapp::link::words(code) } else { signal::wire::words(code).into() }
}

pub fn unlinkable(p: Provider, why: &str) -> &'static str {
    if p == Provider::WhatsApp { whatsapp::link::unlinkable(why) } else { signal::link::unlinkable(why) }
}

pub fn unlinked(p: Provider) -> &'static str {
    if p == Provider::WhatsApp { whatsapp::link::UNLINKED } else { signal::link::UNLINKED }
}

/// The service doesn't let the bridge in. `v`: how the bridge put it.
pub fn refused(p: Provider, v: &Value) -> String {
    if p == Provider::WhatsApp {
        whatsapp::link::refused(v["why"].as_str().unwrap_or_default(), v["until"].as_i64(), true)
    } else {
        "Signal refused your chat bridge. It may need updating: do that, then connect again.".into()
    }
}

/// What a session has to hear for it to know how it's going, out of what the bridge says of that.
/// `caught_up`: this PC has read all there is.
pub fn going(p: Provider, now: &[Value], caught_up: bool) -> Vec<Value> {
    let find = |kind: &str| now.iter().find(|v| v["type"] == kind).cloned();
    let mut all = vec![json!({ "type": "connected" })];
    // It's over when the last of it is here, and not when the bridge has written it.
    if caught_up {
        all.push(find("history").unwrap_or_else(|| json!({ "type": "history", "state": "done" })));
    }
    if p == Provider::WhatsApp {
        all.push(find("restricted").unwrap_or_else(|| json!({ "type": "restricted", "until": null })));
    }
    all
}

/// The message a record is about. None for what names it and holds none of it.
pub fn about(p: Provider, v: &Value) -> Option<About> {
    if p == Provider::WhatsApp { whatsapp::about(v) } else { super::db::about(v) }
}

/// And the one a stored picture goes with.
pub fn about_picture(p: Provider, chat: &str, message: &str) -> Option<About> {
    let of = if p == Provider::WhatsApp {
        Named::In { chat: chat.into(), from: From::Unsaid, id: message.into() }
    } else {
        let (from, at) = signal::parse::target(message)?;
        Named::By { from, at }
    };
    Some(About { of, itself: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_says_which_service_its_from() {
        assert_eq!((of("signal:x"), of("whatsapp:614")), (Provider::Signal, Provider::WhatsApp));
        assert_eq!((named("whatsapp"), named("teams")), (Some(Provider::WhatsApp), None));
    }

    #[test]
    fn a_session_hears_all_of_how_its_going() {
        let now = [json!({ "type": "connected" }), json!({ "type": "restricted", "until": 5 })];
        let types = |all: Vec<Value>| all.iter().map(|v| v["type"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(types(going(Provider::Signal, &now, true)), ["connected", "history"]);
        let all = going(Provider::WhatsApp, &now, false);
        assert_eq!((types(all.clone()), &all[1]["until"]), (vec!["connected".into(), "restricted".into()], &json!(5)));
        assert_eq!(going(Provider::WhatsApp, &[], true)[2]["until"], Value::Null, "not any more");
    }
}
