//! Out-of-office replies, set on the mail server: Outlook's automatic replies
//! (`mailboxSettings/automaticRepliesSetting`) and Gmail's vacation responder. The server
//! sends them, with PeetMail closed or not; nothing about them is stored here.
//!
//! Each needs a permission PeetMail doesn't ask for at sign-in, so an account is asked for it
//! the first time (`connect`), as for chats.

use chrono::{DateTime, Utc};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::auth::has_scope;
use crate::error::{AppError, Result};
use crate::sanitize;
use crate::state::AppState;
use crate::{db, graph, mail};

const SCOPE_MICROSOFT: &str = "MailboxSettings.ReadWrite";
const SCOPE_GOOGLE: &str = "https://www.googleapis.com/auth/gmail.settings.basic";

/// Who outside your organisation gets a reply. On Gmail, who gets one at all.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Audience {
    /// Only people in your organisation.
    None,
    Contacts,
    All,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub on: bool,
    /// UTC instants. None: from now, or until it's turned off.
    pub start: Option<String>,
    pub end: Option<String>,
    /// As the editor's HTML.
    pub message: String,
    /// What people outside your organisation get (Outlook), when that's something else.
    pub external_message: Option<String>,
    pub external: Audience,
}

/// What to change. A message left out stays as it is on the server.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub on: bool,
    pub start: Option<String>,
    pub end: Option<String>,
    pub message: Option<String>,
    /// People outside get the same message.
    pub same: bool,
    pub external_message: Option<String>,
    pub external: Audience,
    /// What the form was filled in from.
    pub seen: Seen,
}

/// Who gets which message. If that was changed elsewhere while you had it open, what you wrote
/// could go to people you didn't mean it for.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Seen {
    pub message: String,
    pub external_message: Option<String>,
    pub external: Audience,
}

impl From<Settings> for Seen {
    fn from(s: Settings) -> Self {
        Seen { message: s.message, external_message: s.external_message, external: s.external }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// The account has given permission to see and change this.
    pub access: bool,
    pub settings: Option<Settings>,
}

fn scope(provider: &str) -> &'static str {
    if provider == "google" { SCOPE_GOOGLE } else { SCOPE_MICROSOFT }
}

/// The permission to ask an account for.
pub fn scope_for(state: &AppState, account_id: i64) -> Result<&'static str> {
    Ok(scope(&state.db.with(|c| db::account_provider(c, account_id))?))
}

fn google_url() -> String {
    format!("{}/settings/vacation", crate::gmail::base())
}

async fn read(state: &AppState, account_id: i64, google: bool) -> Result<Value> {
    if google {
        crate::gmail::call(state, account_id, Method::GET, &google_url(), None).await
    } else {
        mail::graph_call(state, account_id, Method::GET, &format!("{}/me/mailboxSettings/automaticRepliesSetting", graph::base()), None, &[]).await
    }
}

/// An account's out-of-office replies. Without the permission nothing is asked.
pub async fn get(state: &AppState, account_id: i64) -> Result<Status> {
    let provider = state.db.with(|c| db::account_provider(c, account_id))?;
    let none = Status { access: false, settings: None };
    if !state.stored_scopes(account_id).await?.is_some_and(|s| has_scope(&s, scope(&provider))) {
        return Ok(none);
    }
    let google = provider == "google";
    match read(state, account_id, google).await {
        Ok(v) => Ok(Status { access: true, settings: Some(parse(&v, google, Utc::now())) }),
        // Asked for but not given: Google lets you leave out single permissions.
        Err(AppError::Graph { status: 403, .. }) => Ok(none),
        Err(e) => Err(e),
    }
}

/// Changes them, starting from what the server has now.
pub async fn set(state: &AppState, account_id: i64, change: &Change) -> Result<Settings> {
    let google = state.db.with(|c| db::account_provider(c, account_id))? == "google";
    let now = Utc::now();
    let current = read(state, account_id, google).await?;
    if Seen::from(parse(&current, google, now)) != change.seen {
        let app = if google { "Gmail" } else { "Outlook" };
        return Err(AppError::Other(format!("This was changed in {app} while you had it open. Check what it says now, then save again.")));
    }
    let saved = if google {
        let body = google_body(&current, change, now)?;
        crate::gmail::call(state, account_id, Method::PUT, &google_url(), Some(&body)).await?;
        body
    } else {
        let body = graph_body(&current, change, now)?;
        let url = format!("{}/me/mailboxSettings", graph::base());
        mail::graph_call(state, account_id, Method::PATCH, &url, Some(&json!({ "automaticRepliesSetting": body })), &[]).await?;
        body
    };
    // As the server has it: it can write a message differently, and the next change starts from that.
    let saved = read(state, account_id, google).await.unwrap_or(saved);
    Ok(parse(&saved, google, now))
}

