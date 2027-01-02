//! People you haven't exchanged mail with, for the address fields: those saved in an account's
//! contacts, and those in its organisation's directory.
//!
//! Saved contacts are kept here (`saved_contacts`), as Graph can't search them: they're found
//! at once and offline, with the people from your mail (`db::suggest_contacts`). A directory
//! can hold a hundred thousand people, so it's asked as you type (`search`), only for the
//! account you're writing from.
//!
//! Both need permissions PeetMail doesn't ask for at sign-in, so an account is asked for them
//! the first time (`scopes_for`). What you type never goes in the log.

use chrono::{DateTime, Duration, Utc};
use reqwest::Method;
use serde::Serialize;
use serde_json::Value;

use crate::auth::{has_scope, SCOPE_DIRECTORY};
use crate::db::{self, Contact};
use crate::error::{AppError, Result};
use crate::graph::{self, Again};
use crate::mail::{graph_call, graph_call_again};
use crate::state::AppState;

const SCOPE_CONTACTS: &str = "Contacts.Read";
const GOOGLE_CONTACTS: &str = "https://www.googleapis.com/auth/contacts.readonly";
/// The people Gmail notes down by itself when you write to them, which it suggests too.
const GOOGLE_OTHER_CONTACTS: &str = "https://www.googleapis.com/auth/contacts.other.readonly";
const GOOGLE_DIRECTORY: &str = "https://www.googleapis.com/auth/directory.readonly";

const DEFAULT_GOOGLE: &str = "https://people.googleapis.com/v1";
static GOOGLE: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| crate::testenv::get("PEETMAIL_PEOPLE_URL").unwrap_or_else(|| DEFAULT_GOOGLE.to_string()));

/// How old the copy of the saved contacts gets.
const FRESH_FOR: Duration = Duration::hours(6);
/// Most pages of them that are read, so an endless answer ends: 50,000 people.
const MAX_PAGES: usize = 50;
/// Most people a directory is asked for.
const FOUND: usize = 10;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Access {
    /// It lets PeetMail see its saved contacts.
    pub contacts: bool,
    /// Its organisation's directory can be searched.
    pub directory: bool,
}

/// What an account has allowed. Nothing is asked of the server.
pub async fn access(state: &AppState, account_id: i64) -> Result<Access> {
    let (provider, fetched) = state.db.with(|c| Ok((db::account_provider(c, account_id)?, db::contacts_at(c, account_id)?)))?;
    let scopes = state.stored_scopes(account_id).await?.unwrap_or_default();
    let directory = if provider == "google" { GOOGLE_DIRECTORY } else { SCOPE_DIRECTORY };
    Ok(Access { contacts: fetched.is_some(), directory: has_scope(&scopes, directory) })
}

/// The permissions to ask an account for. A personal account has no directory, and asking
/// Microsoft for one there would fail the sign-in.
pub async fn scopes_for(state: &AppState, account_id: i64) -> Result<Vec<String>> {
    let account = state.db.with(|c| db::list_accounts(c))?.into_iter().find(|a| a.id == account_id).ok_or_else(|| AppError::Other("no such account".into()))?;
    let scopes: &[&str] = if account.provider == "google" {
        if is_gmail(&account.email) { &[GOOGLE_CONTACTS, GOOGLE_OTHER_CONTACTS] } else { &[GOOGLE_CONTACTS, GOOGLE_OTHER_CONTACTS, GOOGLE_DIRECTORY] }
    } else {
        if in_organisation(state, account_id).await? { &[SCOPE_CONTACTS, SCOPE_DIRECTORY] } else { &[SCOPE_CONTACTS] }
    };
    Ok(scopes.iter().map(|s| s.to_string()).collect())
}

/// Whether a Microsoft account is a work or school one.
pub async fn in_organisation(state: &AppState, account_id: i64) -> Result<bool> {
    let me = graph_call(state, account_id, Method::GET, &format!("{}/me?$select=id", graph::base()), None, &[]).await?;
    // Outlook.com accounts have short ids.
    Ok(me["id"].as_str().is_some_and(crate::commands::is_guid))
}

