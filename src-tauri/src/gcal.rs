//! Google Calendar, mapped onto the same `events` table as Graph.
//!
//! The account's own (primary) calendar always syncs. Its others, listed in `calendars` once the
//! account lets PeetMail see which there are, sync while they're turned on. The same event can be
//! in several of them under one id, so outside the primary one an event goes by
//! "<calendar>/<event>" here (`localise`), and everything that takes an event's id finds its
//! calendar from it (`event_url`).
//!
//! Sync: the first run lists the rolling window with singleEvents=true (recurring series
//! expanded into instances) and keeps the nextSyncToken; later runs send only that token
//! and get what changed (deleted instances come back with status "cancelled"). A 410 means
//! the token expired: full resync. RSVP patches your attendee entry (sendUpdates=all, so
//! the organiser hears back); quick add creates an event. Invite cards for Gmail come from
//! the invitation's text/calendar part: its UID is looked up with iCalUID.

use std::collections::HashSet;

use reqwest::Method;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use crate::context::Core;

use crate::calendar::{self, EventUpsert, Invite};
use crate::error::{AppError, Result};
use crate::outbox::{NewEvent, Op, Rsvp};
use crate::reminders::Reminders;
use crate::state::AppState;

const DEFAULT_BASE: &str = "https://www.googleapis.com/calendar/v3";
static BASE: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| crate::testenv::get("PEETMAIL_GCAL_URL").unwrap_or_else(|| DEFAULT_BASE.to_string()));

/// The permission it takes (auth::GOOGLE_SCOPES). Google lets you leave out single ones.
pub const SCOPE: &str = "calendar.events";

/// To see which calendars there are. Any of the others will do too.
pub const LIST_SCOPE: &str = "https://www.googleapis.com/auth/calendar.calendarlist.readonly";
const LIST_ENOUGH: [&str; 4] = ["calendar.calendarlist.readonly", "calendar.calendarlist", "calendar.readonly", "calendar"];

/// Of the primary calendar, or another.
fn events_url(calendar: Option<&str>) -> String {
    let id: String = calendar.map_or_else(|| "primary".into(), |c| url::form_urlencoded::byte_serialize(c.as_bytes()).collect());
    format!("{}/calendars/{id}/events", *BASE)
}

/// The calendar in an event's id here, and Google's id of it. Google's have no "/".
fn split_id(id: &str) -> (Option<&str>, &str) {
    id.rsplit_once('/').map_or((None, id), |(calendar, event)| (Some(calendar), event))
}

fn event_url(id: &str) -> String {
    let (calendar, event) = split_id(id);
    format!("{}/{event}", events_url(calendar))
}

/// Gives an event from another calendar than the primary one the ids it goes by here.
fn localise(mut event: Value, calendar: Option<&str>) -> Value {
    if let Some(calendar) = calendar {
        for key in ["id", "recurringEventId"] {
            if let Some(id) = event[key].as_str() {
                event[key] = json!(format!("{calendar}/{id}"));
            }
        }
    }
    event
}

/// Calendar call. A Google account that signed in before calendar access was requested
/// gets "insufficient authentication scopes": say what to do about it.
async fn call(state: &AppState, account_id: i64, method: Method, url: &str, body: Option<&Value>) -> Result<Value> {
    match crate::gmail::call(state, account_id, method, url, body).await {
        Err(AppError::Graph { status: 403, message }) if message.to_ascii_lowercase().contains("insufficient") => Err(AppError::Graph {
            status: 403,
            message: "Google Calendar needs permission: sign in to this Google account again (Settings → Accounts → Add Google account)".into(),
        }),
        other => other,
    }
}

// ---------- parsing ----------

/// RFC 3339 with any offset -> "YYYY-MM-DDTHH:MM:SSZ".
fn to_utc(s: &str) -> Option<String> {
    chrono::DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&chrono::Utc).format("%Y-%m-%dT%H:%M:%SZ").to_string())
}

/// Google's attendee responseStatus -> the Graph vocabulary the UI speaks.
fn response_word(s: &str) -> &'static str {
    match s {
        "accepted" => "accepted",
        "tentative" => "tentativelyAccepted",
        "declined" => "declined",
        _ => "notResponded",
    }
}

pub fn parse_event(v: &Value) -> Option<EventUpsert> {
    let s = |p: &str| v.pointer(p).and_then(Value::as_str).map(String::from);
    let id = s("/id")?;
    let calendar_id = split_id(&id).0.map(String::from);
    let (start_at, end_at, is_all_day) = match (s("/start/dateTime"), s("/start/date")) {
        (Some(st), _) => (to_utc(&st)?, to_utc(&s("/end/dateTime")?)?, false),
        (None, Some(d)) => (d, s("/end/date")?, true),
        _ => return None,
    };
    let attendees: Vec<&Value> = v["attendees"].as_array().map(|a| a.iter().collect()).unwrap_or_default();
    let me = attendees.iter().find(|a| a["self"].as_bool() == Some(true));
    let is_organizer = v.pointer("/organizer/self").and_then(Value::as_bool).unwrap_or(false)
        || me.and_then(|a| a["organizer"].as_bool()).unwrap_or(false);
    let response = match me {
        Some(a) if !is_organizer => Some(response_word(a["responseStatus"].as_str().unwrap_or("needsAction")).to_string()),
        _ if is_organizer => Some("organizer".into()),
        _ => Some("none".into()),
    };
    let attendees_json: Vec<Value> = attendees
        .iter()
        .map(|a| {
            json!({
                "name": a["displayName"],
                "address": a["email"],
                "response": a["responseStatus"].as_str().map(response_word),
                "type": if a["optional"].as_bool() == Some(true) { "optional" } else { "required" },
            })
        })
        .collect();
    let join_url = s("/hangoutLink").or_else(|| {
        v.pointer("/conferenceData/entryPoints")
            .and_then(Value::as_array)
            .and_then(|eps| eps.iter().find(|e| e["entryPointType"] == "video"))
            .and_then(|e| e["uri"].as_str())
            .map(String::from)
    });
    let description = s("/description").unwrap_or_default();
    let preview: String = crate::sanitize::html_to_text(&crate::sanitize::clean_html(&description)).chars().take(255).collect();
    let recurring_master = v.get("recurrence").is_some_and(|r| r.is_array());
    Some(EventUpsert {
        remote_id: id,
        // Somebody else's calendar can keep what's on to itself.
        subject: s("/summary").unwrap_or_else(|| if calendar_id.is_some() && v["visibility"] == "private" { "Busy".into() } else { String::new() }),
        start_at,
        end_at,
        is_all_day,
        location: s("/location").filter(|l| !l.trim().is_empty()),
        organizer_name: s("/organizer/displayName"),
        organizer_address: s("/organizer/email"),
        attendees_json: Value::Array(attendees_json).to_string(),
        response,
        is_organizer,
        is_cancelled: s("/status").as_deref() == Some("cancelled"),
        show_as: Some(if s("/transparency").as_deref() == Some("transparent") { "free" } else { "busy" }.into()),
        join_url,
        web_link: s("/htmlLink"),
        preview,
        event_type: if recurring_master {
            "seriesMaster".into()
        } else if v.get("recurringEventId").is_some() {
            "occurrence".into()
        } else {
            "singleInstance".into()
        },
        series_master_id: s("/recurringEventId"),
        has_details: true,
        reminders: Some(if v.pointer("/reminders/useDefault").and_then(Value::as_bool).unwrap_or(true) {
            Reminders::Default
        } else {
            Reminders::At(popup_minutes(&v["reminders"]["overrides"]))
        }),
        calendar_id,
    })
}

