//! Calendar: delta sync of `calendarView` over a rolling window, and event queries.
//!
//! `calendarView` returns occurrences (recurring series arrive expanded), which is what a
//! day/week view needs. Times are requested in UTC (`Prefer: outlook.timezone="UTC"`);
//! timed events are stored as UTC instants, all-day events as plain dates.

use std::collections::HashSet;

use chrono::{Duration, NaiveDate, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use crate::context::Core;
use url::Url;

use crate::error::{AppError, Result};
use crate::graph::{self, PREFER_IMMUTABLE};
use crate::mail;
use crate::reminders::Reminders;
use crate::state::AppState;

pub const EVENT_CALENDAR_CHANGED: &str = "calendar-changed";

/// The synced window around today.
const WINDOW_BACK_DAYS: i64 = 30;
const WINDOW_AHEAD_DAYS: i64 = 120;
/// Start over with a fresh window once the current one covers less than this around today.
const MIN_BACK_DAYS: i64 = 14;
const MIN_AHEAD_DAYS: i64 = 90;

const PREFER_UTC: &str = r#"outlook.timezone="UTC""#;
const PAGE_SIZE: &str = "odata.maxpagesize=100";

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub id: i64,
    pub account_id: i64,
    pub remote_id: String,
    pub subject: String,
    /// UTC ISO instant, or YYYY-MM-DD for all-day events.
    pub start_at: String,
    /// Exclusive end: UTC ISO instant, or YYYY-MM-DD for all-day events.
    pub end_at: String,
    pub is_all_day: bool,
    pub location: Option<String>,
    pub organizer_name: Option<String>,
    pub organizer_address: Option<String>,
    pub attendees: Value,
    pub response: Option<String>,
    pub is_organizer: bool,
    pub is_cancelled: bool,
    pub show_as: Option<String>,
    /// The online meeting's join link: the one the service marked, else one found in the
    /// location or preview (a Teams link pasted into the location, external invites).
    pub join_url: Option<String>,
    /// "Microsoft Teams", "Zoom", "Google Meet", "Webex" or "Online meeting".
    pub join_provider: Option<String>,
    pub web_link: Option<String>,
    pub preview: String,
    /// singleInstance | occurrence | exception (series masters are never listed).
    pub event_type: String,
    /// The series this occurrence belongs to.
    pub series_master_id: Option<String>,
    /// Another of a Google account's calendars than its own, which is None.
    pub calendar_id: Option<String>,
    pub calendar_name: Option<String>,
    /// #rrggbb
    pub calendar_color: Option<String>,
    /// Its calendar is turned on.
    pub shown: bool,
    /// Its calendar is your own, so it takes up your time and its invitations are to you.
    pub yours: bool,
    /// Its calendar lets you change what's in it.
    pub can_edit: bool,
}

/// An event as parsed from Graph (no local id yet).
#[derive(Debug, Clone, PartialEq)]
pub struct EventUpsert {
    pub remote_id: String,
    pub subject: String,
    pub start_at: String,
    pub end_at: String,
    pub is_all_day: bool,
    pub location: Option<String>,
    pub organizer_name: Option<String>,
    pub organizer_address: Option<String>,
    pub attendees_json: String,
    pub response: Option<String>,
    pub is_organizer: bool,
    pub is_cancelled: bool,
    pub show_as: Option<String>,
    pub join_url: Option<String>,
    pub web_link: Option<String>,
    pub preview: String,
    /// singleInstance | occurrence | exception | seriesMaster
    pub event_type: String,
    pub series_master_id: Option<String>,
    /// False for bare items (only id/start/end, e.g. occurrences of a series): their details
    /// come from the series master, or are fetched separately.
    pub has_details: bool,
    /// None: not said (bare items).
    pub reminders: Option<Reminders>,
    /// See `Event::calendar_id`.
    pub calendar_id: Option<String>,
}

// ---------- parsing ----------

/// "2026-10-27T03:00:00.0000000" (+ timeZone "UTC") -> "2026-10-27T03:00:00Z".
fn utc_instant(v: &Value) -> Option<String> {
    let dt = v.get("dateTime")?.as_str()?;
    let tz = v.get("timeZone").and_then(Value::as_str).unwrap_or("UTC");
    if tz != "UTC" {
        log::warn!("event time in {tz}, expected UTC; treating as UTC");
    }
    let base = dt.split('.').next()?.trim_end_matches('Z');
    (base.len() == 19).then(|| format!("{base}Z"))
}

fn date_part(v: &Value) -> Option<String> {
    let dt = v.get("dateTime")?.as_str()?;
    NaiveDate::parse_from_str(dt.get(..10)?, "%Y-%m-%d").ok().map(|d| d.to_string())
}

pub fn parse_event(v: &Value) -> Option<EventUpsert> {
    let s = |p: &str| v.pointer(p).and_then(Value::as_str).map(String::from);
    // Bare delta items carry neither; every full event has at least an organizer.
    let has_details = v.get("subject").is_some() || v.get("organizer").is_some();
    let is_all_day = v.get("isAllDay").and_then(Value::as_bool).unwrap_or(false);
    let (start_at, end_at) = if is_all_day {
        (date_part(&v["start"])?, date_part(&v["end"])?)
    } else {
        (utc_instant(&v["start"])?, utc_instant(&v["end"])?)
    };
    let attendees: Vec<Value> = v["attendees"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| {
            json!({
                "name": a.pointer("/emailAddress/name"),
                "address": a.pointer("/emailAddress/address"),
                "response": a.pointer("/status/response"),
                "type": a.get("type"),
            })
        })
        .collect();
    Some(EventUpsert {
        remote_id: s("/id")?,
        subject: s("/subject").unwrap_or_default(),
        start_at,
        end_at,
        is_all_day,
        location: s("/location/displayName").filter(|l| !l.trim().is_empty()),
        organizer_name: s("/organizer/emailAddress/name"),
        organizer_address: s("/organizer/emailAddress/address"),
        attendees_json: Value::Array(attendees).to_string(),
        response: s("/responseStatus/response"),
        is_organizer: v.get("isOrganizer").and_then(Value::as_bool).unwrap_or(false),
        is_cancelled: v.get("isCancelled").and_then(Value::as_bool).unwrap_or(false),
        show_as: s("/showAs"),
        join_url: s("/onlineMeeting/joinUrl"),
        web_link: s("/webLink"),
        preview: s("/bodyPreview").unwrap_or_default(),
        event_type: s("/type").unwrap_or_else(|| "singleInstance".into()),
        series_master_id: s("/seriesMasterId"),
        has_details,
        reminders: v.get("isReminderOn").and_then(Value::as_bool).map(|on| {
            Reminders::At(if on { vec![v["reminderMinutesBeforeStart"].as_i64().unwrap_or(15)] } else { vec![] })
        }),
        calendar_id: None,
    })
}

// ---------- storage ----------

/// Inserts or updates an event. A bare item (no details) updates times and type but never
/// wipes details already stored for that event.
pub fn upsert_event(conn: &Connection, account_id: i64, e: &EventUpsert) -> Result<()> {
    conn.execute(
        "INSERT INTO events (account_id, remote_id, subject, start_at, end_at, is_all_day, location, organizer_name,
                             organizer_address, attendees_json, response, is_organizer, is_cancelled, show_as,
                             join_url, web_link, preview, event_type, series_master_id, has_details,
                             reminders, calendar_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)
         ON CONFLICT (account_id, remote_id) DO UPDATE SET
           start_at = excluded.start_at, end_at = excluded.end_at, is_all_day = excluded.is_all_day,
           is_cancelled = excluded.is_cancelled, event_type = excluded.event_type,
           series_master_id = COALESCE(excluded.series_master_id, series_master_id),
           subject           = CASE WHEN excluded.has_details THEN excluded.subject ELSE subject END,
           location          = CASE WHEN excluded.has_details THEN excluded.location ELSE location END,
           organizer_name    = CASE WHEN excluded.has_details THEN excluded.organizer_name ELSE organizer_name END,
           organizer_address = CASE WHEN excluded.has_details THEN excluded.organizer_address ELSE organizer_address END,
           attendees_json    = CASE WHEN excluded.has_details THEN excluded.attendees_json ELSE attendees_json END,
           response          = CASE WHEN excluded.has_details THEN excluded.response ELSE response END,
           is_organizer      = CASE WHEN excluded.has_details THEN excluded.is_organizer ELSE is_organizer END,
           show_as           = CASE WHEN excluded.has_details THEN excluded.show_as ELSE show_as END,
           join_url          = CASE WHEN excluded.has_details THEN excluded.join_url ELSE join_url END,
           web_link          = CASE WHEN excluded.has_details THEN excluded.web_link ELSE web_link END,
           preview           = CASE WHEN excluded.has_details THEN excluded.preview ELSE preview END,
           reminders         = COALESCE(excluded.reminders, reminders),
           has_details       = MAX(has_details, excluded.has_details)",
        params![
            account_id, e.remote_id, e.subject, e.start_at, e.end_at, e.is_all_day, e.location, e.organizer_name,
            e.organizer_address, e.attendees_json, e.response, e.is_organizer, e.is_cancelled, e.show_as,
            e.join_url, e.web_link, e.preview, e.event_type, e.series_master_id, e.has_details,
            e.reminders.as_ref().map(Reminders::stored), e.calendar_id
        ],
    )?;
    Ok(())
}