fn is_gmail(email: &str) -> bool {
    let domain = email.rsplit('@').next().unwrap_or_default();
    domain.eq_ignore_ascii_case("gmail.com") || domain.eq_ignore_ascii_case("googlemail.com")
}

/// An error for the log. One without an answer has the address that was asked in it, which can
/// name people and calendars.
pub fn for_log(e: &AppError) -> String {
    if matches!(e, AppError::Http(_)) { why(e) } else { e.to_string() }
}

/// What went wrong, without the address asked for: that has what you typed in it.
pub fn why(e: &AppError) -> String {
    match e {
        AppError::Graph { status, .. } => format!("the server returned {status}"),
        AppError::Http(e) if e.is_timeout() => "it took too long".into(),
        AppError::Http(_) => "no connection".into(),
        AppError::Auth(_) => "the account has to sign in again".into(),
        _ => "an answer that made no sense".into(),
    }
}

// ---------- the directory ----------

/// Graph's filter for people whose name or address starts with `text`.
pub fn starts_with(text: &str) -> String {
    let q = text.replace('\'', "''");
    ["displayName", "givenName", "surname", "mail", "userPrincipalName"].map(|f| format!("startswith({f},'{q}')")).join(" or ")
}

fn search_url(google: bool, text: &str) -> Result<url::Url> {
    let base = if google { format!("{}/people:searchDirectoryPeople", *GOOGLE) } else { format!("{}/users", graph::base()) };
    let mut url = url::Url::parse(&base).map_err(|e| AppError::Other(e.to_string()))?;
    let top = FOUND.to_string();
    if google {
        url.query_pairs_mut()
            .append_pair("query", text)
            .append_pair("readMask", "names,emailAddresses")
            .append_pair("sources", "DIRECTORY_SOURCE_TYPE_DOMAIN_PROFILE")
            .append_pair("sources", "DIRECTORY_SOURCE_TYPE_DOMAIN_CONTACT")
            .append_pair("pageSize", &top);
    } else {
        url.query_pairs_mut().append_pair("$filter", &starts_with(text)).append_pair("$select", "displayName,mail").append_pair("$top", &top);
    }
    Ok(url)
}

/// People in the account's organisation whose name or address starts with `text`. None when it
/// has no directory, hasn't allowed it, or can't be asked now: the other suggestions do.
pub async fn search(state: &AppState, account_id: i64, text: &str) -> Result<Vec<Contact>> {
    let text = text.trim();
    if text.chars().count() < 2 || !access(state, account_id).await?.directory {
        return Ok(vec![]);
    }
    let google = state.db.with(|c| db::account_provider(c, account_id))? == "google";
    // Once: by the time a busy server would answer, you've typed on.
    match graph_call_again(state, account_id, Method::GET, search_url(google, text)?.as_str(), None, &[], Again::Never).await {
        Ok(v) => Ok(if google { google_people(&v["people"]) } else { directory_people(&v) }.into_iter().map(|(address, name)| Contact { name, address, source: "directory" }).collect()),
        Err(e) => {
            log::info!("no answer from the directory of account {account_id}: {}", why(&e));
            Ok(vec![])
        }
    }
}

// ---------- saved contacts ----------

/// Fetches an account's saved contacts, if it's time to. Never fails a sync.
pub async fn keep_fresh(state: &AppState, account_id: i64) {
    match state.db.with(|c| db::contacts_at(c, account_id)) {
        Ok(Some(at)) if DateTime::parse_from_rfc3339(&at).map_or(true, |at| Utc::now() - at.with_timezone(&Utc) > FRESH_FOR) => {}
        _ => return,
    }
    if let Err(e) = fetch(state, account_id).await {
        log::warn!("the saved contacts of account {account_id} couldn't be fetched: {}", why(&e));
        // It said no, and would again in a minute. (Without a connection it's tried again then.)
        if matches!(e, AppError::Graph { status: 400..500, .. }) {
            let refused = matches!(e, AppError::Graph { status: 403, .. });
            let _ = state.db.with(|c| db::set_contacts_at(c, account_id, if refused { None } else { Some(Utc::now()) }));
        }
    }
}

