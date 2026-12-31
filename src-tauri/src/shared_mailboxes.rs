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

use reqwest::Method;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::db::{self, Account};
use crate::error::{AppError, Result};
use crate::graph;
use crate::mail::graph_call;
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
fn segment(address: &str) -> String {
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

/// A sync's failure, said so that it's clear what to do when the mailbox was taken away from you.
pub fn explain(e: AppError) -> AppError {
    match e {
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
                assert_eq!(db::upsert_account(c, "microsoft", "support@contoso.com", None, b"t2")?.id, shared);
                db::delete_account(c, own)?;
                let left = db::list_accounts(c)?;
                assert_eq!((left.len(), left[0].shared_via, left[0].signed_in), (1, None, true));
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