/// Events whose details still need fetching: series masters that bare occurrences point at
/// but we don't have, and bare items that aren't part of a series. One synced before its
/// reminder was kept counts as missing it.
fn missing_details(conn: &Connection, account_id: i64, limit: i64) -> Result<Vec<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id FROM (
           SELECT DISTINCT e.series_master_id AS id FROM events e
           WHERE e.account_id = ?1 AND e.has_details = 0 AND e.series_master_id IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM events m WHERE m.account_id = ?1 AND m.remote_id = e.series_master_id AND m.has_details = 1
                               AND m.reminders IS NOT NULL)
           UNION
           SELECT remote_id FROM events WHERE account_id = ?1 AND series_master_id IS NULL
             AND (has_details = 0 OR (reminders IS NULL AND event_type <> 'seriesMaster' AND remote_id NOT LIKE 'local:%'))
         ) LIMIT ?2",
    )?;
    let ids = stmt.query_map(params![account_id, limit], |r| r.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

pub fn delete_event(conn: &Connection, account_id: i64, remote_id: &str) -> Result<()> {
    conn.execute("DELETE FROM events WHERE account_id = ?1 AND remote_id = ?2", params![account_id, remote_id])?;
    Ok(())
}

const EVENT_COLS: &str = "id, account_id, remote_id, subject, start_at, end_at, is_all_day, location, organizer_name,
    organizer_address, attendees_json, response, is_organizer, is_cancelled, show_as, join_url, web_link, preview,
    event_type, series_master_id, calendar_id";
/// What event_view adds of the calendar it's in.
const CALENDAR_COLS: &str = "calendar_name, calendar_color, calendar_role, calendar_mine, calendar_shown";
/// The same for a series itself, which isn't in the view.
const NO_CALENDAR: &str = "NULL, NULL, 'owner', 1, 1";

fn event_from_row(r: &rusqlite::Row) -> rusqlite::Result<Event> {
    let attendees: String = r.get(10)?;
    let location: Option<String> = r.get(7)?;
    let preview: String = r.get(17)?;
    let role: String = r.get(23)?;
    // Found at read time, so events synced before this existed get it too.
    let join_url = r
        .get::<_, Option<String>>(15)?
        .or_else(|| location.as_deref().and_then(crate::meeting_links::find))
        .or_else(|| crate::meeting_links::find(&preview));
    let join_provider = join_url.as_deref().map(|u| crate::meeting_links::provider_name(u).to_string());
    Ok(Event {
        id: r.get(0)?,
        account_id: r.get(1)?,
        remote_id: r.get(2)?,
        subject: r.get(3)?,
        start_at: r.get(4)?,
        end_at: r.get(5)?,
        is_all_day: r.get(6)?,
        location,
        organizer_name: r.get(8)?,
        organizer_address: r.get(9)?,
        attendees: serde_json::from_str(&attendees).unwrap_or_default(),
        response: r.get(11)?,
        is_organizer: r.get(12)?,
        is_cancelled: r.get(13)?,
        show_as: r.get(14)?,
        join_url,
        join_provider,
        web_link: r.get(16)?,
        preview,
        event_type: r.get(18)?,
        series_master_id: r.get(19)?,
        yours: r.get(24)?,
        can_edit: crate::gcal::can_write(&role),
        calendar_id: r.get(20)?,
        calendar_name: r.get(21)?,
        calendar_color: r.get(22)?,
        shown: r.get(25)?,
    })
}

/// Events overlapping a range. Timed events are compared on UTC instants `[from, to)`;
/// all-day events on local dates `[from_date, to_date)`, so they land on the right day
/// in any time zone. Cancelled events are excluded.
pub fn list_events(conn: &Connection, from: &str, to: &str, from_date: &str, to_date: &str) -> Result<Vec<Event>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {EVENT_COLS}, {CALENDAR_COLS} FROM event_view
         WHERE is_cancelled = 0 AND (
           (is_all_day = 0 AND start_at < ?2 AND end_at > ?1) OR
           (is_all_day = 1 AND start_at < ?4 AND end_at > ?3))
         ORDER BY is_all_day DESC, start_at, end_at DESC"
    ))?;
    let rows = stmt.query_map(params![from, to, from_date, to_date], event_from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// An event by id, series masters included: event_view leaves them out of listings, but a
/// recurring invite's event is the master (the invite card shows and answers the series).
pub fn event_by_remote(conn: &Connection, account_id: i64, remote_id: &str) -> Result<Option<Event>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {EVENT_COLS}, {CALENDAR_COLS} FROM event_view WHERE account_id = ?1 AND remote_id = ?2
                 UNION ALL
                 SELECT {EVENT_COLS}, {NO_CALENDAR} FROM events WHERE account_id = ?1 AND remote_id = ?2 AND event_type = 'seriesMaster'"
            ),
            params![account_id, remote_id],
            event_from_row,
        )
        .optional()?)
}

/// A series' next occurrence (not yet over) in the cached calendar.
pub fn next_occurrence(conn: &Connection, account_id: i64, master_id: &str, now: &str) -> Result<Option<Event>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {EVENT_COLS}, {CALENDAR_COLS} FROM event_view WHERE account_id = ?1 AND series_master_id = ?2 AND end_at > ?3
                 ORDER BY start_at LIMIT 1"
            ),
            params![account_id, master_id, now],
            event_from_row,
        )
        .optional()?)
}

/// What an invite's sidebar shows for its event: a series' next meeting, if one is cached.
pub(crate) fn next_for_invite(conn: &Connection, account_id: i64, event: &Event) -> Result<Option<Event>> {
    if event.event_type != "seriesMaster" {
        return Ok(None);
    }
    next_occurrence(conn, account_id, &event.remote_id, &chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string())
}

pub(crate) struct SyncState {
    /// Graph delta link, or Google's sync token.
    pub delta_link: Option<String>,
    pub window_start: String,
    pub window_end: String,
}

impl SyncState {
    /// Whether an event is in the synced window. Its ends are midnights, UTC. An all-day event is
    /// on the days of the calendar's own time zone, so one at an end counts as outside: delta may
    /// not have it.
    fn has(&self, all_day: bool, start: &str, end: &str) -> bool {
        let (from, to) = (self.window_start.as_str(), self.window_end.as_str());
        let day = |at: &str| at.chars().take(10).collect::<String>();
        if all_day { start < day(to).as_str() && end > day(from).as_str() } else { start < to && end > from }
    }
}

/// Of the account's own calendar, or another of a Google account's.
pub(crate) fn sync_state_of(conn: &Connection, account_id: i64, calendar: Option<&str>) -> Result<Option<SyncState>> {
    let Some(calendar) = calendar else { return sync_state(conn, account_id) };
    Ok(conn
        .query_row(
            "SELECT delta_link, window_start, window_end FROM calendars WHERE account_id = ?1 AND remote_id = ?2 AND window_start IS NOT NULL",
            params![account_id, calendar],
            |r| Ok(SyncState { delta_link: r.get(0)?, window_start: r.get(1)?, window_end: r.get(2)? }),
        )
        .optional()?)
}

pub(crate) fn save_sync_state_of(conn: &Connection, account_id: i64, calendar: Option<&str>, s: &SyncState) -> Result<()> {
    let Some(calendar) = calendar else { return save_sync_state(conn, account_id, s) };
    conn.execute(
        "UPDATE calendars SET delta_link = ?3, window_start = ?4, window_end = ?5 WHERE account_id = ?1 AND remote_id = ?2",
        params![account_id, calendar, s.delta_link, s.window_start, s.window_end],
    )?;
    Ok(())
}

pub(crate) fn sync_state(conn: &Connection, account_id: i64) -> Result<Option<SyncState>> {
    Ok(conn
        .query_row(
            "SELECT delta_link, window_start, window_end FROM calendar_sync WHERE account_id = ?1",
            [account_id],
            |r| Ok(SyncState { delta_link: r.get(0)?, window_start: r.get(1)?, window_end: r.get(2)? }),
        )
        .optional()?)
}

pub(crate) fn save_sync_state(conn: &Connection, account_id: i64, s: &SyncState) -> Result<()> {
    conn.execute(
        "INSERT INTO calendar_sync (account_id, delta_link, window_start, window_end) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (account_id) DO UPDATE SET delta_link = excluded.delta_link,
           window_start = excluded.window_start, window_end = excluded.window_end",
        params![account_id, s.delta_link, s.window_start, s.window_end],
    )?;
    Ok(())
}

/// The reminders Google events get unless they set their own, in minutes before the start.
pub(crate) fn save_default_reminders(conn: &Connection, account_id: i64, calendar: Option<&str>, minutes: &[i64]) -> Result<()> {
    let minutes = json!(minutes).to_string();
    match calendar {
        None => conn.execute("UPDATE calendar_sync SET default_reminders = ?2 WHERE account_id = ?1", params![account_id, minutes])?,
        Some(id) => conn.execute("UPDATE calendars SET default_reminders = ?3 WHERE account_id = ?1 AND remote_id = ?2", params![account_id, id, minutes])?,
    };
    Ok(())
}

// ---------- sync ----------

pub(crate) fn fresh_window() -> (String, String) {
    let today = Utc::now().date_naive();
    let fmt = |d: NaiveDate| format!("{d}T00:00:00Z");
    (fmt(today - Duration::days(WINDOW_BACK_DAYS)), fmt(today + Duration::days(WINDOW_AHEAD_DAYS)))
}

/// True when the stored window no longer covers enough around today.
pub(crate) fn window_is_stale(start: &str, end: &str) -> bool {
    let now = Utc::now();
    let parse = |s: &str| chrono::DateTime::parse_from_rfc3339(s).map(|d| d.with_timezone(&Utc));
    match (parse(start), parse(end)) {
        (Ok(s), Ok(e)) => s > now - Duration::days(MIN_BACK_DAYS) || e < now + Duration::days(MIN_AHEAD_DAYS),
        _ => true,
    }
}

fn initial_url(start: &str, end: &str) -> String {
    let base = format!("{}/me/calendarView/delta", graph::base());
    Url::parse_with_params(&base, &[("startDateTime", start), ("endDateTime", end)]).expect("valid url").to_string()
}