/// Fetches them for the first time, just after the account was asked for permission.
pub async fn connected(state: &AppState, account_id: i64) -> Result<Access> {
    match fetch(state, account_id).await {
        Ok(()) => {}
        // Google lets you leave out single permissions.
        Err(AppError::Graph { status: 403, message }) => {
            state.db.with(|c| db::set_contacts_at(c, account_id, None))?;
            return Err(AppError::Other(if message.contains("has not been used") || message.contains("is disabled") {
                "The app this account signs in with doesn't have Google's People API turned on.".into()
            } else {
                "The permission wasn't given, so PeetMail can't see your contacts.".into()
            }));
        }
        // Allowed, but not to be had just now: the next sync tries again.
        Err(e) => {
            log::warn!("the saved contacts of account {account_id} couldn't be fetched: {}", why(&e));
            state.db.with(|c| db::set_contacts_at(c, account_id, Some(DateTime::UNIX_EPOCH)))?;
        }
    }
    access(state, account_id).await
}

async fn fetch(state: &AppState, account_id: i64) -> Result<()> {
    let mut people = Vec::new();
    if state.db.with(|c| db::account_provider(c, account_id))? == "google" {
        people.extend(google_pages(state, account_id, "people/me/connections?personFields=names,emailAddresses&pageSize=1000", "connections").await?);
        match google_pages(state, account_id, "otherContacts?readMask=names,emailAddresses&pageSize=1000", "otherContacts").await {
            Ok(more) => people.extend(more),
            Err(AppError::Graph { status: 403, .. }) => {} // a permission of its own
            Err(e) => return Err(e),
        }
    } else {
        let mut next = Some(format!("{}/me/contacts?$select=displayName,emailAddresses&$top=500", graph::base()));
        for _ in 0..MAX_PAGES {
            let Some(url) = next else { break };
            let page = graph_call(state, account_id, Method::GET, &url, None, &[]).await?;
            people.extend(outlook_contacts(&page));
            next = page["@odata.nextLink"].as_str().map(String::from);
        }
    }
    state.db.with(|c| db::replace_saved_contacts(c, account_id, &people))?;
    state.db.with(|c| db::set_contacts_at(c, account_id, Some(Utc::now())))
}

async fn google_pages(state: &AppState, account_id: i64, path: &str, list: &str) -> Result<Vec<(String, Option<String>)>> {
    let mut people = Vec::new();
    let mut token = String::new();
    for _ in 0..MAX_PAGES {
        let mut url = url::Url::parse(&format!("{}/{path}", *GOOGLE)).map_err(|e| AppError::Other(e.to_string()))?;
        if !token.is_empty() {
            url.query_pairs_mut().append_pair("pageToken", &token);
        }
        let page = graph_call(state, account_id, Method::GET, url.as_str(), None, &[]).await?;
        people.extend(google_people(&page[list]));
        match page["nextPageToken"].as_str().filter(|t| !t.is_empty()) {
            Some(t) => token = t.to_string(),
            None => break,
        }
    }
    Ok(people)
}

// ---------- reading the answers: (address, name) ----------

fn person(address: Option<&str>, name: Option<&str>) -> Option<(String, Option<String>)> {
    // Outlook can keep an Exchange path (/o=…) in place of an address.
    let address = address?.trim();
    if !address.contains('@') || address.contains(char::is_whitespace) || address.starts_with('/') {
        return None;
    }
    let name = name.map(str::trim).filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(address));
    Some((address.to_lowercase(), name.map(String::from)))
}

/// People without a mailbox have no `mail`.
fn directory_people(v: &Value) -> Vec<(String, Option<String>)> {
    v["value"].as_array().into_iter().flatten().filter_map(|u| person(u["mail"].as_str(), u["displayName"].as_str())).collect()
}

fn outlook_contacts(v: &Value) -> Vec<(String, Option<String>)> {
    let contacts = v["value"].as_array().into_iter().flatten();
    contacts
        .flat_map(|c| {
            let named = c["displayName"].as_str().filter(|n| !n.trim().is_empty());
            c["emailAddresses"].as_array().into_iter().flatten().filter_map(move |e| person(e["address"].as_str(), named.or(e["name"].as_str())))
        })
        .collect()
}

