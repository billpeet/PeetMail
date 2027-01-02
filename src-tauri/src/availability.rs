//! When other people (and rooms) are busy, for the event editor: Graph's `getSchedule`, Google's
//! `freeBusy`. Nothing is kept. Your own time comes from the calendar that's synced.
//!
//! Someone whose calendar can't be seen (another organisation, a private address) is `known:
//! false`, never free. Outlook needs no permission PeetMail doesn't have, but personal accounts
//! can't ask at all. Google needs one of its own, asked for the first time (`needs`).

use reqwest::Method;
use serde::Serialize;
use serde_json::{json, Value};

use crate::auth::has_scope;
use crate::db;
use crate::error::{AppError, Result};
use crate::graph;
use crate::mail::graph_call;
use crate::state::AppState;

/// Google's smallest permission for it. The others allow it too.
const GOOGLE_SCOPE: &str = "https://www.googleapis.com/auth/calendar.events.freebusy";
const GOOGLE_ENOUGH: [&str; 4] = ["calendar.events.freebusy", "calendar.freebusy", "calendar.readonly", "calendar"];

/// Most people asked about at once: Graph's limit (Google's is 50).
const AT_ONCE: usize = 20;
/// Minutes each digit of Graph's `availabilityView` stands for.
const VIEW_MINUTES: i64 = 15;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Busy {
    /// UTC instants.
    pub start: String,
    pub end: String,
    /// tentative | busy | oof
    pub status: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Person {
    pub address: String,
    /// Their calendar could be seen: they're free whenever `busy` doesn't say otherwise.
    pub known: bool,
    pub busy: Vec<Busy>,
    /// `busy` is stretches of time, with meetings that touch joined up, rather than each event.
    pub joined: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Availability {
    pub people: Vec<Person>,
    /// The permission to ask the account for first.
    pub needs: Option<&'static str>,
    /// This kind of account can't see when others are free.
    pub unsupported: bool,
}

/// When each of `addresses` is busy in `[from, to)` (UTC instants), in the order given.
pub async fn lookup(state: &AppState, account_id: i64, addresses: &[String], from: &str, to: &str) -> Result<Availability> {
    let google = state.db.with(|c| db::account_provider(c, account_id))? == "google";
    if google {
        let scopes = state.stored_scopes(account_id).await?.unwrap_or_default();
        if !GOOGLE_ENOUGH.iter().any(|s| has_scope(&scopes, s)) {
            return Ok(Availability { needs: Some(GOOGLE_SCOPE), ..Default::default() });
        }
    }
    let mut people = Vec::with_capacity(addresses.len());
    for some in addresses.chunks(AT_ONCE) {
        let answer = if google {
            crate::gcal::free_busy(state, account_id, some, from, to).await
        } else {
            graph_call(state, account_id, Method::POST, &format!("{}/me/calendar/getSchedule", graph::base()), Some(&schedule_request(some, from, to)), &[]).await
        };
        match answer {
            Ok(v) => people.extend(some.iter().map(|a| if google { google_person(a, &v) } else { graph_person(a, &v, from) })),
            // Google lets you leave out single permissions, whatever was asked for.
            Err(AppError::Graph { status: 403, message }) if google && lacks_permission(&message) => return Ok(Availability { needs: Some(GOOGLE_SCOPE), ..Default::default() }),
            Err(e @ AppError::Graph { status: 400..=499, .. }) if !google => {
                return if crate::people::in_organisation(state, account_id).await.unwrap_or(true) { Err(e) } else { Ok(Availability { unsupported: true, ..Default::default() }) };
            }
            Err(e) => return Err(e),
        }
    }
    Ok(Availability { people, needs: None, unsupported: false })
}

fn schedule_request(addresses: &[String], from: &str, to: &str) -> Value {
    let at = |t: &str| json!({ "dateTime": t.trim_end_matches('Z'), "timeZone": "UTC" });
    json!({ "schedules": addresses, "startTime": at(from), "endTime": at(to), "availabilityViewInterval": VIEW_MINUTES })
}

/// Whether Google's 403 is about the permission: it also answers that when it's asked too much.
fn lacks_permission(message: &str) -> bool {
    message.to_ascii_lowercase().contains("insufficient")
}

fn unknown(address: &str) -> Person {
    Person { address: address.into(), known: false, busy: vec![], joined: false }
}

/// Graph's name for a status. None: they can be invited then.
fn busy_status(s: &str) -> Option<&'static str> {
    match s.to_ascii_lowercase().as_str() {
        "free" | "workingelsewhere" => None,
        "busy" => Some("busy"),
        "oof" => Some("oof"),
        _ => Some("tentative"), // and "unknown": they may be busy
    }
}

/// "2027-01-04T09:00:00.0000000" (asked for in UTC) as an instant.
fn instant(v: &Value) -> Option<String> {
    let base = v["dateTime"].as_str()?.split('.').next()?.trim_end_matches('Z');
    (base.len() == 19).then(|| format!("{base}Z"))
}

fn graph_person(address: &str, v: &Value, from: &str) -> Person {
    let Some(s) = v["value"].as_array().into_iter().flatten().find(|s| s["scheduleId"].as_str().is_some_and(|id| id.eq_ignore_ascii_case(address))) else { return unknown(address) };
    if !s["error"].is_null() {
        return unknown(address);
    }
    let items = s["scheduleItems"].as_array().map(Vec::as_slice).unwrap_or_default();
    // Some calendars give out only the view: when, not what.
    if items.is_empty() {
        return match s["availabilityView"].as_str() {
            Some(view) if !view.is_empty() => Person { address: address.into(), known: true, busy: from_view(view, from), joined: true },
            _ => unknown(address),
        };
    }
    // One that can't be read could be at any time.
    let busy: Option<Vec<Option<Busy>>> = items
        .iter()
        .map(|i| {
            let Some(status) = busy_status(i["status"].as_str().unwrap_or_default()) else { return Some(None) };
            Some(Some(Busy { start: instant(&i["start"])?, end: instant(&i["end"])?, status }))
        })
        .collect();
    busy.map_or_else(|| unknown(address), |busy| Person { address: address.into(), known: true, busy: busy.into_iter().flatten().collect(), joined: false })
}

/// A digit for each quarter of an hour: 0 free, 1 tentative, 2 busy, 3 away.
fn from_view(view: &str, from: &str) -> Vec<Busy> {
    let Ok(start) = chrono::DateTime::parse_from_rfc3339(from) else { return vec![] };
    let at = |i: usize| (start.with_timezone(&chrono::Utc) + chrono::Duration::minutes(VIEW_MINUTES * i as i64)).format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let mut busy: Vec<Busy> = Vec::new();
    let mut last = '0';
    for (i, digit) in view.chars().enumerate() {
        let status = match digit {
            '1' => Some("tentative"),
            '2' => Some("busy"),
            '3' => Some("oof"),
            _ => None,
        };
        if let Some(status) = status {
            match busy.last_mut().filter(|_| digit == last) {
                Some(b) => b.end = at(i + 1),
                None => busy.push(Busy { start: at(i), end: at(i + 1), status }),
            }
        }
        last = digit;
    }
    busy
}

fn google_person(address: &str, v: &Value) -> Person {
    let Some((_, c)) = v["calendars"].as_object().into_iter().flatten().find(|(id, _)| id.eq_ignore_ascii_case(address)) else { return unknown(address) };
    if c["errors"].as_array().is_some_and(|e| !e.is_empty()) {
        return unknown(address);
    }
    let utc = |t: &Value| chrono::DateTime::parse_from_rfc3339(t.as_str()?).ok().map(|d| d.with_timezone(&chrono::Utc).format("%Y-%m-%dT%H:%M:%SZ").to_string());
    let busy = c["busy"].as_array().into_iter().flatten().filter_map(|b| Some(Busy { start: utc(&b["start"])?, end: utc(&b["end"])?, status: "busy" })).collect();
    Person { address: address.into(), known: true, busy, joined: true }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FROM: &str = "2027-01-04T00:00:00Z";

    fn busy(start: &str, end: &str, status: &'static str) -> Busy {
        Busy { start: format!("2027-01-04T{start}:00Z"), end: format!("2027-01-04T{end}:00Z"), status }
    }

    #[test]
    fn outlook_says_when_someone_is_busy_and_who_it_cant_see() {
        let item = |status: &str, start: &str, end: &str| json!({ "status": status, "start": { "dateTime": format!("2027-01-04T{start}:00.0000000"), "timeZone": "UTC" }, "end": { "dateTime": format!("2027-01-04T{end}:00.0000000"), "timeZone": "UTC" } });
        let v = json!({ "value": [
            { "scheduleId": "Priya@x.com", "availabilityView": "0", "scheduleItems": [item("busy", "09:00", "10:00"), item("free", "10:00", "11:00"), item("workingElsewhere", "11:00", "12:00"), item("Tentative", "13:00", "14:00"), item("oof", "15:00", "17:00"), item("unknown", "18:00", "19:00")] },
            { "scheduleId": "odd@x.com", "availabilityView": "0", "scheduleItems": [{ "status": "busy", "start": {}, "end": {} }] },
            { "scheduleId": "empty@x.com", "availabilityView": "", "scheduleItems": [] },
            { "scheduleId": "free@x.com", "availabilityView": "0000", "scheduleItems": [] },
            { "scheduleId": "ana@y.com", "error": { "message": "The recipient's address wasn't found.", "responseCode": "ErrorMailRecipientNotFound" } },
            { "scheduleId": "hidden@x.com" },
        ] });
        let p = graph_person("priya@x.com", &v, FROM);
        assert_eq!((p.address.as_str(), p.known), ("priya@x.com", true));
        assert_eq!(p.busy, [busy("09:00", "10:00", "busy"), busy("13:00", "14:00", "tentative"), busy("15:00", "17:00", "oof"), busy("18:00", "19:00", "tentative")]);
        assert!(!p.joined);
        assert_eq!(graph_person("free@x.com", &v, FROM), Person { address: "free@x.com".into(), known: true, busy: vec![], joined: true });
        for who in ["odd@x.com", "empty@x.com", "ana@y.com", "hidden@x.com", "missing@x.com"] {
            assert!(!graph_person(who, &v, FROM).known, "{who} mustn't look free");
        }
    }

    #[test]
    fn a_calendar_that_gives_out_only_the_view_is_read_from_it() {
        let v = json!({ "value": [{ "scheduleId": "a@x.com", "availabilityView": "0022101300", "scheduleItems": [] }] });
        assert_eq!(graph_person("a@x.com", &v, FROM).busy, [busy("00:30", "01:00", "busy"), busy("01:00", "01:15", "tentative"), busy("01:30", "01:45", "tentative"), busy("01:45", "02:00", "oof")]);
    }

    #[test]
    fn google_says_when_someone_is_busy_and_who_it_cant_see() {
        let v = json!({ "calendars": {
            "a@x.com": { "busy": [{ "start": "2027-01-04T10:00:00+01:00", "end": "2027-01-04T11:30:00+01:00" }] },
            "b@y.com": { "errors": [{ "domain": "global", "reason": "notFound" }], "busy": [] },
        } });
        assert_eq!(google_person("A@x.com", &v), Person { address: "A@x.com".into(), known: true, busy: vec![busy("09:00", "10:30", "busy")], joined: true });
        assert!(!google_person("b@y.com", &v).known);
        assert!(!google_person("c@y.com", &v).known);
    }

    #[test]
    fn google_asked_too_much_is_no_missing_permission() {
        assert!(lacks_permission("Request had insufficient authentication scopes."));
        assert!(lacks_permission("Insufficient Permission"));
        for other in ["Rate Limit Exceeded", "Quota exceeded for quota metric 'Queries'", "Google Calendar API has not been used in project 1 before or it is disabled."] {
            assert!(!lacks_permission(other), "{other}");
        }
    }

    #[test]
    fn graph_is_asked_in_utc() {
        let b = schedule_request(&["a@x.com".into()], FROM, "2027-01-18T00:00:00Z");
        assert_eq!(b["startTime"], json!({ "dateTime": "2027-01-04T00:00:00", "timeZone": "UTC" }));
        assert_eq!(b["schedules"], json!(["a@x.com"]));
    }
}