fn instant(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&Utc))
}

fn stored(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Graph's `{dateTime, timeZone}`. Only UTC is read, which is what it answers in; anything
/// else is left out rather than shown at the wrong time.
fn graph_time(v: &Value) -> Option<DateTime<Utc>> {
    if v["timeZone"].as_str() != Some("UTC") {
        return None;
    }
    chrono::NaiveDateTime::parse_from_str(v["dateTime"].as_str()?, "%Y-%m-%dT%H:%M:%S%.f").ok().map(|d| d.and_utc())
}

fn google_time(v: &Value) -> Option<DateTime<Utc>> {
    let ms = v.as_str().and_then(|s| s.parse().ok()).or_else(|| v.as_i64())?;
    DateTime::from_timestamp_millis(ms).filter(|_| ms > 0)
}

/// One of Graph's enum values: its docs write them with a capital at times.
fn is(v: &Value, value: &str) -> bool {
    v.as_str().is_some_and(|s| s.eq_ignore_ascii_case(value))
}

fn parse(v: &Value, google: bool, now: DateTime<Utc>) -> Settings {
    let text = |k: &str| v[k].as_str().unwrap_or_default();
    let (on, start, end) = if google {
        (v["enableAutoReply"] == true, google_time(&v["startTime"]), google_time(&v["endTime"]))
    } else if is(&v["status"], "scheduled") {
        (true, graph_time(&v["scheduledStartDateTime"]), graph_time(&v["scheduledEndDateTime"]))
    } else {
        (is(&v["status"], "alwaysEnabled"), None, None)
    };
    // Both keep saying it's on after the last day has passed.
    let on = on && end.is_none_or(|e| e > now);
    let (message, external_message, external) = if google {
        let html = text("responseBodyHtml");
        let message = if html.is_empty() { sanitize::lines_to_html(text("responseBodyPlainText")) } else { imported(html) };
        let external = if v["restrictToDomain"] == true {
            Audience::None
        } else if v["restrictToContacts"] == true {
            Audience::Contacts
        } else {
            Audience::All
        };
        (message, None, external)
    } else {
        let message = imported(text("internalReplyMessage"));
        let other = imported(text("externalReplyMessage"));
        // One it doesn't know isn't everyone.
        let external = if is(&v["externalAudience"], "all") {
            Audience::All
        } else if is(&v["externalAudience"], "contactsOnly") {
            Audience::Contacts
        } else {
            Audience::None
        };
        let differs = !blank(&other) && other != message;
        (message, differs.then_some(other), external)
    };
    Settings {
        on,
        start: start.filter(|_| on).map(stored),
        end: end.filter(|_| on).map(stored),
        message: if blank(&message) { String::new() } else { message },
        external_message,
        external,
    }
}

/// The server's message as the editor's. There's nothing to show its pictures from.
fn imported(html: &str) -> String {
    sanitize::map_images(&sanitize::import_draft_html(html), |_| sanitize::Img::Drop)
}

fn blank(html: &str) -> bool {
    sanitize::html_to_text(html).trim().is_empty()
}

/// When it starts and ends, if it's for a while.
fn dates(c: &Change, now: DateTime<Utc>) -> Result<Option<(DateTime<Utc>, DateTime<Utc>)>> {
    let read = |s: &Option<String>| s.as_deref().map(|s| instant(s).ok_or_else(|| AppError::Other("That isn't a date".into()))).transpose();
    match (read(&c.start)?, read(&c.end)?) {
        (None, None) => Ok(None),
        (Some(_), None) => Err(AppError::Other("Choose when it ends too.".into())),
        (start, Some(end)) => {
            let start = start.unwrap_or(now);
            if end <= start || end <= now {
                return Err(AppError::Other("It has to end after it starts, and later than now.".into()));
            }
            Ok(Some((start, end)))
        }
    }
}

/// A message as sent, or what the server has when it wasn't edited.
fn message(edited: &Option<String>, current: &Value) -> String {
    match edited {
        Some(html) if blank(html) => String::new(),
        Some(html) => sanitize::compose_rich(html),
        None => current.as_str().unwrap_or_default().to_string(),
    }
}

fn graph_body(current: &Value, c: &Change, now: DateTime<Utc>) -> Result<Value> {
    let internal = message(&c.message, &current["internalReplyMessage"]);
    let external = if c.same { internal.clone() } else { message(&c.external_message, &current["externalReplyMessage"]) };
    let mut body = json!({ "status": "disabled", "internalReplyMessage": internal, "externalReplyMessage": external });
    // Unless it's changed it goes back as it was, also when this can't show it.
    body["externalAudience"] = if parse(current, false, now).external == c.external && current["externalAudience"].is_string() {
        current["externalAudience"].clone()
    } else {
        json!(match c.external { Audience::None => "none", Audience::Contacts => "contactsOnly", Audience::All => "all" })
    };
    if !c.on {
        return Ok(body);
    }
    if blank(&internal) || (c.external != Audience::None && blank(&external)) {
        return Err(AppError::Other("Write a message first.".into()));
    }
    body["status"] = json!("alwaysEnabled");
    if let Some((start, end)) = dates(c, now)? {
        let time = |t: DateTime<Utc>| json!({ "dateTime": t.format("%Y-%m-%dT%H:%M:%S").to_string(), "timeZone": "UTC" });
        body["status"] = json!("scheduled");
        body["scheduledStartDateTime"] = time(start);
        body["scheduledEndDateTime"] = time(end);
    }
    Ok(body)
}

fn google_body(current: &Value, c: &Change, now: DateTime<Utc>) -> Result<Value> {
    // A PUT replaces everything: what isn't set here (the subject) goes back as it was.
    let mut body = current.clone();
    body["enableAutoReply"] = json!(c.on);
    if let Some(html) = &c.message {
        body["responseBodyHtml"] = json!(message(&Some(html.clone()), &Value::Null));
        body["responseBodyPlainText"] = json!("");
    }
    // Only when it's changed: both can be on.
    if parse(current, true, now).external != c.external {
        body["restrictToDomain"] = json!(c.external == Audience::None);
        body["restrictToContacts"] = json!(c.external == Audience::Contacts);
    }
    if !c.on {
        return Ok(body);
    }
    if ["responseBodyHtml", "responseBodyPlainText"].iter().all(|k| blank(body[*k].as_str().unwrap_or_default())) {
        return Err(AppError::Other("Write a message first.".into()));
    }
    let dates = dates(c, now)?;
    let fields = body.as_object_mut().ok_or_else(|| AppError::Other("Gmail sent something unexpected.".into()))?;
    fields.remove("startTime");
    fields.remove("endTime");
    if let Some((start, end)) = dates {
        fields.insert("startTime".into(), json!(start.timestamp_millis().to_string()));
        fields.insert("endTime".into(), json!(end.timestamp_millis().to_string()));
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        instant("2026-12-18T05:00:00Z").unwrap()
    }

    /// Compared in `set`, not here.
    fn seen() -> Seen {
        Seen { message: String::new(), external_message: None, external: Audience::All }
    }

    fn on(message: Option<&str>) -> Change {
        Change { on: true, start: None, end: None, message: message.map(String::from), same: true, external_message: None, external: Audience::All, seen: seen() }
    }

    #[test]
    fn outlooks_are_read_and_written() {
        let server = json!({
            "status": "scheduled", "externalAudience": "contactsOnly",
            "scheduledStartDateTime": { "dateTime": "2026-12-19T07:00:00.0000000", "timeZone": "UTC" },
            "scheduledEndDateTime": { "dateTime": "2027-01-05T22:00:00.0000000", "timeZone": "UTC" },
            "internalReplyMessage": "<html>\n<body>\n<p>Back on the 6th.</p></body></html>",
            "externalReplyMessage": "<html><body><p>Away.</p></body></html>",
        });
        let s = parse(&server, false, now());
        assert_eq!((s.on, s.start.as_deref(), s.end.as_deref()), (true, Some("2026-12-19T07:00:00Z"), Some("2027-01-05T22:00:00Z")));
        assert_eq!((s.message.as_str(), s.external_message.as_deref(), s.external), ("<p>Back on the 6th.</p>", Some("<p>Away.</p>"), Audience::Contacts));
        // Over: Outlook still says scheduled.
        assert!(!parse(&server, false, instant("2027-01-06T00:00:00Z").unwrap()).on);

        // Turned off without touching the messages: they stay as they were, to the letter.
        let off = Change { on: false, start: None, end: None, message: None, same: false, external_message: None, external: Audience::Contacts, seen: seen() };
        let body = graph_body(&server, &off, now()).unwrap();
        assert_eq!((&body["status"], &body["internalReplyMessage"], &body["externalReplyMessage"]), (&json!("disabled"), &server["internalReplyMessage"], &server["externalReplyMessage"]));

        let mut change = on(Some("<p>Gone fishing<script>x</script></p>"));
        change.end = Some("2026-12-24T00:00:00Z".into());
        let body = graph_body(&server, &change, now()).unwrap();
        assert_eq!(body["scheduledStartDateTime"], json!({ "dateTime": "2026-12-18T05:00:00", "timeZone": "UTC" }), "from now");
        assert_eq!(body["internalReplyMessage"], body["externalReplyMessage"]);
        let s = parse(&body, false, now());
        assert_eq!((s.message.as_str(), s.external_message, s.on), ("<p>Gone fishing</p>", None, true));
    }

    #[test]
    fn gmails_are_read_and_written() {
        let server = json!({ "enableAutoReply": false, "responseSubject": "Away", "responseBodyPlainText": "Back soon\nBill", "restrictToContacts": true, "restrictToDomain": false, "startTime": "1000", "endTime": "2000" });
        let s = parse(&server, true, now());
        assert_eq!((s.on, s.start, s.message.as_str(), s.external), (false, None, "<p>Back soon</p><p>Bill</p>", Audience::Contacts));
        // Turned on as it is: the old dates go, the subject and text stay.
        let body = google_body(&server, &on(None), now()).unwrap();
        assert_eq!(body, json!({ "enableAutoReply": true, "responseSubject": "Away", "responseBodyPlainText": "Back soon\nBill", "restrictToContacts": false, "restrictToDomain": false }));

        let mut change = on(Some("<p>Away</p>"));
        (change.start, change.end) = (Some("2026-12-20T00:00:00Z".into()), Some("2026-12-21T00:00:00Z".into()));
        let body = google_body(&server, &change, now()).unwrap();
        assert_eq!((&body["endTime"], &body["responseBodyPlainText"]), (&json!("1797811200000"), &json!("")));
        assert_eq!(parse(&body, true, now()).start.as_deref(), Some("2026-12-20T00:00:00Z"));
    }

    #[test]
    fn who_gets_a_reply_only_changes_when_you_change_it() {
        // As Graph's documentation writes them.
        let server = json!({ "status": "Scheduled", "externalAudience": "None", "scheduledEndDateTime": { "dateTime": "2027-01-05T22:00:00.0000000", "timeZone": "UTC" }, "internalReplyMessage": "<p>Away</p>" });
        let s = parse(&server, false, now());
        assert_eq!((s.on, s.external), (true, Audience::None));
        assert_eq!(parse(&json!({ "externalAudience": "someNewOne" }), false, now()).external, Audience::None);
        let save = |external| Change { external, ..on(None) };
        assert_eq!(graph_body(&server, &save(Audience::None), now()).unwrap()["externalAudience"], "None");
        let new = json!({ "externalAudience": "someNewOne", "internalReplyMessage": "<p>Away</p>" });
        assert_eq!(graph_body(&new, &save(Audience::None), now()).unwrap()["externalAudience"], "someNewOne");
        assert_eq!(graph_body(&server, &save(Audience::Contacts), now()).unwrap()["externalAudience"], "contactsOnly");
        // Gmail: only contacts who are in the organisation too.
        let both = json!({ "enableAutoReply": true, "responseBodyHtml": "<p>Away</p>", "restrictToContacts": true, "restrictToDomain": true });
        let body = google_body(&both, &save(parse(&both, true, now()).external), now()).unwrap();
        assert_eq!((&body["restrictToContacts"], &body["restrictToDomain"]), (&json!(true), &json!(true)));
        let body = google_body(&both, &save(Audience::All), now()).unwrap();
        assert_eq!((&body["restrictToContacts"], &body["restrictToDomain"]), (&json!(false), &json!(false)));
    }

    #[test]
    fn it_needs_a_message_and_dates_that_make_sense() {
        let error = |c: &Change| (graph_body(&json!({}), c, now()).unwrap_err().to_string(), google_body(&json!({}), c, now()).unwrap_err().to_string());
        assert_eq!(error(&on(Some("<p> </p>"))), ("Write a message first.".into(), "Write a message first.".into()));
        assert_eq!(error(&on(None)).0, "Write a message first.");
        let when = |start: Option<&str>, end: Option<&str>| Change { start: start.map(Into::into), end: end.map(Into::into), ..on(Some("<p>Away</p>")) };
        assert_eq!(error(&when(Some("2026-12-20T00:00:00Z"), None)).1, "Choose when it ends too.");
        for (start, end) in [(Some("2026-12-20T00:00:00Z"), "2026-12-19T00:00:00Z"), (None, "2026-12-17T00:00:00Z")] {
            assert!(error(&when(start, Some(end))).0.starts_with("It has to end after"));
        }
    }
}
