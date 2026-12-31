//! Shared mailboxes (Microsoft 365): `support@`, `sales@`, a colleague's mail you look after.
//!
//! One is an account (`accounts.shared_via`), so its mail syncs, threads, searches and files like
//! any other. It has no sign-in: it's opened with the tokens of the account that was given access
//! (`AppState::signer`), and Graph has it under `/users/<address>/` instead of `/me/`. The rest of
//! PeetMail asks for `/me/`, and `mailbox_url` puts that right in the one place all requests go
//! through (`mail::graph_call`), so nothing for a shared mailbox can end up in your own.
//!
//! Only its mail: its calendar needs another permission, and out-of-office replies, contacts and
//! chat are a person's. Graph can't list the mailboxes someone may open, so you type its address.
//!
//! Which ones you have is a setting each, `shared_mailbox:<address>`, that settings sync takes to
//! your other PCs (sync/accounts.rs offers them there).

use std::borrow::Cow;
use std::time::{Duration, Instant};

use reqwest::Method;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::context::Core;
use crate::db::{self, Account};
use crate::error::{AppError, Result};
use crate::graph;
use crate::mail::graph_call;
use crate::outbox;
use crate::state::AppState;

/// What the account you open it with has to allow. Users can consent to both themselves, unless
/// their organisation says otherwise; personal accounts don't have them.
pub const SCOPES: [&str; 2] = ["Mail.ReadWrite.Shared", "Mail.Send.Shared"];

pub const PREFIX: &str = "shared_mailbox:";

/// A shared mailbox as its setting has it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stored {
    /// The address of the account it's opened with.
    pub via: String,
    #[serde(default)]
    pub name: Option<String>,
    /// Notifications for its new mail. Off to start with: it's often everyone's and no one's.
    #[serde(default)]
    pub notify: bool,
}

pub fn key(address: &str) -> String {
    format!("{PREFIX}{}", address.to_lowercase())
}

pub fn stored(c: &Connection, address: &str) -> Result<Option<Stored>> {
    Ok(db::get_setting(c, &key(address))?.and_then(|v| serde_json::from_str(&v).ok()))
}

fn store(c: &Connection, address: &str, s: &Stored) -> Result<()> {
    db::set_setting(c, &key(address), &serde_json::to_string(s)?)
}

pub fn set_notify(c: &Connection, a: &Account, on: bool) -> Result<()> {
    if a.shared_via.is_none() {
        return Err(AppError::Other("that isn't a shared mailbox".into()));
    }
    let via = db::list_accounts(c)?.into_iter().find(|o| Some(o.id) == a.shared_via).map(|o| o.email).unwrap_or_default();
    let had = stored(c, &a.email)?.unwrap_or(Stored { via, name: a.display_name.clone(), notify: on });
    store(c, &a.email, &Stored { notify: on, ..had })
}

// ---------- its requests ----------

/// An address as a segment of a path. The @ stays, so logs and reports know it for an address
/// and leave it out (scrub.rs).
pub fn segment(address: &str) -> String {
    address
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"@.-_".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// `path` (from the API's root) in the mailbox of `address`: `/me/…` becomes `/users/<address>/…`.
fn in_mailbox<'a>(path: &'a str, address: &str) -> Cow<'a, str> {
    match path.strip_prefix("/me") {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '?']) => format!("/users/{}{rest}", segment(address)).into(),
        _ => path.into(),
    }
}

/// `url` as it should be asked for by this account: a shared mailbox's own, for one of those.
/// Takes full URLs and the short ones inside a `$batch`.
pub fn mailbox_url<'a>(state: &AppState, account_id: i64, url: &'a str) -> Result<Cow<'a, str>> {
    let Some(address) = state.db.with(|c| db::shared_address(c, account_id))? else { return Ok(url.into()) };
    let base = graph::base();
    let beta = base.replacen("/v1.0", "/beta", 1);
    for root in [base, beta.as_str()] {
        if let Some(path) = url.strip_prefix(root) {
            return Ok(format!("{root}{}", in_mailbox(path, &address)).into());
        }
    }
    Ok(in_mailbox(url, &address))
}