/// Brings the account's events up to date. A full sync (first run, new window, or an
/// expired delta link) sweeps away events the server no longer reports.
pub async fn sync_account(app: &Core, state: &AppState, account_id: i64) -> Result<()> {
    let stored = state.db.with(|c| sync_state(c, account_id))?;
    let mut sync = match stored {
        Some(s) if !window_is_stale(&s.window_start, &s.window_end) => s,
        _ => {
            let (window_start, window_end) = fresh_window();
            SyncState { delta_link: None, window_start, window_end }
        }
    };

    let mut restarted = false;
    'full: loop {
        let full = sync.delta_link.is_none();
        let mut url = sync.delta_link.clone().unwrap_or_else(|| initial_url(&sync.window_start, &sync.window_end));
        let mut seen: HashSet<String> = HashSet::new();
        let mut changed = false;
        loop {
            let page = match mail::graph_call(state, account_id, reqwest::Method::GET, &url, None, &[PREFER_IMMUTABLE, PREFER_UTC, PAGE_SIZE]).await {
                Ok(p) => p,
                Err(AppError::Graph { status: 410, .. }) if !restarted => {
                    log::warn!("calendar delta expired for account {account_id}, resyncing");
                    restarted = true;
                    sync.delta_link = None;
                    continue 'full;
                }
                Err(e) => return Err(e),
            };
            let items = page["value"].as_array().cloned().unwrap_or_default();
            if !items.is_empty() {
                changed = true;
                state.db.with(|c| {
                    // Events with an unsent RSVP keep their local answer until it reaches the server.
                    let busy = crate::outbox::busy_remote_ids(c, account_id)?;
                    let tx = c.transaction()?;
                    for item in &items {
                        let Some(id) = item["id"].as_str() else { continue };
                        if busy.contains(id) {
                            seen.insert(id.to_string());
                            continue;
                        }
                        if item.get("@removed").is_some() {
                            delete_event(&tx, account_id, id)?;
                        } else if let Some(e) = parse_event(item) {
                            seen.insert(e.remote_id.clone());
                            forget_outside(&tx, account_id, id)?;
                            upsert_event(&tx, account_id, &e)?;
                        }
                    }
                    tx.commit()?;
                    Ok(())
                })?;
            }
            if let Some(next) = page["@odata.nextLink"].as_str() {
                url = next.to_string();
                continue;
            }
            sync.delta_link = page["@odata.deltaLink"].as_str().map(String::from);
            break;
        }

        state.db.with(|c| {
            if full {
                changed |= sweep_unseen(c, account_id, None, &seen)?;
            }
            save_sync_state(c, account_id, &sync)
        })?;
        changed |= hydrate(state, account_id).await?;
        if changed {
            let _ = app.emit(EVENT_CALENDAR_CHANGED, json!({ "accountId": account_id }));
        }
        return Ok(());
    }
}

// ---------- outside the window ----------

/// Days shown in the calendar, up to but without the last one.
pub struct Range {
    /// For timed events: UTC instants.
    pub from: String,
    pub to: String,
    /// For all-day events, which have dates.
    pub from_date: String,
    pub to_date: String,
}

impl Range {
    fn covers(&self, all_day: bool, start: &str, end: &str) -> bool {
        if all_day { start < self.to_date.as_str() && end > self.from_date.as_str() } else { start < self.to.as_str() && end > self.from.as_str() }
    }
}

/// Shows the days of `range` that aren't in the synced window: the calendar can be opened on any
/// day. Returns false, asking nothing, when the window covers them or the account's calendar
/// isn't PeetMail's to see. One that hasn't synced yet is asked: its days aren't known to be free.
pub async fn fetch_range(state: &AppState, account: &crate::db::Account, range: &Range) -> Result<bool> {
    let google = account.provider == "google";
    let mut calendars = vec![None];
    if google {
        calendars.extend(state.db.with(|c| crate::gcal::others_shown(c, account.id))?.into_iter().map(Some));
    }
    let mut any = false;
    let mut trouble = None;
    for calendar in calendars {
        let calendar = calendar.as_deref();
        let Some(turned) = state.db.with(|c| crate::gcal::turned(c, account.id, calendar))? else { continue };
        match state.db.with(|c| sync_state_of(c, account.id, calendar))? {
            Some(w) if w.window_start <= range.from && range.to <= w.window_end => continue,
            None if google && state.stored_scopes(account.id).await?.is_some_and(|s| !crate::auth::has_scope(&s, crate::gcal::SCOPE)) => return Ok(any),
            _ => {}
        }
        any = true;
        let asked = std::time::Instant::now();
        let events = if google {
            crate::gcal::list_range(state, account.id, calendar, &range.from, &range.to, None).await
        } else {
            graph_range(state, account.id, range).await
        };
        let events = match events {
            Ok(events) => events,
            // The others can still be asked.
            Err(e) => {
                trouble.get_or_insert(e);
                continue;
            }
        };
        state.db.with(|c| {
            // Changed here, and what the server answered may be from before that.
            let mut busy = crate::outbox::busy_remote_ids(c, account.id)?;
            busy.extend(state.settled.since(account.id, asked));
            let tx = c.transaction()?;
            if crate::gcal::turned(&tx, account.id, calendar)? == Some(turned) {
                store_range(&tx, account.id, calendar, range, &events, &busy)?;
            }
            tx.commit()?;
            Ok(())
        })?;
    }
    trouble.map_or(Ok(any), Err)
}

async fn graph_range(state: &AppState, account_id: i64, range: &Range) -> Result<Vec<EventUpsert>> {
    let base = format!("{}/me/calendarView", graph::base());
    let mut url = Url::parse_with_params(&base, &[("startDateTime", range.from.as_str()), ("endDateTime", &range.to), ("$top", "100")]).expect("valid url").to_string();
    let mut events = Vec::new();
    loop {
        let page = mail::graph_call(state, account_id, reqwest::Method::GET, &url, None, &[PREFER_IMMUTABLE, PREFER_UTC]).await?;
        events.extend(page["value"].as_array().into_iter().flatten().filter_map(parse_event));
        match page["@odata.nextLink"].as_str() {
            Some(next) => url = next.to_string(),
            None => return Ok(events),
        }
    }
}

/// Keeps what the server has in `range`, apart from what's in the synced window (that's delta's
/// to say) or is in `busy`, itself or its series: changed here.
fn store_range(conn: &Connection, account_id: i64, calendar: Option<&str>, range: &Range, events: &[EventUpsert], busy: &HashSet<String>) -> Result<()> {
    // Read again: a sync can have moved the window while the server was answering.
    let window = sync_state_of(conn, account_id, calendar)?;
    let in_window = |all_day: bool, start: &str, end: &str| window.as_ref().is_some_and(|w| w.has(all_day, start, end));
    let changed = |id: &str, series: Option<&str>| busy.contains(id) || series.is_some_and(|s| busy.contains(s));
    let mut stmt = conn.prepare(
        "SELECT remote_id, start_at, end_at, is_all_day, series_master_id FROM events
         WHERE account_id = ?1 AND calendar_id IS ?6 AND start_at < MAX(?3, ?5) AND end_at > MIN(?2, ?4) AND event_type <> 'seriesMaster' AND remote_id NOT LIKE 'local:%'",
    )?;
    let had = stmt
        .query_map(params![account_id, range.from, range.to, range.from_date, range.to_date, calendar], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, bool>(3)?, r.get::<_, Option<String>>(4)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, start, end, all_day, series) in &had {
        if range.covers(*all_day, start, end) && !in_window(*all_day, start, end) && !changed(id, series.as_deref()) {
            delete_event(conn, account_id, id)?;
        }
    }
    for e in events {
        if e.event_type == "seriesMaster" || in_window(e.is_all_day, &e.start_at, &e.end_at) || changed(&e.remote_id, e.series_master_id.as_deref()) {
            continue;
        }
        upsert_event(conn, account_id, e)?;
        conn.execute("UPDATE events SET outside = 1 WHERE account_id = ?1 AND remote_id = ?2", params![account_id, e.remote_id])?;
    }
    Ok(())
}

// ---------- search ----------

/// How far back and ahead a service is searched, in days.
const SEARCH_DAYS: i64 = 730;
const FOUND_AT_MOST: usize = 500;

/// The words of a search, all of which an event has to have.
fn words(query: &str) -> Vec<String> {
    query.to_lowercase().split_whitespace().map(String::from).collect()
}

/// Events on this PC with every word of `query` in their name, place, people, calendar or the
/// start of their description, oldest first. Series are there as themselves too.
pub fn search(conn: &Connection, query: &str) -> Result<Vec<Event>> {
    let words = words(query);
    if words.is_empty() {
        return Ok(vec![]);
    }
    // Compared here: SQLite's LIKE only knows the case of plain English letters.
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {EVENT_COLS}, {CALENDAR_COLS} FROM event_view WHERE is_cancelled = 0 AND calendar_shown = 1
         UNION ALL
         SELECT {EVENT_COLS}, {NO_CALENDAR} FROM events WHERE is_cancelled = 0 AND event_type = 'seriesMaster' AND has_details = 1
         ORDER BY start_at"
    ))?;
    let mut found = Vec::new();
    for e in stmt.query_map([], event_from_row)? {
        let e = e?;
        let people = e.attendees.as_array().into_iter().flatten().flat_map(|a| [a["name"].as_str(), a["address"].as_str()]);
        let text = [Some(e.subject.as_str()), e.location.as_deref(), e.organizer_name.as_deref(), e.organizer_address.as_deref(), e.calendar_name.as_deref(), Some(&e.preview)]
            .into_iter()
            .chain(people)
            .flatten()
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();
        if words.iter().all(|w| text.contains(w)) {
            found.push(e);
        }
    }
    Ok(found)
}

/// Graph's filter for events with every word of `query` in their name, all it can look in.
fn subject_filter(query: &str) -> String {
    words(query).iter().map(|w| format!("contains(subject,'{}')", w.replace('\'', "''"))).collect::<Vec<_>>().join(" and ")
}

