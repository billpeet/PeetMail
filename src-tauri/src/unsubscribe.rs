//! Leaving a mailing list from its messages' `List-Unsubscribe` header (RFC 2369), which
//! gives addresses to write to and links. With `List-Unsubscribe-Post` (RFC 8058) a single
//! POST to the link is enough. The header is kept when a message's body is fetched, or
//! looked up when it's first asked for.
//!
//! Whoever sent the message chose these addresses, so nothing here happens by itself: the
//! app asks first, says what it will do, and the POST goes only to a public https address.

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::Value;
use url::{Host, Url};

use crate::error::{AppError, Result};
use crate::graph::{self, PREFER_IMMUTABLE};
use crate::state::AppState;

/// How a list can be left, the least work for you first.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", content = "url", rename_all = "camelCase")]
pub enum Way {
    /// One POST, nothing to fill in.
    OneClick(String),
    /// An email to this `mailto:` link.
    Mail(String),
    /// A page of the list's own.
    Page(String),
}

/// A message's headers, as Graph (`internetMessageHeaders`) and Gmail (`payload.headers`) list them.
pub fn record(conn: &Connection, message_id: i64, headers: &Value) -> Result<()> {
    let find = |name: &str| {
        headers
            .as_array()
            .and_then(|l| l.iter().find(|h| h["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name))))
            .and_then(|h| h["value"].as_str())
    };
    let one_click = find("List-Unsubscribe-Post").is_some_and(|v| v.trim().eq_ignore_ascii_case("List-Unsubscribe=One-Click"));
    conn.execute(
        "INSERT INTO mailing_lists (message_id, header, one_click) SELECT id, ?2, ?3 FROM messages WHERE id = ?1
         ON CONFLICT (message_id) DO UPDATE SET header = excluded.header, one_click = excluded.one_click",
        params![message_id, find("List-Unsubscribe"), one_click],
    )?;
    Ok(())
}

fn known(conn: &Connection, message_id: i64) -> Result<Option<Option<Way>>> {
    let row: Option<(Option<String>, bool)> =
        conn.query_row("SELECT header, one_click FROM mailing_lists WHERE message_id = ?1", [message_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    Ok(row.map(|(header, one_click)| header.and_then(|h| way(&h, one_click))))
}

/// The best way a header offers, if it has one that can be used.
fn way(header: &str, one_click: bool) -> Option<Way> {
    let links: Vec<Url> = header
        .split('<')
        .skip(1)
        .filter_map(|part| part.split_once('>'))
        // Long links are folded over several lines.
        .filter_map(|(link, _)| Url::parse(&link.split_whitespace().collect::<String>()).ok())
        .collect();
    if one_click && let Some(u) = links.iter().find(|u| is_public(u)) {
        return Some(Way::OneClick(u.to_string()));
    }
    if let Some(u) = links.iter().find(|u| u.scheme() == "mailto" && u.path().contains('@')) {
        return Some(Way::Mail(u.to_string()));
    }
    let page = links.iter().find(|u| u.scheme() == "https").or_else(|| links.iter().find(|u| u.scheme() == "http"));
    page.map(|u| Way::Page(u.to_string()))
}

/// An https address on the internet, not something on this computer or its network.
fn is_public(u: &Url) -> bool {
    if crate::testenv::flag("PEETMAIL_LOCAL_LISTS") {
        return matches!(u.scheme(), "http" | "https");
    }
    u.scheme() == "https"
        && match u.host() {
            Some(Host::Domain(d)) => {
                let d = d.trim_end_matches('.');
                d.contains('.') && ![".localhost", ".local", ".internal", ".lan", ".home.arpa"].iter().any(|end| d.ends_with(end))
            }
            // Real lists have names.
            _ => false,
        }
}

/// How to leave the list a message came from (None: it isn't from one).
pub async fn find(state: &AppState, message_id: i64) -> Result<Option<Way>> {
    if let Some(way) = state.db.with(|c| known(c, message_id))? {
        return Ok(way);
    }
    // Its body was fetched before headers were kept.
    let (account_id, remote_id) = state.db.with(|c| crate::db::message_remote(c, message_id))?.ok_or_else(|| AppError::Other("message not found".into()))?;
    let headers = if state.db.with(|c| crate::db::account_provider(c, account_id))? == "google" {
        let format = "metadata&metadataHeaders=List-Unsubscribe&metadataHeaders=List-Unsubscribe-Post";
        crate::gmail::get_message(state, account_id, &remote_id, format).await?["payload"]["headers"].take()
    } else {
        let url = format!("{}/me/messages/{remote_id}?$select=internetMessageHeaders", graph::base());
        crate::mail::graph_call(state, account_id, reqwest::Method::GET, &url, None, &[PREFER_IMMUTABLE]).await?["internetMessageHeaders"].take()
    };
    state.db.with(|c| {
        record(c, message_id, &headers)?;
        Ok(known(c, message_id)?.flatten())
    })
}

/// Leaves the list with its one-click POST. Returns false if the list turned it down.
pub async fn one_click(state: &AppState, message_id: i64) -> Result<bool> {
    let Some(Some(Way::OneClick(url))) = state.db.with(|c| known(c, message_id))? else {
        return Err(AppError::Other("this list can't be left that way".into()));
    };
    // A client of its own: no redirects (the RFC rules them out, and one could lead anywhere).
    let http = reqwest::Client::builder()
        .user_agent(concat!("PeetMail/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| AppError::Other(format!("HTTP client: {e}")))?;
    // The address says who you are to the list, so it stays out of errors.
    let answer = http
        .post(url)
        .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body("List-Unsubscribe=One-Click")
        .send()
        .await
        .map_err(|_| AppError::Other("couldn't reach the mailing list".into()))?;
    if !answer.status().is_success() {
        log::warn!("a mailing list turned down a one-click unsubscribe: {}", answer.status());
    }
    Ok(answer.status().is_success())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{self, Db, MessageUpsert};
    use serde_json::json;

    #[test]
    fn the_least_work_comes_first() {
        let both = "<mailto:leave@list.example?subject=unsubscribe>, <https://list.example/u/1>";
        assert_eq!(way(both, true), Some(Way::OneClick("https://list.example/u/1".into())));
        assert_eq!(way(both, false), Some(Way::Mail("mailto:leave@list.example?subject=unsubscribe".into())));
        assert_eq!(way("<http://list.example/u>, <https://list.example/u>", false), Some(Way::Page("https://list.example/u".into())));
        assert_eq!(way("<https://list.example/u?a=1\r\n &b=2>", true), Some(Way::OneClick("https://list.example/u?a=1&b=2".into())), "folded");
        for none in ["", "https://list.example/u", "<javascript:alert(1)>", "<file:///etc/passwd>", "<mailto:>"] {
            assert_eq!(way(none, true), None, "{none}");
        }
    }

    #[test]
    fn one_click_only_goes_to_the_internet_over_https() {
        for local in ["http://list.example/u", "https://localhost/u", "https://router/u", "https://nas.local/u", "https://192.168.1.1/u", "https://127.0.0.1/u", "https://[::1]/u", "https://2130706433/u"] {
            assert!(matches!(way(&format!("<{local}>"), true), Some(Way::Page(_))), "{local}");
        }
    }

    #[test]
    fn headers_are_kept_and_no_header_is_remembered_too() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "me@x.com", None, b"t")?.id;
            let f = db::insert_folder(c, a, "INBOX", "inbox", "Inbox")?.id;
            db::upsert_message(c, a, f, &MessageUpsert { remote_id: "m1".into(), received_at: Some("2026-10-20T10:00:00Z".into()), ..Default::default() })?;
            let id: i64 = c.query_row("SELECT id FROM messages", [], |r| r.get(0))?;
            assert_eq!(known(c, id)?, None, "not looked yet");
            record(c, id, &json!([{ "name": "list-unsubscribe", "value": "<https://list.example/u>" }, { "name": "List-Unsubscribe-Post", "value": "List-Unsubscribe=One-Click" }]))?;
            assert_eq!(known(c, id)?, Some(Some(Way::OneClick("https://list.example/u".into()))));
            record(c, id, &Value::Null)?;
            assert_eq!(known(c, id)?, Some(None));
            record(c, id + 1, &Value::Null)?; // gone meanwhile: nothing to keep it for
            Ok(())
        })
        .unwrap();
    }
}