/// What to put in a message's `from`: a shared mailbox's address, nothing for your own accounts.
/// Graph works out by itself whether it goes as the mailbox or on its behalf, from what you were
/// given.
pub fn from(state: &AppState, account_id: i64) -> Result<Option<Value>> {
    let address = state.db.with(|c| db::shared_address(c, account_id))?;
    Ok(address.map(|a| json!({ "emailAddress": { "address": a } })))
}

/// A sync's failure, said so that it's clear what to do when the mailbox was taken away from you,
/// or `permitted` is false: the account that opens it was signed in to without the permission.
pub fn explain(e: AppError, permitted: bool) -> AppError {
    match e {
        AppError::Graph { status: 403, .. } if !permitted => {
            AppError::Other("PeetMail may no longer open shared mailboxes. Choose Reconnect for your account under Settings → Accounts to allow it again".into())
        }
        AppError::Graph { status: 403 | 404, .. } => {
            AppError::Other("you can't open this shared mailbox any more. Ask for access again, or remove it under Settings → Accounts".into())
        }
        e => e,
    }
}

// ---------- adding one ----------

/// An address as typed, or why it can't be one.
pub fn parse_address(typed: &str) -> Result<String> {
    let a = typed.trim().to_lowercase();
    let ok = a.split_once('@').is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.') && !domain.contains('@'))
        && !a.contains(|ch: char| ch.is_whitespace() || ch.is_control() || "/\\?#<>,;:\"()[]".contains(ch));
    if ok { Ok(a) } else { Err(AppError::Other("Type the mailbox's full address, such as support@example.com.".into())) }
}

/// Whether the account already allows it.
pub async fn allowed(state: &AppState, owner: i64) -> Result<bool> {
    let scopes = state.stored_scopes(owner).await?.unwrap_or_default();
    Ok(SCOPES.iter().all(|s| crate::auth::has_scope(&scopes, s)))
}

/// Whether any shared mailbox is opened with this account, which then needs `SCOPES`.
pub fn opened_with(c: &Connection, owner: i64) -> Result<bool> {
    Ok(db::list_accounts(c)?.iter().any(|a| a.shared_via == Some(owner)))
}