fn google_people(list: &Value) -> Vec<(String, Option<String>)> {
    list.as_array()
        .into_iter()
        .flatten()
        .flat_map(|p| {
            let name = p["names"][0]["displayName"].as_str();
            p["emailAddresses"].as_array().into_iter().flatten().filter_map(move |e| person(e["value"].as_str(), name))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::TokenSet;
    use serde_json::json;

    #[test]
    fn a_quote_in_a_name_doesnt_end_the_filter() {
        assert!(starts_with("O'Br").contains("startswith(surname,'O''Br')"));
        let url = search_url(false, "a&b=c").unwrap();
        assert_eq!(url.query_pairs().count(), 3);
    }

    #[test]
    fn people_without_an_address_to_write_to_are_left_out() {
        let users = json!({ "value": [{ "displayName": "Ana Ruiz", "mail": "Ana@X.com" }, { "displayName": "Printer", "mail": null }] });
        assert_eq!(directory_people(&users), vec![("ana@x.com".into(), Some("Ana Ruiz".into()))]);
        let contacts = json!({ "value": [
            { "displayName": "Lee", "emailAddresses": [{ "address": "lee@home.com" }, { "address": "lee@work.com", "name": "x" }] },
            { "displayName": "Old", "emailAddresses": [{ "address": "/o=Org/cn=Recipients/cn=old@x" }] },
            { "displayName": "", "emailAddresses": [{ "address": "z@x.com", "name": "Zoe" }] },
            { "displayName": "No address", "emailAddresses": [] },
        ] });
        assert_eq!(outlook_contacts(&contacts), vec![("lee@home.com".into(), Some("Lee".into())), ("lee@work.com".into(), Some("Lee".into())), ("z@x.com".into(), Some("Zoe".into()))]);
        let google = json!([{ "names": [{ "displayName": "Kim" }], "emailAddresses": [{ "value": "kim@x.com" }] }, { "emailAddresses": [{ "value": "bare@x.com" }] }, { "names": [{ "displayName": "Nobody" }] }]);
        assert_eq!(google_people(&google), vec![("kim@x.com".into(), Some("Kim".into())), ("bare@x.com".into(), None)]);
    }

    fn state(provider: &str, email: &str) -> (AppState, i64) {
        let state = AppState::new(db::Db::open_in_memory().unwrap());
        let id = state.db.with(|c| Ok(db::upsert_account(c, provider, email, None, b"t")?.id)).unwrap();
        (state, id)
    }

    async fn sign_in(state: &AppState, id: i64, scopes: &str) {
        state.remember_tokens(id, TokenSet { access_token: "a".into(), refresh_token: "r".into(), expires_at: Utc::now().timestamp() + 3600, scopes: Some(scopes.into()) }).await;
    }

    #[tokio::test]
    async fn a_directory_allowed_for_rooms_or_chats_is_searched_without_asking_again() {
        let (state, id) = state("microsoft", "b@x.com");
        sign_in(&state, id, crate::auth::SCOPES).await;
        assert_eq!(access(&state, id).await.unwrap(), Access { contacts: false, directory: false });
        sign_in(&state, id, &crate::auth::merge_scopes(crate::auth::SCOPES, &[SCOPE_DIRECTORY])).await;
        assert_eq!(access(&state, id).await.unwrap(), Access { contacts: false, directory: true });
    }

    #[tokio::test]
    async fn only_a_workspace_account_is_asked_for_its_directory() {
        let (home, id) = state("google", "me@gmail.com");
        assert!(!scopes_for(&home, id).await.unwrap().iter().any(|s| s == GOOGLE_DIRECTORY));
        let (work, id) = state("google", "me@company.com");
        assert!(scopes_for(&work, id).await.unwrap().iter().any(|s| s == GOOGLE_DIRECTORY));
    }

    #[test]
    fn what_you_typed_stays_out_of_the_log() {
        let e = AppError::Graph { status: 400, message: "Invalid filter: startswith(displayName,'priya')".into() };
        assert!(!why(&e).contains("priya"));
    }
}