/// The minutes of a list of reminders, without the ones Google emails itself.
fn popup_minutes(list: &Value) -> Vec<i64> {
    list.as_array().into_iter().flatten().filter(|r| r["method"] != "email").filter_map(|r| r["minutes"].as_i64()).collect()
}

// ---------- sync ----------

pub async fn sync_account(app: &Core, state: &AppState, account_id: i64) -> Result<()> {
    sync_calendar(app, state, account_id, None).await?;
    // Trouble with one of the others leaves the rest.
    if let Err(e) = refresh_list(app, state, account_id, false).await {
        log::warn!("the list of google calendars failed for account {account_id}: {}", crate::people::for_log(&e));
    }
    for calendar in state.db.with(|c| others_shown(c, account_id))? {
        if let Err(e) = sync_calendar(app, state, account_id, Some(&calendar)).await {
            log::warn!("one of account {account_id}'s other google calendars failed: {}", crate::people::why(&e));
        }
    }
    Ok(())
}

/// One sync of an account's other calendars at a time: two full ones could each sweep away what
/// only the other has seen.
static SYNCING: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<i64, std::sync::Arc<tokio::sync::Mutex<()>>>>> = std::sync::LazyLock::new(Default::default);

/// Syncs the primary calendar, or another. One that's turned off or goes meanwhile keeps nothing.
pub async fn sync_calendar(app: &Core, state: &AppState, account_id: i64, calendar: Option<&str>) -> Result<()> {
    let turn = calendar.map(|_| SYNCING.lock().expect("calendar sync mutex").entry(account_id).or_default().clone());
    let _turn = match &turn {
        Some(t) => Some(t.lock().await),
        None => None,
    };
    let Some(turned) = state.db.with(|c| turned(c, account_id, calendar))? else { return Ok(()) };
    let stored = state.db.with(|c| calendar::sync_state_of(c, account_id, calendar))?;
    let mut sync = match stored {
        Some(s) if !calendar::window_is_stale(&s.window_start, &s.window_end) => s,
        _ => {
            let (window_start, window_end) = calendar::fresh_window();
            calendar::SyncState { delta_link: None, window_start, window_end }
        }
    };
    let mut restarted = false;
    'full: loop {
        let full = sync.delta_link.is_none();
        let mut seen: HashSet<String> = HashSet::new();
        let mut changed = false;
        let mut page_token: Option<String> = None;
        let mut default_reminders: Option<Vec<i64>> = None;
        loop {
            let mut q: Vec<(&str, String)> = vec![("singleEvents", "true".into()), ("maxResults", "250".into())];
            match &sync.delta_link {
                Some(token) => q.push(("syncToken", token.clone())),
                None => {
                    q.push(("timeMin", sync.window_start.clone()));
                    q.push(("timeMax", sync.window_end.clone()));
                }
            }
            if let Some(p) = &page_token {
                q.push(("pageToken", p.clone()));
            }
            let url = url::Url::parse_with_params(&events_url(calendar), &q).expect("valid url").to_string();
            let page = match call(state, account_id, Method::GET, &url, None).await {
                Ok(p) => p,
                Err(AppError::Graph { status: 410, .. }) if !restarted => {
                    log::warn!("google calendar sync token expired for account {account_id}, resyncing");
                    restarted = true;
                    sync.delta_link = None;
                    continue 'full;
                }
                Err(e) => return Err(e),
            };
            // On every page, whatever changed.
            if page["defaultReminders"].is_array() {
                default_reminders = Some(popup_minutes(&page["defaultReminders"]));
            }
            let items: Vec<Value> = page["items"].as_array().into_iter().flatten().map(|e| localise(e.clone(), calendar)).collect();
            if !items.is_empty() {
                changed = true;
                let on = state.db.with(|c| {
                    let busy = crate::outbox::busy_remote_ids(c, account_id)?;
                    let tx = c.transaction()?;
                    if self::turned(&tx, account_id, calendar)? != Some(turned) {
                        return Ok(false);
                    }
                    for item in &items {
                        let Some(id) = item["id"].as_str() else { continue };
                        if busy.contains(id) {
                            seen.insert(id.to_string());
                            continue;
                        }
                        if item["status"] == "cancelled" {
                            calendar::delete_event(&tx, account_id, id)?;
                        } else if let Some(e) = parse_event(item) {
                            seen.insert(e.remote_id.clone());
                            calendar::forget_outside(&tx, account_id, id)?;
                            calendar::upsert_event(&tx, account_id, &e)?;
                        }
                    }
                    tx.commit()?;
                    Ok(true)
                })?;
                if !on {
                    return Ok(());
                }
            }
            match page["nextPageToken"].as_str() {
                Some(p) => page_token = Some(p.to_string()),
                None => {
                    // Without a token the next sync is a full one again.
                    sync.delta_link = page["nextSyncToken"].as_str().map(String::from);
                    break;
                }
            }
        }
        state.db.with(|c| {
            if self::turned(c, account_id, calendar)? != Some(turned) {
                return Ok(());
            }
            if full {
                changed |= calendar::sweep_unseen(c, account_id, calendar, &seen)?;
            }
            calendar::save_sync_state_of(c, account_id, calendar, &sync)?;
            match &default_reminders {
                Some(minutes) => calendar::save_default_reminders(c, account_id, calendar, minutes),
                None => Ok(()),
            }
        })?;
        if changed {
            let _ = app.emit(calendar::EVENT_CALENDAR_CHANGED, json!({ "accountId": account_id }));
        }
        return Ok(());
    }
}

/// Every event of a calendar in `[from, to)`, for days outside the synced window
/// (calendar::fetch_range) and, with words to look for, searching.
pub async fn list_range(state: &AppState, account_id: i64, calendar: Option<&str>, from: &str, to: &str, query: Option<&str>) -> Result<Vec<EventUpsert>> {
    let mut events = Vec::new();
    let mut page_token: Option<String> = None;
    loop {
        let mut q = vec![("singleEvents", "true"), ("maxResults", if query.is_some() { "2500" } else { "250" }), ("timeMin", from), ("timeMax", to)];
        if let Some(p) = &page_token {
            q.push(("pageToken", p));
        }
        if let Some(words) = query {
            q.push(("q", words));
        }
        let url = url::Url::parse_with_params(&events_url(calendar), &q).expect("valid url").to_string();
        let page = call(state, account_id, Method::GET, &url, None).await?;
        events.extend(page["items"].as_array().into_iter().flatten().filter(|e| e["status"] != "cancelled").filter_map(|e| parse_event(&localise(e.clone(), calendar))));
        match page["nextPageToken"].as_str() {
            // A search with this many answers needs more words, not more pages.
            Some(p) if query.is_none() || events.len() < 10_000 => page_token = Some(p.to_string()),
            _ => return Ok(events),
        }
    }
}