/// Of a series, which can be there a thousand times, the next time and the last.
fn thin(found: Vec<EventUpsert>, now: &str) -> Vec<EventUpsert> {
    let mut ends: std::collections::HashMap<&str, (Option<usize>, Option<usize>)> = Default::default();
    for (i, e) in found.iter().enumerate() {
        let Some(series) = e.series_master_id.as_deref() else { continue };
        let (next, last) = ends.entry(series).or_default();
        if e.end_at.as_str() > now {
            if next.is_none_or(|n| e.start_at < found[n].start_at) {
                *next = Some(i);
            }
        } else if last.is_none_or(|n| e.start_at > found[n].start_at) {
            *last = Some(i);
        }
    }
    let keep: HashSet<usize> = ends.values().flat_map(|(next, last)| [*next, *last]).flatten().collect();
    found.into_iter().enumerate().filter(|(i, e)| e.series_master_id.is_none() || keep.contains(i)).map(|(_, e)| e).collect()
}

/// Asks the account's service for events like `query`, for those this PC doesn't have: further
/// away than what's synced. They're kept as days looked at are. Outlook gives a series as itself
/// rather than each time it happens. False when some of it couldn't be asked.
pub async fn search_server(state: &AppState, account: &crate::db::Account, query: &str) -> Result<(Vec<Event>, bool)> {
    if words(query).is_empty() {
        return Ok((vec![], true));
    }
    let now = Utc::now();
    let stamp = |t: chrono::DateTime<Utc>| t.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let (mut events, mut complete) = (Vec::new(), true);
    if account.provider == "google" {
        let (from, to) = (stamp(now - Duration::days(SEARCH_DAYS)), stamp(now + Duration::days(SEARCH_DAYS)));
        for calendar in state.db.with(|c| crate::gcal::searched(c, account.id))? {
            let calendar = calendar.as_deref();
            let Some(turned) = state.db.with(|c| crate::gcal::turned(c, account.id, calendar))? else { continue };
            let asked = std::time::Instant::now();
            let mut found = match crate::gcal::list_range(state, account.id, calendar, &from, &to, Some(query)).await {
                Ok(found) => thin(found, &stamp(now)),
                // What the others have still counts.
                Err(e) => {
                    log::warn!("searching a google calendar of account {} failed: {}", account.id, crate::people::why(&e));
                    complete = false;
                    continue;
                }
            };
            found.truncate(FOUND_AT_MOST);
            events.extend(keep_found(state, account.id, asked, |c, busy| {
                if crate::gcal::turned(c, account.id, calendar)? == Some(turned) { store_found(c, account.id, &found, busy) } else { Ok(vec![]) }
            })?);
        }
        return Ok((events, complete));
    }
    let asked = std::time::Instant::now();
    let base = format!("{}/me/events", graph::base());
    let mut url = Url::parse_with_params(&base, &[("$filter", subject_filter(query).as_str()), ("$top", "50")]).expect("valid url").to_string();
    let mut found: Vec<EventUpsert> = Vec::new();
    let all = loop {
        let page = mail::graph_call(state, account.id, reqwest::Method::GET, &url, None, &[PREFER_IMMUTABLE, PREFER_UTC]).await?;
        found.extend(page["value"].as_array().into_iter().flatten().filter_map(parse_event));
        match page["@odata.nextLink"].as_str() {
            Some(next) if found.len() < FOUND_AT_MOST => url = next.to_string(),
            next => break next.is_none(),
        }
    };
    let events = keep_found(state, account.id, asked, |c, busy| {
        if all {
            forget_unfound(c, account.id, query, &found, busy)?;
        }
        store_found(c, account.id, &found, busy)
    })?;
    Ok((events, true))
}

/// Runs `keep` in a transaction, with what's been changed here since the server was `asked`.
fn keep_found(state: &AppState, account_id: i64, asked: std::time::Instant, keep: impl FnOnce(&Connection, &HashSet<String>) -> Result<Vec<Event>>) -> Result<Vec<Event>> {
    state.db.with(|c| {
        let mut busy = crate::outbox::busy_remote_ids(c, account_id)?;
        busy.extend(state.settled.since(account_id, asked));
        let tx = c.transaction()?;
        let events = keep(&tx, &busy)?;
        tx.commit()?;
        Ok(events)
    })
}