/// Whether a Microsoft sign-in may be that of an account that's signed out and opens shared
/// mailboxes. `address`: whose it is, if that's known.
pub fn needed_by_sign_in(c: &Connection, address: Option<&str>) -> Result<bool> {
    let address = address.map(str::trim).filter(|a| !a.is_empty());
    for a in db::list_accounts(c)?.iter().filter(|a| a.shared_via.is_none() && !a.signed_in && address.is_none_or(|w| w.eq_ignore_ascii_case(&a.email))) {
        if opened_with(c, a.id)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Opens the mailbox once, so a mistyped address or missing access shows now rather than as a
/// sync that keeps failing. Returns its name, if the directory will say.
pub async fn look(state: &AppState, owner: i64, address: &str) -> Result<Option<String>> {
    let mailbox = format!("{}/users/{}", graph::base(), segment(address));
    match graph_call(state, owner, Method::GET, &format!("{mailbox}/mailFolders/inbox?$select=id"), None, &[]).await {
        Ok(_) => {}
        Err(AppError::Graph { status: 403 | 404, .. }) => {
            return Err(AppError::Other(format!(
                "You can't open {address}. Check the address, and that you've been given Full Access to it. New access can take an hour to work."
            )));
        }
        Err(e) => return Err(e),
    }
    // Only its name: without it the address does.
    let found = graph_call(state, owner, Method::GET, &format!("{mailbox}?$select=displayName"), None, &[]).await;
    Ok(found.ok().and_then(|v| v["displayName"].as_str().map(str::trim).filter(|n| !n.is_empty()).map(String::from)))
}

/// Adds it to this PC, and to the list that syncs.
pub fn remember(c: &mut Connection, owner: &Account, address: &str, name: Option<&str>) -> Result<Account> {
    let had = stored(c, address)?;
    let name = name.map(String::from).or_else(|| had.as_ref().and_then(|s| s.name.clone()));
    let tx = c.transaction()?;
    let id = db::insert_shared_account(&tx, owner.id, address, name.as_deref())?;
    store(&tx, address, &Stored { via: owner.email.clone(), name, notify: had.is_some_and(|s| s.notify) })?;
    db::delete_setting(&tx, &crate::sync::accounts::dismissed_key(crate::sync::accounts::SHARED, address))?;
    tx.commit()?;
    db::list_accounts(c)?.into_iter().find(|a| a.id == id).ok_or_else(|| AppError::Other("the mailbox wasn't saved".into()))
}

// ---------- removing one ----------

/// How long to wait for the server to have put snoozed mail back.
const PUT_BACK_WAIT: Duration = Duration::from_secs(20);

/// Before a mailbox is taken off this PC (`account_id`: it, or the account it's opened with):
/// what you snoozed in it goes back to its inbox. It's in a hidden folder on the server, and with
/// the snooze gone nothing would bring it back, for anyone.
pub async fn put_back_snoozed(app: &Core, account_id: i64) -> Result<()> {
    let state = app.state();
    for id in state.db.with(|c| wake_all(c, account_id))? {
        let asked = Instant::now();
        while state.db.with(|c| outbox::triage_waiting(c, id))? {
            if state.sign_in_refused(id) {
                log::warn!("removing shared mailbox {id} with mail still to be moved: its account has to sign in again");
                break;
            }
            if asked.elapsed() > PUT_BACK_WAIT {
                return Err(AppError::Other("Mail you moved or snoozed in this shared mailbox hasn't been put in its place on the server yet. Try again once you're online.".into()));
            }
            outbox::kick(app.clone());
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    Ok(())
}

/// Ends the snoozes in the shared mailboxes that go with an account. Returns those mailboxes.
fn wake_all(c: &mut Connection, account_id: i64) -> Result<Vec<i64>> {
    let going: Vec<i64> = db::list_accounts(c)?.iter().filter(|a| a.shared_via.is_some() && (a.id == account_id || a.shared_via == Some(account_id))).map(|a| a.id).collect();
    for id in &going {
        let snoozed: Vec<String> = c.prepare("SELECT conversation_id FROM snoozes WHERE account_id = ?1")?.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        for conversation in snoozed {
            crate::actions::wake(c, Some((*id, &conversation)))?;
        }
    }
    Ok(going)
}

/// The split that gives a mailbox a tab of its own.
pub fn split_query(address: &str) -> String {
    format!("account:{}", address.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;

    fn state() -> (AppState, i64, i64) {
        let state = AppState::new(Db::open_in_memory().unwrap());
        let (own, shared) = state
            .db
            .with(|c| {
                let own = db::upsert_account(c, "microsoft", "sam@contoso.com", Some("Sam"), b"t")?;
                let shared = remember(c, &own, "support@contoso.com", Some("Support"))?;
                Ok((own.id, shared.id))
            })
            .unwrap();
        (state, own, shared)
    }

    #[test]
    fn its_requests_go_to_its_own_mailbox_and_yours_to_yours() {
        let (state, own, shared) = state();
        let base = graph::base();
        let beta = base.replacen("/v1.0", "/beta", 1);
        let of = |account, url: &str| mailbox_url(&state, account, url).unwrap().into_owned();
        assert_eq!(of(own, &format!("{base}/me/messages/R1")), format!("{base}/me/messages/R1"));
        assert_eq!(of(shared, &format!("{base}/me/messages/R1?$select=id")), format!("{base}/users/support@contoso.com/messages/R1?$select=id"));
        assert_eq!(of(shared, &format!("{base}/me?$select=id")), format!("{base}/users/support@contoso.com?$select=id"));
        assert_eq!(of(shared, &format!("{beta}/me/messages")), format!("{beta}/users/support@contoso.com/messages"));
        // Inside a batch.
        assert_eq!(of(shared, "/me/mailFolders/inbox?$select=id"), "/users/support@contoso.com/mailFolders/inbox?$select=id");
        // Not in anyone's mailbox, and links the server gave, stay as they are.
        for url in [format!("{base}/$batch"), format!("{base}/users/support@contoso.com/mailFolders/F/messages/delta?$deltatoken=/me/x"), format!("{base}/meetings")] {
            assert_eq!(of(shared, &url), url);
        }
    }

    #[test]
    fn an_address_cant_lead_out_of_its_part_of_the_path() {
        assert_eq!(in_mailbox("/me/messages", "o'brien+x@contoso.com"), "/users/o%27brien%2Bx@contoso.com/messages");
        assert_eq!(parse_address("  Support@Contoso.com ").unwrap(), "support@contoso.com");
        for bad in ["", "support", "support@", "@contoso.com", "support@contoso", "a@b.c/../me", "a b@c.com", "a@b@c.com", "x?y@c.com", "Sam <s@c.com>"] {
            assert!(parse_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn it_never_shows_its_address_in_telemetry_or_a_report() {
        let url = format!("https://graph.microsoft.com/v1.0{}", in_mailbox("/me/mailFolders/inbox/messages", "support@contoso.com"));
        assert_eq!(format!("{:?}", crate::telemetry::route_template(&url)), "Safe(\"/v1.0/users/{id}/mailFolders/inbox/messages\")");
        assert!(!crate::scrub::scrub(&format!("error sending request for url ({url})")).contains("support"));
    }

    #[tokio::test]
    async fn it_signs_in_as_its_owner_and_is_signed_in_while_they_are() {
        let (state, own, shared) = state();
        let tokens = crate::auth::TokenSet { access_token: "owner".into(), refresh_token: "r".into(), expires_at: i64::MAX, scopes: Some(SCOPES.join(" ")) };
        state.remember_tokens(own, tokens).await;
        assert_eq!(state.access_token(shared).await.unwrap(), "owner");
        assert!(allowed(&state, own).await.unwrap());
        state.refuse(own, "r", "invalid_grant");
        assert!(state.sign_in_refused(shared));

        let signed_in = |id: i64| state.db.with(|c| Ok(db::list_accounts(c)?.into_iter().find(|a| a.id == id).unwrap().signed_in)).unwrap();
        assert!(signed_in(shared));
        state.db.with(|c| Ok(c.execute("UPDATE accounts SET token_blob = NULL WHERE id = ?1", [own])?)).unwrap();
        assert!(!signed_in(shared));
        // It goes with its owner, and what was kept for it by its id too.
        state.db.with(|c| db::set_setting(c, &format!("snooze_folder:{shared}"), "F")).unwrap();
        state.db.with(|c| db::delete_account(c, own)).unwrap();
        assert!(state.db.with(|c| db::list_accounts(c)).unwrap().is_empty());
        assert_eq!(state.db.with(|c| db::get_setting(c, &format!("snooze_folder:{shared}"))).unwrap(), None);
    }

    #[test]
    fn what_it_sends_is_from_it() {
        let (state, own, shared) = state();
        assert_eq!(from(&state, own).unwrap(), None);
        assert_eq!(from(&state, shared).unwrap().unwrap()["emailAddress"]["address"], "support@contoso.com");
    }

    #[test]
    fn signing_in_to_the_mailbox_itself_makes_it_an_account_of_its_own() {
        let (state, own, shared) = state();
        state
            .db
            .with(|c| {
                // As Microsoft has it, capitals and all.
                assert_eq!(db::upsert_account(c, "microsoft", "Support@Contoso.com", None, b"t2")?.id, shared);
                db::delete_account(c, own)?;
                let left = db::list_accounts(c)?;
                assert_eq!((left.len(), left[0].shared_via, left[0].signed_in), (1, None, true));
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn another_providers_sign_in_never_takes_over_a_mailbox() {
        let (state, own, shared) = state();
        state
            .db
            .with(|c| {
                for address in ["support@contoso.com", "Sam@contoso.com"] {
                    let e = db::upsert_account(c, "google", address, None, b"google").unwrap_err().to_string();
                    assert!(e.contains("already in PeetMail as a Microsoft mailbox"), "{e}");
                }
                assert_eq!(db::get_token_blob(c, own)?.as_deref(), Some(&b"t"[..]));
                assert_eq!(db::signs_in_as(c, shared)?, own);
                db::upsert_account(c, "google", "me@gmail.com", None, b"t")?;
                assert!(db::upsert_account(c, "microsoft", "me@gmail.com", None, b"t").is_err());
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn signing_in_again_asks_for_what_shared_mailboxes_need() {
        let (state, own, shared) = state();
        state
            .db
            .with(|c| {
                let other = db::upsert_account(c, "microsoft", "ana@contoso.com", None, b"t")?.id;
                assert_eq!((opened_with(c, own)?, opened_with(c, shared)?, opened_with(c, other)?), (true, false, false));
                assert!(!needed_by_sign_in(c, None)?, "nobody is signed out: this is a new account");
                db::clear_app_tokens(c, "microsoft", "builtin")?;
                assert!(needed_by_sign_in(c, None)? && needed_by_sign_in(c, Some(" SAM@contoso.com "))?);
                assert!(!needed_by_sign_in(c, Some("ana@contoso.com"))?);
                Ok(())
            })
            .unwrap();
        let said = |status, permitted| explain(AppError::Graph { status, message: "no".into() }, permitted).to_string();
        assert!(said(403, false).contains("Reconnect"));
        assert!(said(403, true).contains("Ask for access") && said(404, false).contains("Ask for access"));
        assert!(said(503, false).contains("503"));
    }

    #[test]
    fn whats_snoozed_in_it_goes_back_to_its_inbox_before_its_removed() {
        let (state, own, shared) = state();
        state
            .db
            .with(|c| {
                for a in [own, shared] {
                    let inbox = db::insert_folder(c, a, &format!("INBOX{a}"), "inbox", "Inbox")?.id;
                    let m = db::MessageUpsert { remote_id: format!("m{a}"), conversation_id: Some("c".into()), received_at: Some("2026-11-01T10:00:00Z".into()), ..Default::default() };
                    db::upsert_message(c, a, inbox, &m)?;
                    crate::actions::snooze(c, a, "c", chrono::Utc::now() + chrono::Duration::days(3), None)?;
                }
                c.execute("DELETE FROM outbox", [])?; // both are in the server's folder by now
                assert_eq!(wake_all(c, own)?, [shared], "with the account it's opened with");
                let left: Vec<i64> = c.prepare("SELECT account_id FROM snoozes")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                assert_eq!(left, [own], "your own are yours");
                assert!(outbox::triage_waiting(c, shared)? && !outbox::triage_waiting(c, own)?);
                let to: String = c.query_row("SELECT json_extract(op, '$.destination') FROM outbox WHERE remote_id = ?1 AND json_extract(op, '$.type') = 'move'", [format!("m{shared}")], |r| r.get(0))?;
                assert_eq!(to, "inbox");
                // Marked as unread too, or the others may not notice it.
                c.execute("DELETE FROM outbox", [])?;
                outbox::enqueue(c, shared, Some("m"), &outbox::Op::SetRead { value: false }, Duration::ZERO)?;
                assert!(outbox::triage_waiting(c, shared)?);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn notifications_are_off_until_asked_for() {
        let (state, own, shared) = state();
        state
            .db
            .with(|c| {
                let find = |c: &Connection, id| -> Result<Account> { Ok(db::list_accounts(c)?.into_iter().find(|a| a.id == id).unwrap()) };
                let (own, shared) = (find(c, own)?, find(c, shared)?);
                assert!(own.notify);
                assert!(!shared.notify);
                set_notify(c, &shared, true)?;
                assert!(find(c, shared.id)?.notify);
                assert_eq!(stored(c, &shared.email)?, Some(Stored { via: "sam@contoso.com".into(), name: Some("Support".into()), notify: true }));
                assert!(set_notify(c, &own, false).is_err());
                Ok(())
            })
            .unwrap();
    }
}