// ---------- the other calendars ----------

/// One of a Google account's calendars, for Settings and the event editor.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Calendar {
    pub account_id: i64,
    pub id: String,
    pub name: String,
    pub color: Option<String>,
    pub primary: bool,
    pub shown: bool,
    /// New events can go in it.
    pub can_edit: bool,
    /// It's the account's own, not one somebody lets it see or manage.
    pub yours: bool,
}

pub fn can_write(role: &str) -> bool {
    matches!(role, "owner" | "writer" | "writerWithoutPrivateAccess")
}

/// How often a calendar was turned on or off, to tell whether what was asked before still counts.
/// None: it's off, or gone. The primary one always syncs.
pub fn turned(conn: &Connection, account_id: i64, calendar: Option<&str>) -> Result<Option<i64>> {
    let Some(calendar) = calendar else { return Ok(Some(0)) };
    Ok(conn.query_row("SELECT turned FROM calendars WHERE account_id = ?1 AND remote_id = ?2 AND shown = 1", params![account_id, calendar], |r| r.get(0)).optional()?)
}

/// The calendars a search is for: those that show. None is the primary one.
pub fn searched(conn: &Connection, account_id: i64) -> Result<Vec<Option<String>>> {
    let off: bool = conn.query_row("SELECT EXISTS (SELECT 1 FROM calendars WHERE account_id = ?1 AND is_primary = 1 AND shown = 0)", [account_id], |r| r.get(0))?;
    Ok((!off).then_some(None).into_iter().chain(others_shown(conn, account_id)?.into_iter().map(Some)).collect())
}