/// Outlook's answer was all there is by these names: what an earlier look or search left here and
/// isn't in it has gone. Not the times of a series, which it doesn't give.
fn forget_unfound(conn: &Connection, account_id: i64, query: &str, found: &[EventUpsert], busy: &HashSet<String>) -> Result<()> {
    let words = words(query);
    let there: HashSet<&str> = found.iter().map(|e| e.remote_id.as_str()).collect();
    let mut stmt = conn.prepare("SELECT remote_id, subject FROM events WHERE account_id = ?1 AND outside = 1 AND series_master_id IS NULL")?;
    let left = stmt.query_map([account_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, subject) in left {
        let subject = subject.to_lowercase();
        if words.iter().all(|w| subject.contains(w)) && !there.contains(id.as_str()) && !busy.contains(&id) {
            delete_event(conn, account_id, &id)?;
        }
    }
    Ok(())
}

/// Keeps what a search found, apart from what sync has, or is `busy` (changed here). Returns it.
fn store_found(conn: &Connection, account_id: i64, found: &[EventUpsert], busy: &HashSet<String>) -> Result<Vec<Event>> {
    let mut events = Vec::new();
    for e in found {
        if e.is_cancelled || busy.contains(&e.remote_id) || e.series_master_id.as_ref().is_some_and(|s| busy.contains(s)) {
            continue;
        }
        let outside: Option<bool> = conn.query_row("SELECT outside FROM events WHERE account_id = ?1 AND remote_id = ?2", params![account_id, e.remote_id], |r| r.get(0)).optional()?;
        if outside != Some(false) {
            upsert_event(conn, account_id, e)?;
            conn.execute("UPDATE events SET outside = 1 WHERE account_id = ?1 AND remote_id = ?2", params![account_id, e.remote_id])?;
        }
        events.extend(event_by_remote(conn, account_id, &e.remote_id)?);
    }
    Ok(events)
}

/// Before the synced copy of an event is stored: drops the one fetched while it was outside
/// the window. Its details would otherwise outlive a change to its series, since delta sends
/// occurrences without any.
pub(crate) fn forget_outside(conn: &Connection, account_id: i64, remote_id: &str) -> Result<()> {
    conn.execute("DELETE FROM events WHERE account_id = ?1 AND remote_id = ?2 AND outside = 1", params![account_id, remote_id])?;
    Ok(())
}

/// After a full listing: anything it didn't mention is gone (or now outside the window).
/// Series masters are kept while an occurrence still points at them. Placeholders for
/// events still being created aren't on the server yet either. Returns whether any went.
pub(crate) fn sweep_unseen(c: &Connection, account_id: i64, calendar: Option<&str>, seen: &HashSet<String>) -> Result<bool> {
    let mut stmt = c.prepare(
        "SELECT remote_id FROM events WHERE account_id = ?1 AND calendar_id IS ?2 AND event_type <> 'seriesMaster' AND remote_id NOT LIKE 'local:%'",
    )?;
    let stale: Vec<String> = stmt
        .query_map(params![account_id, calendar], |r| r.get::<_, String>(0))?
        .filter_map(|r| r.ok())
        .filter(|id| !seen.contains(id))
        .collect();
    for id in &stale {
        delete_event(c, account_id, id)?;
    }
    c.execute(
        "DELETE FROM events WHERE account_id = ?1 AND event_type = 'seriesMaster'
           AND remote_id NOT IN (SELECT series_master_id FROM events WHERE account_id = ?1 AND series_master_id IS NOT NULL)",
        [account_id],
    )?;
    Ok(!stale.is_empty())
}

/// Fetches full details for series masters and bare events we only know the times of.
/// Bounded per sync; anything left over is picked up next time.
async fn hydrate(state: &AppState, account_id: i64) -> Result<bool> {
    const PER_SYNC: i64 = 100;
    let ids = state.db.with(|c| missing_details(c, account_id, PER_SYNC))?;
    let mut changed = false;
    for id in ids {
        let url = format!("{}/me/events/{id}", graph::base());
        match mail::graph_call(state, account_id, reqwest::Method::GET, &url, None, &[PREFER_IMMUTABLE, PREFER_UTC]).await {
            Ok(v) => {
                if let Some(mut e) = parse_event(&v) {
                    // Known now, even if the server left it out: don't ask again.
                    e.reminders.get_or_insert(Reminders::At(vec![]));
                    state.db.with(|c| upsert_event(c, account_id, &e))?;
                    changed = true;
                }
            }
            Err(AppError::Graph { status: 404, .. }) => {
                // Gone on the server; stop asking. Its occurrences keep their times.
                log::info!("event {id} not found while fetching details");
                state.db.with(|c| {
                    c.execute(
                        "UPDATE events SET has_details = 1, reminders = COALESCE(reminders, '[]') WHERE account_id = ?1 AND remote_id = ?2",
                        params![account_id, id],
                    )?;
                    Ok(())
                })?;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(changed)
}

// ---------- full details (the event popup) ----------

/// What the popup shows beyond the cached row; fetched when it opens.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EventDetail {
    /// Sanitized HTML.
    pub body_html: String,
    /// How the series repeats (this event's, or its series master's).
    pub recurrence: Option<crate::recurrence::Recurrence>,
    pub series_master_id: Option<String>,
    /// One instance of a series.
    pub is_occurrence: bool,
    /// An instance changed from the series pattern (moved, retitled...).
    pub is_exception: bool,
    /// Minutes before the start; None: no reminder.
    pub reminder_minutes: Option<i64>,
    /// The calendar's default reminder applies (Google).
    pub reminder_default: bool,
    /// normal | personal | private | confidential
    pub sensitivity: String,
    pub categories: Vec<String>,
    /// low | normal | high
    pub importance: String,
    /// A join link found in the description (when the event itself has none).
    pub join_url: Option<String>,
    pub join_provider: Option<String>,
}

impl EventDetail {
    /// Fills in the join link from the description.
    fn with_join_from_body(mut self) -> Self {
        self.join_url = crate::meeting_links::find(&self.body_html);
        self.join_provider = self.join_url.as_deref().map(|u| crate::meeting_links::provider_name(u).to_string());
        self
    }
}

pub async fn event_detail(state: &AppState, account_id: i64, remote_id: &str) -> Result<EventDetail> {
    if state.db.with(|c| crate::db::account_provider(c, account_id))? == "google" {
        return Ok(crate::gcal::event_detail(state, account_id, remote_id).await?.with_join_from_body());
    }
    let get = |id: &str, select: &str| {
        let url = format!("{}/me/events/{id}?$select={select}", graph::base());
        async move {
            mail::graph_call(state, account_id, reqwest::Method::GET, &url, None, &[PREFER_IMMUTABLE, PREFER_UTC, r#"outlook.body-content-type="html""#]).await
        }
    };
    let v = get(remote_id, "body,type,seriesMasterId,recurrence,isReminderOn,reminderMinutesBeforeStart,sensitivity,categories,importance").await?;
    let kind = v["type"].as_str().unwrap_or("singleInstance");
    let master_id = v["seriesMasterId"].as_str().map(String::from);
    let recurrence = match (&master_id, v.get("recurrence").filter(|r| !r.is_null())) {
        (_, Some(r)) => crate::recurrence::from_graph(r),
        (Some(m), None) => get(m, "recurrence").await.ok().and_then(|mv| mv.get("recurrence").and_then(crate::recurrence::from_graph)),
        _ => None,
    };
    let body = v.pointer("/body/content").and_then(Value::as_str).unwrap_or_default();
    Ok(EventDetail {
        body_html: match v.pointer("/body/contentType").and_then(Value::as_str) {
            Some("text") => crate::sanitize::text_to_html(body),
            _ => crate::sanitize::clean_html(body),
        },
        recurrence,
        series_master_id: master_id,
        is_occurrence: matches!(kind, "occurrence" | "exception"),
        is_exception: kind == "exception",
        reminder_minutes: v["isReminderOn"].as_bool().unwrap_or(false).then(|| v["reminderMinutesBeforeStart"].as_i64().unwrap_or(15)),
        reminder_default: false,
        sensitivity: v["sensitivity"].as_str().unwrap_or("normal").to_string(),
        categories: v["categories"].as_array().into_iter().flatten().filter_map(|c| c.as_str().map(String::from)).collect(),
        importance: v["importance"].as_str().unwrap_or("normal").to_string(),
        join_url: None,
        join_provider: None,
    }
    .with_join_from_body())
}

// ---------- invites ----------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Invite {
    /// meetingRequest, meetingCancelled, meetingAccepted, ... (only requests get RSVP buttons).
    pub meeting_message_type: Option<String>,
    /// newMeetingRequest | fullUpdate | informationalUpdate | silentUpdate | outdated | ...
    pub meeting_request_type: Option<String>,
    /// For updates that moved the meeting: where it used to be (UTC instants / text).
    pub previous_start: Option<String>,
    pub previous_end: Option<String>,
    pub previous_location: Option<String>,
    /// How the series repeats, when the invite is for a recurring meeting.
    pub recurrence: Option<crate::recurrence::Recurrence>,
    pub event: Event,
    /// For a series: its next meeting on this PC's calendar, which the sidebar shows (the
    /// series' own start can be months back, outside what's synced).
    pub next: Option<Event>,
}

/// The calendar event behind a meeting-invite message (cached into `events`), or None for
/// ordinary mail.
pub async fn invite_for_message(state: &AppState, message_id: i64) -> Result<Option<Invite>> {
    let (account_id, remote_id) = state
        .db
        .with(|c| crate::db::message_remote(c, message_id))?
        .ok_or_else(|| AppError::Other("message not found".into()))?;
    if state.db.with(|c| crate::db::account_provider(c, account_id))? == "google" {
        return crate::gcal::invite_for_message(state, message_id, account_id, &remote_id).await;
    }
    // Its calendar isn't synced, and answering for it needs another permission.
    if state.db.with(|c| crate::db::shared_address(c, account_id))?.is_some() {
        return Ok(None);
    }
    // No $select: an updated invite (eventMessageRequest) also carries meetingRequestType and
    // previousStart/End/Location, which a base-type select would drop.
    let url = format!("{}/me/messages/{remote_id}?$expand=microsoft.graph.eventMessage/event", graph::base());
    let v = mail::graph_call(state, account_id, reqwest::Method::GET, &url, None, &[PREFER_IMMUTABLE, PREFER_UTC]).await?;
    let Some(parsed) = v.get("event").and_then(parse_event) else { return Ok(None) };
    let (event, next) = state.db.with(|c| {
        // A queued RSVP wins over the server's not-yet-updated copy.
        let busy = crate::outbox::busy_remote_ids(c, account_id)?;
        if !busy.contains(&parsed.remote_id) || event_by_remote(c, account_id, &parsed.remote_id)?.is_none() {
            upsert_event(c, account_id, &parsed)?;
        }
        let event = event_by_remote(c, account_id, &parsed.remote_id)?.ok_or_else(|| AppError::Other("event vanished".into()))?;
        let next = next_for_invite(c, account_id, &event)?;
        Ok((event, next))
    })?;
    let previous = |k: &str| v.get(k).filter(|p| !p.is_null()).and_then(utc_instant);
    Ok(Some(Invite {
        meeting_message_type: v["meetingMessageType"].as_str().map(String::from),
        meeting_request_type: v["meetingRequestType"].as_str().map(String::from),
        previous_start: previous("previousStartDateTime"),
        previous_end: previous("previousEndDateTime"),
        previous_location: v.pointer("/previousLocation/displayName").and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from),
        recurrence: v.pointer("/event/recurrence").filter(|r| !r.is_null()).and_then(crate::recurrence::from_graph),
        event,
        next,
    }))
}

/// Creates an event: shows it at once under a local placeholder id and queues the real
/// creation. Returns the placeholder event.
pub fn create(conn: &mut Connection, account_id: i64, e: &crate::outbox::NewEvent, organizer: (&str, Option<&str>)) -> Result<Event> {
    let local_id = format!("local:{}", uuid_like());
    let tx = conn.transaction()?;
    upsert_event(
        &tx,
        account_id,
        &EventUpsert {
            remote_id: local_id.clone(),
            subject: e.subject.clone(),
            start_at: e.start.clone(),
            end_at: e.end.clone(),
            is_all_day: e.all_day,
            location: e.location.clone(),
            organizer_name: organizer.1.map(String::from),
            organizer_address: Some(organizer.0.to_string()),
            attendees_json: e
                .details
                .attendees
                .as_ref()
                .map(|list| {
                    Value::Array(list.iter().map(|a| json!({ "name": a.name, "address": a.address, "response": "notResponded", "type": if a.optional { "optional" } else { "required" } })).collect())
                        .to_string()
                })
                .unwrap_or_else(|| "[]".into()),
            response: Some("organizer".into()),
            is_organizer: true,
            is_cancelled: false,
            show_as: Some(e.details.show_as.clone().unwrap_or_else(|| if e.all_day { "free" } else { "busy" }.into())),
            join_url: None,
            web_link: None,
            preview: String::new(),
            event_type: "singleInstance".into(),
            series_master_id: None,
            has_details: true,
            reminders: Some(e.details.reminder.as_ref().map_or(Reminders::Default, |r| Reminders::At(r.minutes.into_iter().collect()))),
            calendar_id: e.calendar.clone(),
        },
    )?;
    crate::outbox::enqueue(&tx, account_id, Some(&local_id), &crate::outbox::Op::CreateEvent(e.clone()), std::time::Duration::ZERO)?;
    let event = event_by_remote(&tx, account_id, &local_id)?.ok_or_else(|| AppError::Other("event vanished".into()))?;
    tx.commit()?;
    Ok(event)
}

/// Swaps a placeholder for the event Graph created.
pub fn finish_create(conn: &Connection, account_id: i64, local_id: &str, created: &Value) -> Result<()> {
    let reminded: Option<(Option<String>, Option<String>)> = conn
        .query_row("SELECT reminded_start, reminded_at FROM events WHERE account_id = ?1 AND remote_id = ?2", params![account_id, local_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    delete_event(conn, account_id, local_id)?;
    let parsed = if created["kind"] == "calendar#event" { crate::gcal::parse_event(created) } else { parse_event(created) };
    if let Some(e) = parsed {
        // Ops queued against the placeholder while it was being created (a delete) now
        // target the real event.
        conn.execute(
            "UPDATE outbox SET remote_id = ?3, series_id = CASE WHEN series_id = ?2 THEN ?3 ELSE series_id END
             WHERE account_id = ?1 AND remote_id = ?2 AND status = 'pending'",
            params![account_id, local_id, e.remote_id],
        )?;
        // Deleted while it was being created: it's on its way out, so don't show it again.
        let deleting: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM outbox WHERE account_id = ?1 AND remote_id = ?2 AND status = 'pending'
                              AND json_extract(op, '$.type') = 'deleteEvent')",
            params![account_id, e.remote_id],
            |r| r.get(0),
        )?;
        if !deleting {
            upsert_event(conn, account_id, &e)?;
            // Already reminded about while it was a placeholder (it starts soon): not twice.
            if let Some((start, at)) = reminded {
                conn.execute(
                    "UPDATE events SET reminded_start = ?3, reminded_at = ?4 WHERE account_id = ?1 AND remote_id = ?2",
                    params![account_id, e.remote_id, start, at],
                )?;
            }
        }
    }
    Ok(())
}

/// Deletes an event at once and queues the delete for the server.
pub fn remove(conn: &Connection, account_id: i64, remote_id: &str, cancel: bool, comment: Option<String>) -> Result<()> {
    // A placeholder that never reached the server just goes. One being created right now
    // will be there in a moment: queue its delete, held behind the create, which then
    // points it at the real event (`finish_create`).
    let local = remote_id.starts_with("local:");
    let creating = local
        && conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM outbox WHERE account_id = ?1 AND remote_id = ?2 AND status = 'inflight')",
            params![account_id, remote_id],
            |r| r.get::<_, bool>(0),
        )?;
    if local && !creating {
        conn.execute("DELETE FROM outbox WHERE account_id = ?1 AND remote_id = ?2 AND status = 'pending'", params![account_id, remote_id])?;
    } else {
        let comment = comment.filter(|c| !c.trim().is_empty());
        crate::outbox::enqueue(conn, account_id, Some(remote_id), &crate::outbox::Op::DeleteEvent { cancel, comment }, std::time::Duration::ZERO)?;
    }
    // Only now: queuing it looks up the series an occurrence belongs to.
    crate::event_edit::delete_locally(conn, account_id, remote_id)
}

pub fn uuid_like() -> String {
    let mut b = [0u8; 12];
    getrandom::fill(&mut b).expect("OS RNG unavailable");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Records an RSVP locally and queues it. Answering a series master answers every
/// occurrence too (until the server says otherwise): bare ones follow it (event_view), unless
/// they were answered on their own.
pub fn respond(conn: &Connection, account_id: i64, event_remote_id: &str, response: crate::outbox::Rsvp) -> Result<()> {
    conn.execute(
        "UPDATE events SET response = CASE WHEN remote_id = ?2 OR has_details THEN ?3 END
         WHERE account_id = ?1 AND (remote_id = ?2 OR series_master_id = ?2)",
        params![account_id, event_remote_id, response.status()],
    )?;
    crate::outbox::enqueue(
        conn,
        account_id,
        Some(event_remote_id),
        &crate::outbox::Op::Respond { response },
        std::time::Duration::ZERO,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{self, Db};

    fn timed(id: &str, start: &str, end: &str) -> Value {
        json!({
            "id": id, "subject": format!("Event {id}"), "isAllDay": false,
            "start": { "dateTime": format!("{start}.0000000"), "timeZone": "UTC" },
            "end": { "dateTime": format!("{end}.0000000"), "timeZone": "UTC" },
            "location": { "displayName": "Room 4" },
            "organizer": { "emailAddress": { "name": "Sam", "address": "sam@x.com" } },
            "attendees": [{ "emailAddress": { "name": "Boris", "address": "b@x.com" }, "status": { "response": "accepted" }, "type": "required" }],
            "responseStatus": { "response": "accepted" },
            "onlineMeeting": { "joinUrl": "https://teams.example/join/1" },
            "isReminderOn": true, "reminderMinutesBeforeStart": 15,
        })
    }

    #[test]
    fn a_search_needs_every_word_wherever_it_is() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let named = |id: &str, subject: &str, day: &str| {
                let mut v = timed(id, &format!("{day}T03:00:00"), &format!("{day}T03:30:00"));
                v["subject"] = json!(subject);
                parse_event(&v).unwrap()
            };
            upsert_event(c, a, &named("late", "ÉQUIPE budget", "2026-12-01"))?;
            upsert_event(c, a, &named("early", "Budget for the équipe", "2026-10-01"))?;
            upsert_event(c, a, &named("other", "Lunch", "2026-10-02"))?;
            upsert_event(c, a, &EventUpsert { is_cancelled: true, ..named("off", "Budget équipe", "2026-10-03") })?;
            let ids = |q: &str| search(c, q).unwrap().into_iter().map(|e| e.remote_id).collect::<Vec<_>>();
            assert_eq!(ids("budget équipe"), ["early", "late"]);
            // Its place, organizer and guests count too.
            assert_eq!(ids("lunch ROOM sam@x.com boris"), ["other"]);
            assert!(ids("budget lunch").is_empty());
            upsert_event(c, a, &EventUpsert { event_type: "seriesMaster".into(), ..named("series", "Weekly yoga", "2020-01-01") })?;
            assert_eq!(ids("yoga"), ["series"]);
            assert!(ids("  ").is_empty());
            Ok(())
        })
        .unwrap();
        assert_eq!(subject_filter("Sam's  plan"), "contains(subject,'sam''s') and contains(subject,'plan')");
    }

    #[test]
    fn of_a_series_found_only_the_next_and_last_time_count() {
        let on = |id: &str, day: &str, series: Option<&str>| EventUpsert { series_master_id: series.map(String::from), ..parse_event(&timed(id, &format!("{day}T03:00:00"), &format!("{day}T03:30:00"))).unwrap() };
        let found = vec![on("old", "2026-01-05", Some("s")), on("last", "2027-01-01", Some("s")), on("one", "2025-01-01", None), on("later", "2027-02-01", Some("s")), on("next", "2027-01-03", Some("s")), on("other", "2027-05-01", Some("t"))];
        let kept: Vec<String> = thin(found, "2027-01-02T00:00:00Z").into_iter().map(|e| e.remote_id).collect();
        assert_eq!(kept, ["last", "one", "next", "other"]);
    }

    #[test]
    fn what_outlook_no_longer_finds_goes_unless_sync_or_you_have_it() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let named = |id: &str, subject: &str| EventUpsert { subject: subject.into(), ..parse_event(&timed(id, "2025-10-01T03:00:00", "2025-10-01T03:30:00")).unwrap() };
            upsert_event(c, a, &named("synced", "Roof"))?;
            let occurrence = EventUpsert { series_master_id: Some("s".into()), ..named("occ", "Roof") };
            store_found(c, a, &[named("gone", "The ROOF"), named("there", "Roof 2"), named("busy", "Roof"), named("lunch", "Lunch"), occurrence], &HashSet::new())?;
            forget_unfound(c, a, "roof", &[named("there", "Roof 2")], &HashSet::from(["busy".to_string()]))?;
            let mut left: Vec<String> = c.prepare("SELECT remote_id FROM events")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            left.sort();
            assert_eq!(left, ["busy", "lunch", "occ", "synced", "there"]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn what_a_search_finds_is_kept_without_touching_what_sync_or_you_did() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let named = |id: &str, subject: &str| {
                let mut v = timed(id, "2025-10-01T03:00:00", "2025-10-01T03:30:00");
                v["subject"] = json!(subject);
                parse_event(&v).unwrap()
            };
            upsert_event(c, a, &named("synced", "As synced"))?;
            let busy = HashSet::from(["changed".to_string(), "series".to_string()]);
            let series = EventUpsert { event_type: "seriesMaster".into(), ..named("weekly", "Weekly") };
            let of_busy = EventUpsert { series_master_id: Some("series".into()), ..named("occ", "Old") };
            let found = store_found(c, a, &[named("synced", "Older"), named("new", "New"), named("changed", "Old"), of_busy, series], &busy)?;
            assert_eq!(found.iter().map(|e| (e.remote_id.as_str(), e.subject.as_str())).collect::<Vec<_>>(), [("synced", "As synced"), ("new", "New"), ("weekly", "Weekly")]);
            // Found again, renamed since.
            assert_eq!(store_found(c, a, &[named("new", "Newer")], &busy)?[0].subject, "Newer");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn parses_timed_and_all_day_events() {
        let e = parse_event(&timed("e1", "2026-10-27T03:00:00", "2026-10-27T03:30:00")).unwrap();
        assert_eq!(e.start_at, "2026-10-27T03:00:00Z");
        assert_eq!(e.end_at, "2026-10-27T03:30:00Z");
        assert_eq!(e.location.as_deref(), Some("Room 4"));
        assert_eq!(e.join_url.as_deref(), Some("https://teams.example/join/1"));
        assert!(e.attendees_json.contains("accepted"));

        let all_day = parse_event(&json!({
            "id": "e2", "subject": "Offsite", "isAllDay": true,
            "start": { "dateTime": "2026-10-30T00:00:00.0000000", "timeZone": "UTC" },
            "end": { "dateTime": "2026-10-31T00:00:00.0000000", "timeZone": "UTC" },
        }))
        .unwrap();
        assert_eq!((all_day.start_at.as_str(), all_day.end_at.as_str()), ("2026-10-30", "2026-10-31"));
        assert!(parse_event(&json!({ "id": "bad" })).is_none());
    }

    #[test]
    fn lists_events_overlapping_a_range() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            for (id, s, e) in [
                ("before", "2026-10-26T20:00:00", "2026-10-26T21:00:00"),
                ("spans-start", "2026-10-26T22:30:00", "2026-10-27T00:30:00"),
                ("inside", "2026-10-27T03:00:00", "2026-10-27T04:00:00"),
                ("after", "2026-10-28T00:00:00", "2026-10-28T01:00:00"),
            ] {
                upsert_event(c, a, &parse_event(&timed(id, s, e)).unwrap())?;
            }
            let mut offsite = parse_event(&timed("offsite", "2026-10-27T00:00:00", "2026-10-28T00:00:00")).unwrap();
            offsite.is_all_day = true;
            offsite.start_at = "2026-10-27".into();
            offsite.end_at = "2026-10-28".into();
            upsert_event(c, a, &offsite)?;
            let mut cancelled = parse_event(&timed("cancelled", "2026-10-27T05:00:00", "2026-10-27T06:00:00")).unwrap();
            cancelled.is_cancelled = true;
            upsert_event(c, a, &cancelled)?;

            // A local day of 27 Oct in UTC+11 is [26 Oct 13:00Z, 27 Oct 13:00Z).
            let got = list_events(c, "2026-10-26T13:00:00Z", "2026-10-27T13:00:00Z", "2026-10-27", "2026-10-28")?;
            let ids: Vec<&str> = got.iter().map(|e| e.remote_id.as_str()).collect();
            assert_eq!(ids, vec!["offsite", "before", "spans-start", "inside"]);

            delete_event(c, a, "inside")?;
            assert!(event_by_remote(c, a, "inside")?.is_none());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn respond_updates_locally_and_queues_the_reply() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let mut e = parse_event(&timed("inv", "2026-10-27T03:00:00", "2026-10-27T04:00:00")).unwrap();
            e.response = Some("notResponded".into());
            upsert_event(c, a, &e)?;
            respond(c, a, "inv", crate::outbox::Rsvp::Accept)?;
            assert_eq!(event_by_remote(c, a, "inv")?.unwrap().response.as_deref(), Some("accepted"));
            assert!(crate::outbox::busy_remote_ids(c, a)?.contains("inv"));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn bare_occurrences_take_details_from_their_series_master() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let bare = |id: &str, start: &str, end: &str| {
                json!({
                    "id": id, "type": "occurrence", "seriesMasterId": "master",
                    "start": { "dateTime": format!("{start}.0000000"), "timeZone": "UTC" },
                    "end": { "dateTime": format!("{end}.0000000"), "timeZone": "UTC" },
                })
            };
            let occ = parse_event(&bare("occ1", "2026-10-27T22:00:00", "2026-10-27T22:15:00")).unwrap();
            assert!(!occ.has_details);
            upsert_event(c, a, &occ)?;
            assert_eq!(missing_details(c, a, 10)?, vec!["master".to_string()]);

            let mut master = parse_event(&timed("master", "2026-01-01T22:00:00", "2026-01-01T22:15:00")).unwrap();
            master.event_type = "seriesMaster".into();
            master.subject = "Standup".into();
            upsert_event(c, a, &master)?;
            assert!(missing_details(c, a, 10)?.is_empty());

            let got = list_events(c, "2026-10-27T13:00:00Z", "2026-10-28T13:00:00Z", "2026-10-28", "2026-10-29")?;
            assert_eq!(got.len(), 1, "the master itself is never listed");
            assert_eq!(got[0].remote_id, "occ1");
            assert_eq!(got[0].subject, "Standup");
            assert_eq!(got[0].organizer_address.as_deref(), Some("sam@x.com"));

            // A later bare update (times moved) keeps the details.
            upsert_event(c, a, &parse_event(&bare("occ1", "2026-10-27T23:00:00", "2026-10-27T23:15:00")).unwrap())?;
            let got = event_by_remote(c, a, "occ1")?.unwrap();
            assert_eq!((got.start_at.as_str(), got.subject.as_str()), ("2026-10-27T23:00:00Z", "Standup"));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn reminders_are_read_from_events_and_kept_when_an_update_leaves_them_out() {
        let with = |on: Option<bool>| {
            let mut v = timed("e", "2026-10-27T03:00:00", "2026-10-27T03:30:00");
            v["reminderMinutesBeforeStart"] = json!(30);
            match on {
                Some(on) => v["isReminderOn"] = json!(on),
                None => drop(v.as_object_mut().unwrap().remove("isReminderOn")),
            }
            parse_event(&v).unwrap()
        };
        assert_eq!(with(Some(true)).reminders, Some(Reminders::At(vec![30])));
        assert_eq!(with(Some(false)).reminders, Some(Reminders::At(vec![])), "off, whatever the minutes say");
        assert_eq!(with(None).reminders, None);

        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let stored = |c: &Connection| c.query_row("SELECT reminders FROM events", [], |r| r.get::<_, Option<String>>(0)).unwrap();
            upsert_event(c, a, &with(None))?;
            assert_eq!(missing_details(c, a, 10)?, ["e"], "its reminder isn't known: fetch it");
            upsert_event(c, a, &with(Some(true)))?;
            assert!(missing_details(c, a, 10)?.is_empty());
            upsert_event(c, a, &with(None))?;
            assert_eq!(stored(c).as_deref(), Some("[30]"));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_new_event_keeps_its_reminder_and_isnt_reminded_about_twice() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let new = crate::outbox::NewEvent {
                subject: "Call".into(),
                start: "2026-10-27T03:00:00Z".into(),
                end: "2026-10-27T03:30:00Z".into(),
                all_day: false,
                location: None,
                time_zone: "UTC".into(), calendar: None,
                details: crate::event_edit::EventChanges { reminder: Some(crate::event_edit::Reminder { minutes: Some(10) }), ..Default::default() },
            };
            let placeholder = create(c, a, &new, ("b@x.com", None))?.remote_id;
            let row = |c: &Connection| {
                c.query_row("SELECT remote_id, reminders, reminded_start, reminded_at FROM events", [], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?))
                })
                .unwrap()
            };
            assert_eq!(row(c).1, "[10]");
            c.execute("UPDATE events SET reminded_start = start_at, reminded_at = '2026-10-27T02:55:00Z'", [])?;
            finish_create(c, a, &placeholder, &timed("real", "2026-10-27T03:00:00", "2026-10-27T03:30:00"))?;
            let (id, _, start, at) = row(c);
            assert_eq!((id.as_str(), start.as_deref(), at.as_deref()), ("real", Some("2026-10-27T03:00:00Z"), Some("2026-10-27T02:55:00Z")));

            let changes = crate::event_edit::EventChanges { reminder: Some(crate::event_edit::Reminder { minutes: None }), ..Default::default() };
            crate::event_edit::apply_locally(c, a, "real", &changes)?;
            assert_eq!(row(c).1, "[]", "turned off at once, before the server hears");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_series_master_is_found_by_id_but_never_listed() {
        // A recurring invite's event is the series master: the invite card reads it by id.
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let mut master = parse_event(&timed("series", "2026-11-16T23:30:00", "2026-11-17T00:00:00")).unwrap();
            master.event_type = "seriesMaster".into();
            master.response = Some("notResponded".into());
            upsert_event(c, a, &master)?;
            let got = event_by_remote(c, a, "series")?.expect("the master is found");
            assert_eq!((got.event_type.as_str(), got.subject.as_str()), ("seriesMaster", "Event series"));
            assert!(list_events(c, "2026-11-16T13:00:00Z", "2026-11-17T13:00:00Z", "2026-11-17", "2026-11-18")?.is_empty());

            respond(c, a, "series", crate::outbox::Rsvp::Accept)?;
            assert_eq!(event_by_remote(c, a, "series")?.unwrap().response.as_deref(), Some("accepted"));

            // Its next meeting, not one that's over, nor another series'.
            for (id, start, end, of) in [("past", "2026-11-09T23:30:00", "2026-11-10T00:00:00", "series"), ("next", "2026-11-16T23:30:00", "2026-11-17T00:00:00", "series"), ("later", "2026-11-23T23:30:00", "2026-11-24T00:00:00", "series"), ("other", "2026-11-12T23:30:00", "2026-11-13T00:00:00", "elsewhere")] {
                let mut o = parse_event(&timed(id, start, end)).unwrap();
                o.event_type = "occurrence".into();
                o.series_master_id = Some(of.into());
                upsert_event(c, a, &o)?;
            }
            assert_eq!(next_occurrence(c, a, "series", "2026-11-11T00:00:00Z")?.map(|e| e.remote_id).as_deref(), Some("next"));
            assert_eq!(next_occurrence(c, a, "series", "2026-11-30T00:00:00Z")?, None);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn bare_single_events_are_queued_for_fetching_and_keep_details_once_fetched() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            let bare = json!({
                "id": "solo",
                "start": { "dateTime": "2026-10-27T03:00:00.0000000", "timeZone": "UTC" },
                "end": { "dateTime": "2026-10-27T04:00:00.0000000", "timeZone": "UTC" },
            });
            upsert_event(c, a, &parse_event(&bare).unwrap())?;
            assert_eq!(missing_details(c, a, 10)?, vec!["solo".to_string()]);
            upsert_event(c, a, &parse_event(&timed("solo", "2026-10-27T03:00:00", "2026-10-27T04:00:00")).unwrap())?;
            assert!(missing_details(c, a, 10)?.is_empty());
            upsert_event(c, a, &parse_event(&bare).unwrap())?;
            assert_eq!(event_by_remote(c, a, "solo")?.unwrap().subject, "Event solo");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn created_events_show_at_once_and_swap_to_the_server_copy() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", Some("Boris"), b"t")?.id;
            let new = crate::outbox::NewEvent {
                subject: "Lunch with Sam".into(), start: "2026-10-30T02:00:00Z".into(), end: "2026-10-30T02:30:00Z".into(),
                all_day: false, location: None, time_zone: "UTC".into(), calendar: None, details: Default::default(),
            };
            let local = create(c, a, &new, ("b@x.com", Some("Boris")))?;
            assert!(local.remote_id.starts_with("local:"));
            assert_eq!(local.response.as_deref(), Some("organizer"));
            let got = list_events(c, "2026-10-29T13:00:00Z", "2026-10-30T13:00:00Z", "2026-10-30", "2026-10-31")?;
            assert_eq!(got.len(), 1);
            assert!(crate::outbox::busy_remote_ids(c, a)?.contains(&local.remote_id));

            finish_create(c, a, &local.remote_id, &timed("srv-1", "2026-10-30T02:00:00", "2026-10-30T02:30:00"))?;
            let got = list_events(c, "2026-10-29T13:00:00Z", "2026-10-30T13:00:00Z", "2026-10-30", "2026-10-31")?;
            assert_eq!(got.iter().map(|e| e.remote_id.as_str()).collect::<Vec<_>>(), vec!["srv-1"]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn an_event_deleted_while_being_created_is_deleted_on_the_server_and_stays_gone() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", Some("Boris"), b"t")?.id;
            let new = crate::outbox::NewEvent {
                subject: "Lunch with Sam".into(), start: "2026-10-30T02:00:00Z".into(), end: "2026-10-30T02:30:00Z".into(),
                all_day: false, location: None, time_zone: "UTC".into(), calendar: None, details: Default::default(),
            };
            let window = |c: &Connection| list_events(c, "2026-10-29T13:00:00Z", "2026-10-30T13:00:00Z", "2026-10-30", "2026-10-31");
            let queued = |c: &Connection| -> Result<Vec<(String, String, String)>> {
                let mut s = c.prepare("SELECT remote_id, json_extract(op, '$.type'), status FROM outbox ORDER BY id")?;
                let rows = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
                Ok(rows)
            };

            // Deleted before the create went out: both just go.
            let early = create(c, a, &new, ("b@x.com", Some("Boris")))?;
            remove(c, a, &early.remote_id, false, None)?;
            assert!(queued(c)?.is_empty());
            assert!(window(c)?.is_empty());

            // Deleted while the create is on its way: the delete waits for it, then targets
            // the real event, which doesn't come back in the meantime.
            let local = create(c, a, &new, ("b@x.com", Some("Boris")))?;
            c.execute("UPDATE outbox SET status = 'inflight' WHERE remote_id = ?1", [&local.remote_id])?;
            remove(c, a, &local.remote_id, false, None)?;
            assert!(window(c)?.is_empty());
            finish_create(c, a, &local.remote_id, &timed("srv-1", "2026-10-30T02:00:00", "2026-10-30T02:30:00"))?;
            c.execute("DELETE FROM outbox WHERE status = 'inflight'", [])?; // the drain's own cleanup
            assert!(window(c)?.is_empty(), "the created event isn't shown again");
            assert_eq!(queued(c)?, vec![("srv-1".to_string(), "deleteEvent".to_string(), "pending".to_string())]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn days_outside_the_window_are_replaced_by_what_the_server_has() {
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = crate::db::upsert_account(c, "microsoft", "a@x.com", None, b"t")?.id;
            save_sync_state(c, a, &SyncState { delta_link: Some("d".into()), window_start: "2026-10-01T00:00:00Z".into(), window_end: "2027-02-28T00:00:00Z".into() })?;
            let event = |id: &str, start: &str, end: &str| parse_event(&timed(id, start, end)).unwrap();
            let ids = |c: &Connection| -> Vec<String> {
                list_events(c, "2027-01-01T00:00:00Z", "2027-12-31T00:00:00Z", "2027-01-01", "2027-12-31").unwrap().into_iter().map(|e| e.remote_id).collect()
            };
            upsert_event(c, a, &event("synced", "2027-02-27T09:00:00.0000000", "2027-02-27T10:00:00.0000000"))?;
            let days = |from: &str, to: &str| Range { from: format!("{from}T00:00:00Z"), to: format!("{to}T00:00:00Z"), from_date: from.into(), to_date: to.into() };
            let week = days("2027-02-25", "2027-03-04");
            let june = days("2027-06-01", "2027-06-08");
            let store = |c: &Connection, range: &Range, events: &[EventUpsert]| store_range(c, a, None, range, events, &crate::outbox::busy_remote_ids(c, a).unwrap());
            store(c, &week, &[
                event("far", "2027-03-02T09:00:00.0000000", "2027-03-02T10:00:00.0000000"),
                event("moved", "2027-03-03T09:00:00.0000000", "2027-03-03T10:00:00.0000000"),
                event("unlisted", "2027-02-26T09:00:00.0000000", "2027-02-26T10:00:00.0000000"),
            ])?;
            assert_eq!(ids(c), ["synced", "far", "moved"], "what's in the window is delta's to say");

            // Looked at again: one is gone. What another week showed stays.
            store(c, &june, &[event("june", "2027-06-02T09:00:00.0000000", "2027-06-02T10:00:00.0000000")])?;
            store(c, &week, &[event("far", "2027-03-02T09:00:00.0000000", "2027-03-02T10:00:00.0000000")])?;
            assert_eq!(ids(c), ["synced", "far", "june"]);

            // One you've just deleted, or answered, isn't touched while that's on its way.
            let far = event_by_remote(c, a, "far")?.unwrap();
            respond(c, a, &far.remote_id, crate::outbox::Rsvp::Decline)?;
            store(c, &week, &[event("far", "2027-03-02T09:00:00.0000000", "2027-03-02T10:00:00.0000000")])?;
            assert_eq!(event_by_remote(c, a, "far")?.unwrap().response.as_deref(), Some("declined"));
            remove(c, a, "june", false, None)?;
            store(c, &june, &[event("june", "2027-06-02T09:00:00.0000000", "2027-06-02T10:00:00.0000000")])?;
            assert_eq!(ids(c), ["synced", "far"]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn all_day_events_outside_the_window_go_by_the_days_on_screen() {
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = crate::db::upsert_account(c, "google", "a@x.com", None, b"t")?.id;
            save_sync_state(c, a, &SyncState { delta_link: None, window_start: "2026-10-01T00:00:00Z".into(), window_end: "2027-02-28T00:00:00Z".into() })?;
            let all_day = |id: &str, start: &str, end: &str| {
                let mut v = timed(id, &format!("{start}T00:00:00.0000000"), &format!("{end}T00:00:00.0000000"));
                v["isAllDay"] = json!(true);
                parse_event(&v).unwrap()
            };
            // A day in New York, where it starts and ends at five UTC.
            let day = |from: &str, to: &str| Range { from: format!("{from}T05:00:00Z"), to: format!("{to}T05:00:00Z"), from_date: from.into(), to_date: to.into() };
            let ids = |c: &Connection| -> Vec<String> { list_events(c, "", "", "2027-02-01", "2027-12-31").unwrap().into_iter().map(|e| e.remote_id).collect() };
            // The day the window ends on: it's over by then there, so delta doesn't have it.
            store_range(c, a, None, &day("2027-02-28", "2027-03-01"), &[all_day("last", "2027-02-28", "2027-03-01")], &HashSet::new())?;
            store_range(c, a, None, &day("2027-03-02", "2027-03-03"), &[all_day("tuesday", "2027-03-02", "2027-03-03")], &HashSet::new())?;
            assert_eq!(ids(c), ["last", "tuesday"]);
            // The day before says nothing about Tuesday, though that has begun in UTC.
            store_range(c, a, None, &day("2027-03-01", "2027-03-02"), &[], &HashSet::new())?;
            assert_eq!(ids(c), ["last", "tuesday"]);
            store_range(c, a, None, &day("2027-03-02", "2027-03-03"), &[], &HashSet::new())?;
            assert_eq!(ids(c), ["last"]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn days_outside_the_window_dont_undo_a_change_to_a_series() {
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|c| {
            // Its calendar hasn't synced yet: everything is outside.
            let a = crate::db::upsert_account(c, "microsoft", "a@x.com", None, b"t")?.id;
            let occurrence = |response: &str| {
                let mut v = timed("occ", "2027-03-02T09:00:00.0000000", "2027-03-02T10:00:00.0000000");
                v["type"] = json!("occurrence");
                v["seriesMasterId"] = json!("series");
                v["responseStatus"] = json!({ "response": response });
                parse_event(&v).unwrap()
            };
            let week = Range { from: "2027-03-01T00:00:00Z".into(), to: "2027-03-08T00:00:00Z".into(), from_date: "2027-03-01".into(), to_date: "2027-03-08".into() };
            store_range(c, a, None, &week, &[occurrence("accepted")], &HashSet::new())?;
            let busy = HashSet::from(["series".to_string()]);
            store_range(c, a, None, &week, &[occurrence("declined")], &busy)?;
            assert_eq!(event_by_remote(c, a, "occ")?.unwrap().response.as_deref(), Some("accepted"));
            store_range(c, a, None, &week, &[], &busy)?;
            assert!(event_by_remote(c, a, "occ")?.is_some());
            // Deleted here, and an answer from before that comes in.
            delete_event(c, a, "occ")?;
            store_range(c, a, None, &week, &[occurrence("accepted")], &busy)?;
            assert!(event_by_remote(c, a, "occ")?.is_none());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn an_occurrence_the_window_reaches_takes_its_series_details_again() {
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = crate::db::upsert_account(c, "microsoft", "a@x.com", None, b"t")?.id;
            save_sync_state(c, a, &SyncState { delta_link: None, window_start: "2026-10-01T00:00:00Z".into(), window_end: "2027-02-28T00:00:00Z".into() })?;
            let mut full = timed("occ", "2027-03-02T09:00:00.0000000", "2027-03-02T10:00:00.0000000");
            full["type"] = json!("occurrence");
            full["seriesMasterId"] = json!("series");
            let week = Range { from: "2027-03-01T00:00:00Z".into(), to: "2027-03-08T00:00:00Z".into(), from_date: "2027-03-01".into(), to_date: "2027-03-08".into() };
            store_range(c, a, None, &week, &[parse_event(&full).unwrap()], &HashSet::new())?;
            let mut master = timed("series", "2026-10-06T09:00:00.0000000", "2026-10-06T10:00:00.0000000");
            master["type"] = json!("seriesMaster");
            master["subject"] = json!("Renamed since");
            upsert_event(c, a, &parse_event(&master).unwrap())?;
            // Delta's form: no details, which come from the series.
            let bare = json!({ "id": "occ", "type": "occurrence", "seriesMasterId": "series", "start": full["start"], "end": full["end"] });
            forget_outside(c, a, "occ")?;
            upsert_event(c, a, &parse_event(&bare).unwrap())?;
            assert_eq!(event_by_remote(c, a, "occ")?.unwrap().subject, "Renamed since");
            // Only what came from outside the window goes: details synced in full stay.
            upsert_event(c, a, &parse_event(&full).unwrap())?;
            forget_outside(c, a, "occ")?;
            assert!(event_by_remote(c, a, "occ")?.is_some());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn window_staleness() {
        let (s, e) = fresh_window();
        assert!(!window_is_stale(&s, &e));
        assert!(window_is_stale("2026-01-01T00:00:00Z", "2026-02-01T00:00:00Z"));
        assert!(window_is_stale("garbage", &e));
    }
}