pub fn calendars(conn: &Connection, account_id: i64) -> Result<Vec<Calendar>> {
    let mut stmt = conn.prepare_cached("SELECT remote_id, name, color, is_primary, shown, role, mine FROM calendars WHERE account_id = ?1 ORDER BY is_primary DESC, position")?;
    let rows = stmt.query_map([account_id], |r| {
        let role: String = r.get(5)?;
        Ok(Calendar { account_id, id: r.get(0)?, name: r.get(1)?, color: r.get(2)?, primary: r.get(3)?, shown: r.get(4)?, can_edit: can_write(&role), yours: r.get(6)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The calendars that sync besides the primary one.
pub fn others_shown(conn: &Connection, account_id: i64) -> Result<Vec<String>> {
    let mut stmt = conn.prepare_cached("SELECT remote_id FROM calendars WHERE account_id = ?1 AND shown = 1 AND is_primary = 0 ORDER BY position")?;
    let rows = stmt.query_map([account_id], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Accounts that have the permission by what was asked for, but not by what Google says: it lets
/// you leave out single ones.
static REFUSED: std::sync::LazyLock<std::sync::Mutex<HashSet<i64>>> = std::sync::LazyLock::new(Default::default);

pub fn note_refused(account_id: i64, refused: bool) {
    let mut all = REFUSED.lock().expect("calendar permission mutex");
    if refused {
        all.insert(account_id);
    } else {
        all.remove(&account_id);
    }
}

pub fn was_refused(account_id: i64) -> bool {
    REFUSED.lock().expect("calendar permission mutex").contains(&account_id)
}

/// Whether the account lets PeetMail see which calendars it has, as far as was asked for.
pub async fn can_list(state: &AppState, account_id: i64) -> Result<bool> {
    let scopes = state.stored_scopes(account_id).await?.unwrap_or_default();
    Ok(LIST_ENOUGH.iter().any(|s| crate::auth::has_scope(&scopes, s)))
}

/// The list rarely changes: not asked for with every sync.
const LIST_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);
static LISTED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<i64, std::time::Instant>>> = std::sync::LazyLock::new(Default::default);

/// Brings the list of calendars up to date, if it's been a while (or `now`) and it may be seen.
pub async fn refresh_list(app: &Core, state: &AppState, account_id: i64, now: bool) -> Result<()> {
    let recent = || LISTED.lock().expect("calendar list mutex").get(&account_id).is_some_and(|at| at.elapsed() < LIST_EVERY);
    if (!now && (recent() || was_refused(account_id))) || !can_list(state, account_id).await? {
        return Ok(());
    }
    let mut items = Vec::new();
    let mut page_token: Option<String> = None;
    loop {
        let mut url = format!("{}/users/me/calendarList?maxResults=250", *BASE);
        if let Some(p) = &page_token {
            url.push_str("&pageToken=");
            url.extend(url::form_urlencoded::byte_serialize(p.as_bytes()));
        }
        // Google's own words when it's refused (see `free_busy`).
        let page = match crate::gmail::call(state, account_id, Method::GET, &url, None).await {
            Err(AppError::Graph { status: 403, message }) if message.to_ascii_lowercase().contains("insufficient") => {
                note_refused(account_id, true);
                return Ok(());
            }
            other => other?,
        };
        items.extend(page["items"].as_array().into_iter().flatten().cloned());
        match page["nextPageToken"].as_str() {
            Some(p) => page_token = Some(p.to_string()),
            None => break,
        }
    }
    let changed = state.db.with(|c| {
        let tx = c.transaction()?;
        let before = calendars(&tx, account_id)?;
        let me: String = tx.query_row("SELECT email FROM accounts WHERE id = ?1", [account_id], |r| r.get(0))?;
        store_list(&tx, account_id, &me, &items)?;
        let changed = calendars(&tx, account_id)? != before;
        tx.commit()?;
        Ok(changed)
    })?;
    note_refused(account_id, false);
    LISTED.lock().expect("calendar list mutex").insert(account_id, std::time::Instant::now());
    if changed {
        let _ = app.emit(calendar::EVENT_CALENDAR_CHANGED, json!({ "accountId": account_id }));
    }
    Ok(())
}

/// Keeps the list. One that's new is on here if it's on in Google Calendar; after that it's yours
/// to say. One that's gone takes its events along.
fn store_list(conn: &Connection, account_id: i64, me: &str, items: &[Value]) -> Result<()> {
    let mut there = HashSet::new();
    for (i, item) in items.iter().enumerate() {
        let (Some(id), Some(role)) = (item["id"].as_str(), item["accessRole"].as_str()) else { continue };
        if item["deleted"] == true {
            continue;
        }
        there.insert(id.to_string());
        let primary = item["primary"] == true;
        let name = item["summaryOverride"].as_str().or(item["summary"].as_str()).unwrap_or(id);
        let color = item["backgroundColor"].as_str().filter(|c| c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit()));
        // Everyone who manages a calendar is an "owner"; whose it is, is said apart.
        let mine = primary || role == "owner" && item["dataOwner"].as_str().is_none_or(|o| o.eq_ignore_ascii_case(me));
        let meet = item.pointer("/conferenceProperties/allowedConferenceSolutionTypes").and_then(Value::as_array).map(|a| a.iter().any(|t| t == "hangoutsMeet"));
        conn.execute(
            "INSERT INTO calendars (account_id, remote_id, name, color, role, is_primary, shown, position, mine, meet) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT (account_id, remote_id) DO UPDATE SET name = excluded.name, color = excluded.color, role = excluded.role,
               is_primary = excluded.is_primary, position = excluded.position, mine = excluded.mine, meet = excluded.meet",
            params![account_id, id, name, color, role, primary, primary || item["selected"] == true, i as i64, mine, meet],
        )?;
    }
    for gone in calendars(conn, account_id)?.iter().filter(|c| !there.contains(&c.id)) {
        forget_events(conn, account_id, &gone.id)?;
        conn.execute("DELETE FROM calendars WHERE account_id = ?1 AND remote_id = ?2", params![account_id, gone.id])?;
    }
    Ok(())
}

/// The events of a calendar that no longer syncs. Ones still being created stay until they are.
fn forget_events(conn: &Connection, account_id: i64, calendar: &str) -> Result<()> {
    conn.execute("DELETE FROM events WHERE account_id = ?1 AND calendar_id = ?2 AND remote_id NOT LIKE 'local:%'", params![account_id, calendar])?;
    conn.execute("UPDATE calendars SET delta_link = NULL, window_start = NULL, window_end = NULL WHERE account_id = ?1 AND remote_id = ?2", params![account_id, calendar])?;
    Ok(())
}

fn listed_meet(conn: &Connection, account_id: i64, calendar: Option<&str>) -> Result<Option<bool>> {
    Ok(conn
        .query_row("SELECT meet FROM calendars WHERE account_id = ?1 AND (remote_id = ?2 OR (?2 IS NULL AND is_primary = 1))", params![account_id, calendar], |r| r.get(0))
        .optional()?
        .flatten())
}

/// Accounts whose own calendar turned out not to do Google Meet.
static NO_MEET: std::sync::LazyLock<std::sync::Mutex<HashSet<i64>>> = std::sync::LazyLock::new(Default::default);

/// Marks the answer to a save that Google only took without the Meet link it asked for.
pub const WITHOUT_MEET: &str = "peetmailWithoutMeet";
pub const EVENT_WITHOUT_MEET: &str = "saved-without-meet";

/// Saves an event. Some Workspace domains turn Meet off, and asking for it there fails the whole
/// save: then it goes again without, rather than be lost. A save that fails for something else
/// does so again.
async fn save(state: &AppState, account_id: i64, method: Method, url: &str, mut body: Value, calendar: Option<&str>) -> Result<Value> {
    let asked = body.get("conferenceData").is_some();
    match call(state, account_id, method.clone(), url, Some(&body)).await {
        Err(AppError::Graph { status: 400, message }) if asked => {
            if let Value::Object(b) = &mut body {
                b.remove("conferenceData");
            }
            let mut saved = call(state, account_id, method, url, Some(&body)).await?;
            log::warn!("google calendar: account {account_id}: no Meet link, saved without");
            // "Invalid conference type value."
            if calendar.is_none() && message.to_ascii_lowercase().contains("conference") {
                NO_MEET.lock().expect("meet mutex").insert(account_id);
            }
            saved[WITHOUT_MEET] = json!(true);
            Ok(saved)
        }
        other => other,
    }
}

/// Turns a calendar on or off. The primary one keeps syncing: invitations need it.
pub fn set_shown(conn: &Connection, account_id: i64, calendar: &str, shown: bool) -> Result<()> {
    conn.execute("UPDATE calendars SET shown = ?3, turned = turned + 1 WHERE account_id = ?1 AND remote_id = ?2", params![account_id, calendar, shown])?;
    // Turned on, it starts afresh: a sync that was under way may have left some of it.
    forget_events(conn, account_id, calendar)
}

// ---------- writes (outbox) ----------

fn create_body(e: &NewEvent) -> Value {
    let (start, end) = if e.all_day {
        (json!({ "date": e.start }), json!({ "date": e.end }))
    } else {
        (json!({ "dateTime": e.start, "timeZone": "UTC" }), json!({ "dateTime": e.end, "timeZone": "UTC" }))
    };
    let mut body = json!({ "summary": e.subject, "start": start, "end": end, "transparency": if e.all_day { "transparent" } else { "opaque" } });
    if let Some(l) = &e.location {
        body["location"] = json!(l);
    }
    if let Value::Object(extra) = crate::event_edit::google_body(&e.details) {
        for (k, v) in extra {
            body[k] = v;
        }
    }
    body
}

/// One event, as Google has it now.
pub async fn get_event(state: &AppState, account_id: i64, id: &str) -> Result<Value> {
    Ok(localise(call(state, account_id, Method::GET, &event_url(id), None).await?, split_id(id).0))
}

fn google_status(r: Rsvp) -> &'static str {
    match r {
        Rsvp::Accept => "accepted",
        Rsvp::Tentative => "tentative",
        Rsvp::Decline => "declined",
    }
}

pub async fn execute(state: &AppState, account_id: i64, remote_id: Option<&str>, op: &Op) -> Result<Value> {
    match op {
        // conferenceDataVersion=1: without it Google ignores a Meet request.
        Op::CreateEvent(e) => {
            let calendar = e.calendar.as_deref();
            let made = save(state, account_id, Method::POST, &format!("{}?conferenceDataVersion=1", events_url(calendar)), create_body(e), calendar).await?;
            Ok(localise(made, calendar))
        }
        Op::Respond { response } => {
            let id = remote_id.ok_or_else(|| AppError::Other("RSVP has no event".into()))?;
            let url = event_url(id);
            let event = call(state, account_id, Method::GET, &url, None).await?;
            let mut attendees = event["attendees"].as_array().cloned().unwrap_or_default();
            let Some(me) = attendees.iter_mut().find(|a| a["self"].as_bool() == Some(true)) else {
                return Ok(Value::Null); // not an invitation (your own event): nothing to answer
            };
            me["responseStatus"] = json!(google_status(*response));
            // PATCH replaces the attendee list, so send it whole. sendUpdates tells the organiser.
            call(state, account_id, Method::PATCH, &format!("{url}?sendUpdates=all"), Some(&json!({ "attendees": attendees }))).await
        }
        Op::UpdateEvent { changes } => {
            let id = remote_id.ok_or_else(|| AppError::Other("edit has no event".into()))?;
            // Guests hear about it (Google sends nothing for events without any).
            let url = format!("{}?sendUpdates=all&conferenceDataVersion=1", event_url(id));
            save(state, account_id, Method::PATCH, &url, crate::event_edit::google_body(changes), split_id(id).0).await
        }
        Op::DeleteEvent { cancel, .. } => {
            let id = remote_id.ok_or_else(|| AppError::Other("delete has no event".into()))?;
            let url = format!("{}?sendUpdates={}", event_url(id), if *cancel { "all" } else { "none" });
            call(state, account_id, Method::DELETE, &url, None).await
        }
        _ => Err(AppError::Graph { status: 400, message: "not a calendar operation".into() }),
    }
}

// ---------- full details ----------

pub async fn event_detail(state: &AppState, account_id: i64, remote_id: &str) -> Result<calendar::EventDetail> {
    let v = get_event(state, account_id, remote_id).await?;
    let master_id = v["recurringEventId"].as_str().map(String::from);
    let lines = |ev: &Value| ev["recurrence"].as_array().map(|a| a.iter().filter_map(|l| l.as_str().map(String::from)).collect::<Vec<_>>());
    let start_date = |ev: &Value| {
        ev.pointer("/start/date")
            .and_then(Value::as_str)
            .map(String::from)
            .or_else(|| ev.pointer("/start/dateTime").and_then(Value::as_str).and_then(|d| d.get(..10)).map(String::from))
            .unwrap_or_default()
    };
    let recurrence = match (&master_id, lines(&v)) {
        (_, Some(l)) => crate::recurrence::from_rrule(&l, &start_date(&v)),
        (Some(m), None) => match get_event(state, account_id, m).await {
            Ok(master) => lines(&master).and_then(|l| crate::recurrence::from_rrule(&l, &start_date(&master))),
            Err(e) => {
                log::info!("the series of an event of account {account_id} failed: {}", crate::people::why(&e));
                None
            }
        },
        _ => None,
    };
    // An instance that no longer sits where the series puts it has been changed on its own.
    let moved = master_id.is_some()
        && v.pointer("/originalStartTime/dateTime").and_then(Value::as_str).and_then(to_utc)
            != v.pointer("/start/dateTime").and_then(Value::as_str).and_then(to_utc);
    let reminders = &v["reminders"];
    let use_default = reminders["useDefault"].as_bool().unwrap_or(true);
    let description = v["description"].as_str().unwrap_or_default();
    Ok(calendar::EventDetail {
        // Google descriptions are HTML or plain text with newlines.
        body_html: if description.contains('<') { crate::sanitize::clean_html(description) } else { crate::sanitize::text_to_html(description) },
        recurrence,
        series_master_id: master_id.clone(),
        is_occurrence: master_id.is_some(),
        is_exception: moved,
        reminder_minutes: if use_default {
            None
        } else {
            reminders["overrides"].as_array().into_iter().flatten().filter_map(|o| o["minutes"].as_i64()).min()
        },
        reminder_default: use_default,
        sensitivity: match v["visibility"].as_str() {
            Some("private") => "private",
            Some("confidential") => "confidential",
            _ => "normal",
        }
        .to_string(),
        categories: vec![],
        importance: "normal".into(),
        join_url: None,
        join_provider: None,
    })
}

/// When these people are busy (availability.rs). With Google's own words when it's refused, not
/// `call`'s: the permission that's missing is asked for there.
pub async fn free_busy(state: &AppState, account_id: i64, addresses: &[String], from: &str, to: &str) -> Result<Value> {
    let items: Vec<Value> = addresses.iter().map(|a| json!({ "id": a })).collect();
    crate::gmail::call(state, account_id, Method::POST, &format!("{}/freeBusy", *BASE), Some(&json!({ "timeMin": from, "timeMax": to, "items": items }))).await
}

/// Google Meet, unless the calendar doesn't do it. The list of calendars says so for each, where
/// PeetMail may see it. Asking for the calendar itself takes a permission of its own, so without
/// the list the account's own calendar is taken to have it, as nearly all do, until a save
/// shows otherwise (`save`).
pub fn meeting_solution(state: &AppState, account_id: i64, calendar: Option<&str>) -> Result<Option<String>> {
    let listed = state.db.with(|c| listed_meet(c, account_id, calendar))?;
    let guess = calendar.is_none() && !NO_MEET.lock().expect("meet mutex").contains(&account_id);
    Ok(listed.unwrap_or(guess).then(|| "hangoutsMeet".to_string()))
}

// ---------- invites ----------

/// What an invitation's text/calendar part says.
#[derive(Debug, Clone, PartialEq)]
pub struct Ics {
    pub uid: String,
    /// REQUEST | CANCEL | REPLY | ...
    pub method: String,
    /// For REPLY: the attendee's answer (ACCEPTED / DECLINED / TENTATIVE).
    pub partstat: Option<String>,
    /// For one occurrence of a series: its RECURRENCE-ID as `params:value`
    /// (`TZID=Europe/London:20261110T103000`, `:20261110T103000Z`, `VALUE=DATE:20261110`).
    pub recurrence_id: Option<String>,
}

pub fn parse_ics(text: &str) -> Option<Ics> {
    let unfolded = text.replace("\r\n ", "").replace("\r\n\t", "").replace("\n ", "").replace("\n\t", "");
    let mut method = String::from("PUBLISH");
    let (mut uid, mut partstat, mut recurrence_id, mut in_event) = (None, None, None, false);
    for line in unfolded.lines() {
        let line = line.trim_end_matches('\r');
        let (key, value) = line.split_once(':').unwrap_or((line, ""));
        let name = key.split(';').next().unwrap_or("").to_ascii_uppercase();
        match name.as_str() {
            "METHOD" if !in_event => method = value.trim().to_ascii_uppercase(),
            "BEGIN" if value.eq_ignore_ascii_case("VEVENT") => in_event = true,
            "END" if value.eq_ignore_ascii_case("VEVENT") => break,
            "UID" if in_event && uid.is_none() => uid = Some(value.trim().to_string()),
            "RECURRENCE-ID" if in_event => {
                recurrence_id = Some(format!("{}:{}", key.split_once(';').map_or("", |(_, p)| p), value.trim()));
            }
            "ATTENDEE" if in_event && partstat.is_none() => {
                partstat = key.split(';').find_map(|p| p.to_ascii_uppercase().strip_prefix("PARTSTAT=").map(String::from));
            }
            _ => {}
        }
    }
    Some(Ics { uid: uid.filter(|u| !u.is_empty())?, method, partstat, recurrence_id })
}

fn meeting_type(ics: &Ics) -> &'static str {
    match (ics.method.as_str(), ics.partstat.as_deref()) {
        ("CANCEL", _) => "meetingCancelled",
        ("REPLY", Some("DECLINED")) => "meetingDeclined",
        ("REPLY", Some("TENTATIVE")) => "meetingTentativelyAccepted",
        ("REPLY", _) => "meetingAccepted",
        _ => "meetingRequest",
    }
}

/// Remembers what a message's calendar part said (None: it has none), so opening it again
/// doesn't refetch the message.
pub fn record_invite(conn: &Connection, message_id: i64, ics: Option<&Ics>) -> Result<()> {
    conn.execute(
        "INSERT INTO message_invites (message_id, uid, method, partstat, recurrence_id) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (message_id) DO UPDATE SET uid = excluded.uid, method = excluded.method, partstat = excluded.partstat,
           recurrence_id = excluded.recurrence_id",
        params![message_id, ics.map(|i| &i.uid), ics.map(|i| &i.method), ics.and_then(|i| i.partstat.as_ref()), ics.and_then(|i| i.recurrence_id.as_ref())],
    )?;
    Ok(())
}

/// Some(None): checked, no invitation. None: not checked yet.
fn recorded_invite(conn: &Connection, message_id: i64) -> Result<Option<Option<Ics>>> {
    Ok(conn
        .query_row("SELECT uid, method, partstat, recurrence_id FROM message_invites WHERE message_id = ?1", [message_id], |r| {
            Ok(r.get::<_, Option<String>>(0)?.map(|uid| Ics {
                uid,
                method: r.get::<_, Option<String>>(1).ok().flatten().unwrap_or_default(),
                partstat: r.get(2).ok().flatten(),
                recurrence_id: r.get(3).ok().flatten(),
            }))
        })
        .optional()?)
}

/// Which of the events sharing an invitation's UID it's about. An invitation to one occurrence
/// (RECURRENCE-ID) is about that occurrence, never the series: with no match there's no card,
/// rather than one that answers every meeting. Otherwise the series (or the one event).
fn pick_invite_item<'a>(items: &'a [Value], recurrence_id: Option<&str>) -> Option<&'a Value> {
    let Some(rid) = recurrence_id else {
        return items.iter().find(|i| i.get("recurringEventId").is_none()).or_else(|| items.first());
    };
    let (params, value) = rid.split_once(':').unwrap_or(("", rid));
    let value = value.trim();
    items.iter().filter(|i| i.get("recurringEventId").is_some()).find(|i| {
        if let Some(date) = i.pointer("/originalStartTime/date").and_then(Value::as_str) {
            return date.replace('-', "") == value.get(..8).unwrap_or(value);
        }
        let Some(dt) = i.pointer("/originalStartTime/dateTime").and_then(Value::as_str) else { return false };
        let Ok(start) = chrono::DateTime::parse_from_rfc3339(dt) else { return false };
        if let Some(utc) = value.strip_suffix('Z') {
            return start.with_timezone(&chrono::Utc).format("%Y%m%dT%H%M%S").to_string() == utc;
        }
        // A local time in the organiser's zone: Google gives the original start in that zone too.
        let zone = params.split(';').find_map(|p| p.strip_prefix("TZID="));
        let same_zone = zone.is_none() || zone == i.pointer("/originalStartTime/timeZone").and_then(Value::as_str);
        same_zone && start.format("%Y%m%dT%H%M%S").to_string() == value
    })
}

/// The calendar event behind a Gmail invitation, via the UID in its text/calendar part.
pub async fn invite_for_message(state: &AppState, message_id: i64, account_id: i64, remote_id: &str) -> Result<Option<Invite>> {
    let ics = match state.db.with(|c| recorded_invite(c, message_id))? {
        Some(known) => known,
        None => {
            let ics = crate::gmail::calendar_part(state, account_id, remote_id).await?.as_deref().and_then(parse_ics);
            state.db.with(|c| record_invite(c, message_id, ics.as_ref()))?;
            ics
        }
    };
    let Some(ics) = ics else { return Ok(None) };
    let url = url::Url::parse_with_params(&events_url(None), &[("iCalUID", ics.uid.as_str())]).expect("valid url").to_string();
    let found = call(state, account_id, Method::GET, &url, None).await?;
    let Some(item) = found["items"].as_array().and_then(|items| pick_invite_item(items, ics.recurrence_id.as_deref())) else { return Ok(None) };
    let Some(parsed) = parse_event(item) else { return Ok(None) };
    // Google's start is the series' first day in its own zone (dateTime carries the offset).
    let first_day = item.pointer("/start/dateTime").or_else(|| item.pointer("/start/date")).and_then(Value::as_str).and_then(|s| s.get(..10));
    let lines: Option<Vec<String>> = item["recurrence"].as_array().map(|a| a.iter().filter_map(|l| l.as_str().map(String::from)).collect());
    let recurrence = lines.zip(first_day).and_then(|(l, d)| crate::recurrence::from_rrule(&l, d));
    let (event, next) = state.db.with(|c| {
        let busy = crate::outbox::busy_remote_ids(c, account_id)?;
        if !busy.contains(&parsed.remote_id) || calendar::event_by_remote(c, account_id, &parsed.remote_id)?.is_none() {
            calendar::upsert_event(c, account_id, &parsed)?;
        }
        let event = calendar::event_by_remote(c, account_id, &parsed.remote_id)?.ok_or_else(|| AppError::Other("event vanished".into()))?;
        let next = calendar::next_for_invite(c, account_id, &event)?;
        Ok((event, next))
    })?;
    Ok(Some(Invite {
        meeting_message_type: Some(meeting_type(&ics).into()),
        meeting_request_type: None,
        previous_start: None,
        previous_end: None,
        previous_location: None,
        recurrence,
        event,
        next,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_goes_to_the_calendar_its_id_names() {
        assert!(event_url("abc_1").ends_with("/calendars/primary/events/abc_1"));
        assert!(event_url("en.au#holiday@group.v.calendar.google.com/abc").ends_with("/calendars/en.au%23holiday%40group.v.calendar.google.com/events/abc"));
        let e = json!({ "id": "abc_1", "recurringEventId": "abc" });
        assert_eq!(localise(e.clone(), None), e);
        assert_eq!(localise(e, Some("fam@g")), json!({ "id": "fam@g/abc_1", "recurringEventId": "fam@g/abc" }));
        let day = json!({ "date": "2027-01-26" });
        let parsed = parse_event(&json!({ "id": "sam@x/e", "start": day, "end": day, "visibility": "private" })).unwrap();
        assert_eq!((parsed.calendar_id.as_deref(), parsed.subject.as_str()), (Some("sam@x"), "Busy"));
    }

    fn with_list(items: &[Value], test: impl FnOnce(&mut Connection, i64)) {
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = crate::db::upsert_account(c, "google", "me@gmail.com", None, b"t")?.id;
            store_list(c, a, "me@gmail.com", items)?;
            test(c, a);
            Ok(())
        })
        .unwrap();
    }

    fn list() -> Vec<Value> {
        vec![
            json!({ "id": "me@gmail.com", "summary": "me@gmail.com", "accessRole": "owner", "primary": true, "backgroundColor": "#9fe1e7" }),
            json!({ "id": "fam@g", "summary": "Family", "summaryOverride": "Us", "accessRole": "writer", "selected": true, "backgroundColor": "#16a765" }),
            json!({ "id": "hol@g", "summary": "Holidays", "accessRole": "reader", "selected": true, "backgroundColor": "red; x" }),
            json!({ "id": "old@g", "summary": "Old", "accessRole": "owner" }),
        ]
    }

    #[test]
    fn meet_is_offered_until_google_says_or_shows_otherwise() {
        let db = crate::db::Db::open_in_memory().unwrap();
        let a = db.with(|c| Ok(crate::db::upsert_account(c, "google", "me@gmail.com", None, b"t")?.id)).unwrap();
        let state = AppState::new(db);
        let offers = |calendar: Option<&str>| meeting_solution(&state, a, calendar).unwrap().is_some();
        // The list can't be seen: a guess, for the account's own calendar only.
        assert!(offers(None) && !offers(Some("team@g")));
        let mut all = list();
        all[0]["conferenceProperties"] = json!({ "allowedConferenceSolutionTypes": [] });
        all[1]["conferenceProperties"] = json!({ "allowedConferenceSolutionTypes": ["hangoutsMeet"] });
        state.db.with(|c| store_list(c, a, "me@gmail.com", &all)).unwrap();
        assert!(!offers(None) && offers(Some("fam@g")));
        // A save showed it doesn't (`save`), which the list, once seen, overrules.
        state.db.with(|c| Ok(c.execute("DELETE FROM calendars", [])?)).unwrap();
        NO_MEET.lock().unwrap().insert(a);
        assert!(!offers(None));
        NO_MEET.lock().unwrap().remove(&a);
    }

    #[test]
    fn calendars_start_as_they_are_in_google_then_its_yours_to_say() {
        with_list(&list(), |c, a| {
            let seen: Vec<_> = calendars(c, a).unwrap().into_iter().map(|k| (k.name, k.shown, k.can_edit, k.color)).collect();
            assert_eq!(seen, [
                ("me@gmail.com".to_string(), true, true, Some("#9fe1e7".to_string())),
                ("Us".into(), true, true, Some("#16a765".into())),
                ("Holidays".into(), true, false, None),
                ("Old".into(), false, true, None),
            ]);
            assert_eq!(others_shown(c, a).unwrap(), ["fam@g", "hol@g"]);
            set_shown(c, a, "fam@g", false).unwrap();
            set_shown(c, a, "old@g", true).unwrap();
            store_list(c, a, "me@gmail.com", &list()).unwrap();
            assert_eq!(others_shown(c, a).unwrap(), ["hol@g", "old@g"]);
        });
    }

    #[test]
    fn managing_a_calendar_doesnt_make_it_yours() {
        let of = |id: &str, role: &str, owner: Option<&str>| json!({ "id": id, "summary": id, "accessRole": role, "selected": true, "dataOwner": owner, "conferenceProperties": { "allowedConferenceSolutionTypes": if id == "team@g" { vec!["hangoutsMeet"] } else { vec![] } } });
        with_list(&[of("mine@g", "owner", Some("ME@gmail.com")), of("boss@x", "owner", Some("boss@x")), of("team@g", "writerWithoutPrivateAccess", Some("boss@x"))], |c, a| {
            let all: Vec<_> = calendars(c, a).unwrap().into_iter().map(|k| (k.id, k.yours, k.can_edit)).collect();
            assert_eq!(all, [("mine@g".to_string(), true, true), ("boss@x".into(), false, true), ("team@g".into(), false, true)]);
            assert_eq!((listed_meet(c, a, Some("team@g")).unwrap(), listed_meet(c, a, Some("boss@x")).unwrap(), listed_meet(c, a, None).unwrap()), (Some(true), Some(false), None));
        });
    }

    #[test]
    fn what_was_asked_before_a_calendar_was_turned_off_or_went_doesnt_count() {
        with_list(&list(), |c, a| {
            let asked = turned(c, a, Some("fam@g")).unwrap();
            assert!(asked.is_some());
            set_shown(c, a, "fam@g", false).unwrap();
            assert_eq!(turned(c, a, Some("fam@g")).unwrap(), None);
            set_shown(c, a, "fam@g", true).unwrap();
            assert_ne!(turned(c, a, Some("fam@g")).unwrap(), asked);
            // One that isn't in the list shows nowhere, whatever is left of it.
            let day = json!({ "date": "2027-01-26" });
            calendar::upsert_event(c, a, &parse_event(&json!({ "id": "gone@g/e", "summary": "Left", "start": day, "end": { "date": "2027-01-27" } })).unwrap()).unwrap();
            let e = calendar::event_by_remote(c, a, "gone@g/e").unwrap().unwrap();
            assert_eq!((e.shown, e.yours, e.can_edit), (false, false, false));
            assert!(calendar::search(c, "left").unwrap().is_empty());
            // A search is only for what shows.
            assert_eq!(searched(c, a).unwrap(), [None, Some("fam@g".to_string()), Some("hol@g".into())]);
            set_shown(c, a, "me@gmail.com", false).unwrap();
            assert_eq!(searched(c, a).unwrap(), [Some("fam@g".to_string()), Some("hol@g".into())]);
        });
    }

    #[test]
    fn a_calendar_turned_off_or_gone_takes_its_events_along_and_no_others() {
        with_list(&list(), |c, a| {
            let day = json!({ "date": "2027-01-26" });
            // One event that's in three calendars.
            let put = |c: &Connection| {
                for calendar in [None, Some("fam@g"), Some("hol@g")] {
                    calendar::upsert_event(c, a, &parse_event(&localise(json!({ "id": "e", "summary": "Picnic", "start": day, "end": { "date": "2027-01-27" } }), calendar)).unwrap()).unwrap();
                }
            };
            let shown = |c: &Connection| -> Vec<(String, bool, bool)> { calendar::list_events(c, "2027-01-26T00:00:00Z", "2027-01-27T00:00:00Z", "2027-01-26", "2027-01-27").unwrap().into_iter().map(|e| (e.calendar_name.unwrap_or_default(), e.yours, e.can_edit)).collect() };
            put(c);
            let mut all = shown(c);
            all.sort();
            assert_eq!(all, [("Holidays".to_string(), false, false), ("Us".into(), false, true), ("me@gmail.com".into(), true, true)]);
            set_shown(c, a, "hol@g", false).unwrap();
            assert_eq!(shown(c).len(), 2);
            store_list(c, a, "me@gmail.com", &list()[..1]).unwrap();
            assert_eq!(shown(c), [("me@gmail.com".to_string(), true, true)]);
            // A full sync of one calendar leaves the others alone.
            store_list(c, a, "me@gmail.com", &list()).unwrap();
            put(c);
            calendar::sweep_unseen(c, a, Some("fam@g"), &HashSet::new()).unwrap();
            assert_eq!(shown(c).len(), 2);
            calendar::sweep_unseen(c, a, None, &HashSet::new()).unwrap();
            assert_eq!(shown(c), [("Holidays".to_string(), false, false)]);
        });
    }

    #[test]
    fn a_new_event_in_another_calendar_is_there_under_its_id_once_made() {
        with_list(&list(), |c, a| {
            let new = NewEvent { subject: "Picnic".into(), start: "2027-01-26".into(), end: "2027-01-27".into(), all_day: true, location: None, time_zone: "UTC".into(), calendar: Some("fam@g".into()), details: Default::default() };
            let placeholder = calendar::create(c, a, &new, ("me@gmail.com", None)).unwrap();
            assert_eq!(placeholder.calendar_name.as_deref(), Some("Us"));
            let made = localise(json!({ "kind": "calendar#event", "id": "e9", "summary": "Picnic", "start": { "date": "2027-01-26" }, "end": { "date": "2027-01-27" } }), Some("fam@g"));
            calendar::finish_create(c, a, &placeholder.remote_id, &made).unwrap();
            let e = calendar::event_by_remote(c, a, "fam@g/e9").unwrap().unwrap();
            assert_eq!((e.calendar_id.as_deref(), e.can_edit, e.yours), (Some("fam@g"), true, false));
        });
    }

    #[test]
    fn reads_the_reminders_google_leaves_to_us() {
        let reminders = |r: Value| {
            let start = json!({ "dateTime": "2026-10-28T09:00:00+10:00" });
            parse_event(&json!({ "id": "e", "start": start, "end": start, "reminders": r })).unwrap().reminders.unwrap()
        };
        assert_eq!(reminders(json!({ "useDefault": true })), Reminders::Default);
        let own = json!([{ "method": "popup", "minutes": 1440 }, { "method": "email", "minutes": 60 }, { "method": "popup", "minutes": 10 }]);
        assert_eq!(reminders(json!({ "useDefault": false, "overrides": own })), Reminders::At(vec![1440, 10]), "Google sends the email itself");
        assert_eq!(reminders(json!({ "useDefault": false })), Reminders::At(vec![]));
    }

    #[test]
    fn parses_events_invitations_series_and_all_day() {
        let invite = json!({
            "kind": "calendar#event", "id": "ev1", "status": "confirmed", "summary": "Team lunch", "location": "Café",
            "htmlLink": "https://calendar.google.com/event?eid=1", "hangoutLink": "https://meet.google.com/abc",
            "start": { "dateTime": "2026-10-28T12:00:00+11:00" }, "end": { "dateTime": "2026-10-28T13:00:00+11:00" },
            "organizer": { "email": "kim@x", "displayName": "Kim" },
            "attendees": [
                { "email": "kim@x", "organizer": true, "responseStatus": "accepted" },
                { "email": "me@gmail.com", "self": true, "responseStatus": "needsAction" }
            ],
            "description": "<b>Bring</b> ideas"
        });
        let e = parse_event(&invite).unwrap();
        assert_eq!((e.start_at.as_str(), e.end_at.as_str()), ("2026-10-28T01:00:00Z", "2026-10-28T02:00:00Z"));
        assert_eq!(e.response.as_deref(), Some("notResponded"));
        assert!(!e.is_organizer);
        assert_eq!(e.join_url.as_deref(), Some("https://meet.google.com/abc"));
        assert_eq!(e.preview, "Bring ideas");
        assert_eq!(e.show_as.as_deref(), Some("busy"));

        let mine = json!({ "id": "ev2", "summary": "Dentist", "start": { "date": "2026-11-02" }, "end": { "date": "2026-11-03" },
            "organizer": { "email": "me@gmail.com", "self": true }, "transparency": "transparent" });
        let e = parse_event(&mine).unwrap();
        assert!(e.is_all_day && e.is_organizer);
        assert_eq!((e.start_at.as_str(), e.response.as_deref(), e.show_as.as_deref()), ("2026-11-02", Some("organizer"), Some("free")));

        let instance = json!({ "id": "yoga_20261029T070000Z", "recurringEventId": "yoga", "summary": "Yoga",
            "start": { "dateTime": "2026-10-29T07:00:00Z" }, "end": { "dateTime": "2026-10-29T08:00:00Z" } });
        let e = parse_event(&instance).unwrap();
        assert_eq!((e.event_type.as_str(), e.series_master_id.as_deref()), ("occurrence", Some("yoga")));
        let master = json!({ "id": "yoga", "recurrence": ["RRULE:FREQ=WEEKLY"], "summary": "Yoga",
            "start": { "dateTime": "2026-10-01T07:00:00Z" }, "end": { "dateTime": "2026-10-01T08:00:00Z" } });
        assert_eq!(parse_event(&master).unwrap().event_type, "seriesMaster");
    }

    #[test]
    fn reads_the_uid_and_method_of_an_invitation() {
        let ics = "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VTIMEZONE\r\nTZID:X\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:lunch-1\r\n 23@google.com\r\nATTENDEE;CN=Me;PARTSTAT=NEEDS-ACTION:mailto:me@gmail.com\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        assert_eq!(parse_ics(ics), Some(Ics { uid: "lunch-123@google.com".into(), method: "REQUEST".into(), partstat: Some("NEEDS-ACTION".into()), recurrence_id: None }));
        let i = parse_ics(&ics.replace("METHOD:REQUEST", "METHOD:CANCEL")).unwrap();
        assert_eq!(meeting_type(&i), "meetingCancelled");
        let r = parse_ics(&ics.replace("METHOD:REQUEST", "METHOD:REPLY").replace("NEEDS-ACTION", "DECLINED")).unwrap();
        assert_eq!(meeting_type(&r), "meetingDeclined");
        assert_eq!(parse_ics("BEGIN:VCALENDAR\r\nEND:VCALENDAR"), None);
    }

    #[test]
    fn an_invitation_to_one_occurrence_finds_that_occurrence_never_the_series() {
        let ics = |rid: &str| format!("BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:standup@google.com\r\n{rid}END:VEVENT\r\nEND:VCALENDAR\r\n");
        assert_eq!(parse_ics(&ics("")).unwrap().recurrence_id, None);
        let rid = parse_ics(&ics("RECURRENCE-ID;TZID=Australia/Sydney:20261110T103000\r\n")).unwrap().recurrence_id;
        assert_eq!(rid.as_deref(), Some("TZID=Australia/Sydney:20261110T103000"));

        let master = json!({ "id": "standup", "recurrence": ["RRULE:FREQ=WEEKLY"] });
        let moved = json!({ "id": "standup_20261109T233000Z", "recurringEventId": "standup",
            "originalStartTime": { "dateTime": "2026-11-10T10:30:00+11:00", "timeZone": "Australia/Sydney" } });
        let items = [master.clone(), moved.clone()];
        assert_eq!(pick_invite_item(&items, None), Some(&master));
        assert_eq!(pick_invite_item(&items, rid.as_deref()), Some(&moved));
        assert_eq!(pick_invite_item(&items, Some(":20261109T233000Z")), Some(&moved));
        // Another occurrence, or one Google didn't list: no card, rather than answering the series.
        assert_eq!(pick_invite_item(&items, Some("TZID=Australia/Sydney:20261117T103000")), None);
        assert_eq!(pick_invite_item(&[master], rid.as_deref()), None);
        let day = json!({ "id": "leave_20261110", "recurringEventId": "leave", "originalStartTime": { "date": "2026-11-10" } });
        assert_eq!(pick_invite_item(std::slice::from_ref(&day), Some("VALUE=DATE:20261110")), Some(&day));
    }

    #[test]
    fn create_bodies() {
        let e = NewEvent { subject: "Lunch".into(), start: "2026-10-30T02:00:00Z".into(), end: "2026-10-30T02:30:00Z".into(), all_day: false, location: None, time_zone: "UTC".into(), calendar: None, details: Default::default() };
        assert_eq!(create_body(&e)["start"], json!({ "dateTime": "2026-10-30T02:00:00Z", "timeZone": "UTC" }));
        let d = NewEvent { start: "2026-11-06".into(), end: "2026-11-07".into(), all_day: true, location: Some("Home".into()), ..e };
        let b = create_body(&d);
        assert_eq!((b["start"].clone(), b["location"].clone(), b["transparency"].clone()), (json!({ "date": "2026-11-06" }), json!("Home"), json!("transparent")));
    }
}
