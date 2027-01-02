//! Meeting reminders: which events to announce, when, and what the notification says.
//!
//! Each event's reminder time is synced with it (`events.reminders`). A check every few
//! seconds (lib.rs) finds the ones whose time has come and marks them, so each reminds once
//! however often PeetMail restarts. A meeting that moves reminds again. One missed while the
//! PC slept still shows, unless the meeting is over or well under way.

use chrono::{DateTime, Duration, Local, NaiveDate, SecondsFormat, TimeZone, Utc};
use rusqlite::{params, Connection};

use crate::calendar::{self, Event};
use crate::context::Core;
use crate::error::Result;
use crate::notify::{Target, Toast};
use crate::{background, db};

/// How far ahead to look: the longest reminder Google allows is four weeks.
const LONGEST_DAYS: i64 = 28;
/// How long into a meeting a missed reminder is still worth showing.
const LATE_MINUTES: i64 = 60;
/// More than this many at once become one summary.
const MAX_TOASTS: usize = 3;

/// When to remind about an event.
#[derive(Debug, Clone, PartialEq)]
pub enum Reminders {
    /// The calendar's own reminders apply (Google).
    Default,
    /// Minutes before the start; empty for none.
    At(Vec<i64>),
}

impl Reminders {
    /// As stored in `events.reminders`.
    pub fn stored(&self) -> String {
        match self {
            Reminders::Default => "default".into(),
            Reminders::At(minutes) => serde_json::json!(minutes).to_string(),
        }
    }
}

/// The clock and time zone notifications are written in.
struct Clock<Tz: TimeZone> {
    now: DateTime<Utc>,
    zone: Tz,
    hour12: bool,
}

/// UTC, in the format event times are stored in.
fn stamp(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Midnight at the start of a local day.
fn midnight<Tz: TimeZone>(zone: &Tz, day: NaiveDate) -> DateTime<Utc> {
    let midnight = day.and_time(chrono::NaiveTime::MIN);
    // Where the clocks go forward at midnight, that day starts at 1:00.
    let local = zone.from_local_datetime(&midnight).earliest().or_else(|| zone.from_local_datetime(&(midnight + Duration::hours(1))).earliest());
    local.map_or_else(|| midnight.and_utc(), |t| t.with_timezone(&Utc))
}

/// An event boundary as an instant (all-day events start and end at local midnight).
fn instant<Tz: TimeZone>(zone: &Tz, at: &str, all_day: bool) -> Option<DateTime<Utc>> {
    if all_day {
        return at.parse::<NaiveDate>().ok().map(|d| midnight(zone, d));
    }
    DateTime::parse_from_rfc3339(at).ok().map(|t| t.with_timezone(&Utc))
}

/// The events to remind about by `clock.now` + `ahead`, marked so they aren't found again.
fn take_due<Tz: TimeZone>(conn: &mut Connection, clock: &Clock<Tz>, ahead: Duration) -> Result<Vec<Event>> {
    struct Row {
        id: i64,
        account_id: i64,
        remote_id: String,
        start_at: String,
        end_at: String,
        all_day: bool,
        reminders: String,
        calendar_default: Option<String>,
        reminded_start: Option<String>,
        reminded_at: Option<String>,
    }
    let through = clock.now + ahead;
    let tx = conn.transaction()?;
    let rows: Vec<Row> = {
        // Dates and instants compare as text; a day or two of slack covers any time zone.
        let mut stmt = tx.prepare_cached(
            "SELECT id, account_id, remote_id, start_at, end_at, is_all_day, reminders,
                    CASE WHEN calendar_id IS NULL THEN (SELECT default_reminders FROM calendar_sync s WHERE s.account_id = event_view.account_id)
                         ELSE (SELECT default_reminders FROM calendars k WHERE k.account_id = event_view.account_id AND k.remote_id = calendar_id) END,
                    -- A series made here was one event until the server had it, and may have
                    -- reminded by then: that's on its master, and was about this start.
                    COALESCE(reminded_start, (SELECT m.reminded_start FROM events m WHERE m.account_id = event_view.account_id AND m.remote_id = event_view.series_master_id)),
                    COALESCE(reminded_at, (SELECT m.reminded_at FROM events m WHERE m.account_id = event_view.account_id AND m.remote_id = event_view.series_master_id))
             FROM event_view
             WHERE account_id IN (SELECT id FROM accounts WHERE token_blob IS NOT NULL)
               AND start_at >= ?1 AND start_at < ?2
               AND (calendar_id IS NULL OR calendar_shown = 1)
               AND reminders <> '[]' AND is_cancelled = 0 AND COALESCE(response, '') <> 'declined'
             ORDER BY start_at, account_id, id",
        )?;
        let from = (clock.now - Duration::days(2)).date_naive().to_string();
        let to = (through + Duration::days(LONGEST_DAYS + 2)).date_naive().to_string();
        let rows = stmt.query_map(params![from, to], |r| {
            Ok(Row {
                id: r.get(0)?,
                account_id: r.get(1)?,
                remote_id: r.get(2)?,
                start_at: r.get(3)?,
                end_at: r.get(4)?,
                all_day: r.get(5)?,
                reminders: r.get(6)?,
                calendar_default: r.get(7)?,
                reminded_start: r.get(8)?,
                reminded_at: r.get(9)?,
            })
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };

    let mut out: Vec<Event> = Vec::new();
    for r in rows {
        let minutes = match (r.reminders.as_str(), r.all_day) {
            // Google keeps separate defaults for all-day events, which its API doesn't give out.
            ("default", true) => continue,
            ("default", false) => r.calendar_default.unwrap_or_default(),
            (own, _) => own.to_string(),
        };
        let minutes: Vec<i64> = serde_json::from_str(&minutes).unwrap_or_default();
        let (Some(start), Some(end)) = (instant(&clock.zone, &r.start_at, r.all_day), instant(&clock.zone, &r.end_at, r.all_day)) else { continue };
        // Over, or too far in to be news. An all-day event counts through its first day.
        let late = match end - start {
            _ if r.all_day => r.start_at.parse::<NaiveDate>().ok().and_then(|d| d.succ_opt()).map_or_else(|| Duration::days(1), |next| midnight(&clock.zone, next) - start),
            // One with no length (a deadline) is worth a mention just after too.
            none if none <= Duration::zero() => Duration::minutes(5),
            length => length.min(Duration::minutes(LATE_MINUTES)),
        };
        if clock.now >= start + late {
            continue;
        }
        let done = r.reminded_at.filter(|_| r.reminded_start.as_deref() == Some(r.start_at.as_str()));
        // The latest of its reminders that's due and hasn't been shown.
        let due = minutes.iter().filter_map(|m| Duration::try_minutes(*m)).map(|m| start - m).filter(|at| *at <= through && done.as_deref().is_none_or(|d| stamp(*at).as_str() > d)).max();
        let Some(due) = due else { continue };
        tx.execute("UPDATE events SET reminded_start = ?2, reminded_at = ?3 WHERE id = ?1", params![r.id, r.start_at, stamp(through)])?;
        let Some(event) = calendar::event_by_remote(&tx, r.account_id, &r.remote_id)? else { continue };
        if !reminded_elsewhere(&tx, &event, &stamp(due))? {
            out.push(event);
        }
    }
    tx.commit()?;
    Ok(out)
}

/// Whether the same meeting in another account or calendar has reminded about `event` already, now or
/// in an earlier check (the accounts sync separately), for a reminder due at `due`.
fn reminded_elsewhere(conn: &Connection, event: &Event, due: &str) -> Result<bool> {
    let mut stmt = conn.prepare_cached(
        "SELECT account_id, remote_id FROM event_view
         WHERE (account_id <> ?1 OR calendar_id IS NOT ?4) AND start_at = ?2 AND reminded_start = ?2 AND reminded_at >= ?3",
    )?;
    let rows = stmt.query_map(params![event.account_id, event.start_at, due, event.calendar_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (account_id, remote_id) = row?;
        if calendar::event_by_remote(conn, account_id, &remote_id)?.is_some_and(|e| same_meeting(&e, event)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether two events are one meeting that's in two of your accounts. Events don't keep a
/// shared id, so it takes the same organizer too: one name at one time can be two meetings.
fn same_meeting(a: &Event, b: &Event) -> bool {
    let organizer = |e: &Event| e.organizer_address.as_deref().map(str::to_lowercase);
    (a.account_id, &a.calendar_id) != (b.account_id, &b.calendar_id)
        && (&a.subject, &a.start_at, &a.end_at) == (&b.subject, &b.start_at, &b.end_at)
        && organizer(a).is_some_and(|o| organizer(b) == Some(o))
}

/// "2:00 pm" or "14:00", as the app shows times.
fn time<Tz: TimeZone>(clock: &Clock<Tz>, t: DateTime<Utc>) -> String {
    let t = t.with_timezone(&clock.zone).naive_local();
    t.format(if clock.hour12 { "%-I:%M %P" } else { "%H:%M" }).to_string()
}

/// "Today", "Tomorrow", or "Fri 2 Jan".
fn day<Tz: TimeZone>(clock: &Clock<Tz>, d: NaiveDate) -> String {
    let today = clock.now.with_timezone(&clock.zone).date_naive();
    match (d - today).num_days() {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        _ => d.format("%a %-d %b").to_string(),
    }
}

/// How far off the event is, and when: "In 15 minutes, 14:00–14:30".
fn when<Tz: TimeZone>(clock: &Clock<Tz>, e: &Event) -> String {
    let (Some(start), Some(end)) = (instant(&clock.zone, &e.start_at, e.is_all_day), instant(&clock.zone, &e.end_at, e.is_all_day)) else {
        return String::new();
    };
    let local = |t: DateTime<Utc>| t.with_timezone(&clock.zone).date_naive();
    if e.is_all_day {
        return format!("{}, all day", day(clock, local(start)));
    }
    let count = |n: i64| if n == 1 { "1 minute".to_string() } else { format!("{n} minutes") };
    let secs = (start - clock.now).num_seconds();
    let off = match secs {
        ..=-60 => format!("Started {} ago", count(-secs / 60)),
        -59..=0 => "Starting now".into(),
        // Rounded up: a check a few seconds late still says 15.
        1..=3540 => format!("In {}", count((secs + 59) / 60)),
        3541..=3600 => "In 1 hour".into(),
        _ => day(clock, local(start)),
    };
    if end > start && local(end) == local(start) {
        format!("{off}, {}–{}", time(clock, start), time(clock, end))
    } else {
        format!("{off}, {}", time(clock, start))
    }
}

fn title(e: &Event) -> &str {
    if e.subject.trim().is_empty() { "(no title)" } else { &e.subject }
}

fn toasts<Tz: TimeZone>(clock: &Clock<Tz>, events: &[Event]) -> Vec<Toast> {
    if events.len() > MAX_TOASTS {
        let names = events.iter().take(MAX_TOASTS).map(title).collect::<Vec<_>>().join(", ");
        let body = format!("{names} and {} more", events.len() - MAX_TOASTS);
        return vec![Toast { title: format!("{} events coming up", events.len()), body, open: None, join: false, always: true }];
    }
    events
        .iter()
        .map(|e| {
            // A location that's only a link says nothing worth reading: name the meeting instead.
            let place = e.location.clone().filter(|l| !l.trim_start().to_ascii_lowercase().starts_with("http")).or_else(|| e.join_provider.clone());
            let when = when(clock, e);
            Toast {
                title: title(e).to_string(),
                body: place.map_or_else(|| when.clone(), |p| format!("{when}\n{p}")),
                open: Some(Target::Event(e.account_id, e.remote_id.clone())),
                join: e.join_url.is_some(),
                always: true,
            }
        })
        .collect()
}

/// Shows the reminders that are due.
///
/// A phone's background run comes every 15 minutes at best, so it shows those due before the
/// next one as well: a few minutes early is better than after the meeting started.
pub fn remind(core: &Core) {
    let state = core.state();
    let result = (|| {
        let prefs = state.preferences()?;
        if !prefs.event_reminders {
            return Ok(vec![]);
        }
        let ahead = if core.is_background() { background::interval_minutes(&prefs.check_mail).unwrap_or(0) } else { 0 };
        state.db.with(|c| {
            let hour12 = db::get_setting(c, KEY_HOUR12)?.as_deref() == Some("1");
            let clock = Clock { now: Utc::now(), zone: Local, hour12 };
            let events = take_due(c, &clock, Duration::minutes(ahead.into()))?;
            Ok(toasts(&clock, &events))
        })
    })();
    match result {
        Ok(t) => core.notify(t),
        Err(e) => log::error!("meeting reminders: {e}"),
    }
}

/// Whether times are written as "2:00 pm". The page knows (it follows the system's language),
/// and tells Rust when it starts.
pub const KEY_HOUR12: &str = "hour12";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::{upsert_event, EventUpsert};
    use crate::db::Db;
    use chrono::FixedOffset;

    fn clock(now: &str) -> Clock<FixedOffset> {
        // Brisbane: all-day events start at 14:00 UTC the day before.
        Clock { now: now.parse().unwrap(), zone: FixedOffset::east_opt(10 * 3600).unwrap(), hour12: false }
    }

    fn event(id: &str, start: &str, end: &str, reminders: Reminders) -> EventUpsert {
        EventUpsert {
            remote_id: id.into(),
            subject: format!("Event {id}"),
            start_at: start.into(),
            end_at: end.into(),
            is_all_day: start.len() == 10,
            location: None,
            organizer_name: None,
            organizer_address: None,
            attendees_json: "[]".into(),
            response: Some("accepted".into()),
            is_organizer: false,
            is_cancelled: false,
            show_as: None,
            join_url: None,
            web_link: None,
            preview: String::new(),
            event_type: "singleInstance".into(),
            series_master_id: None,
            has_details: true,
            reminders: Some(reminders),
            calendar_id: None,
        }
    }

    fn at(minutes: &[i64]) -> Reminders {
        Reminders::At(minutes.to_vec())
    }

    /// The ids due at a time.
    fn due(c: &mut Connection, now: &str) -> Vec<String> {
        take_due(c, &clock(now), Duration::zero()).unwrap().into_iter().map(|e| e.remote_id).collect()
    }

    fn with_account(test: impl FnOnce(&mut Connection, i64)) {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "microsoft", "b@x.com", None, b"t")?.id;
            test(c, a);
            Ok(())
        })
        .unwrap();
    }

    const START: &str = "2026-10-27T03:00:00Z";
    const END: &str = "2026-10-27T03:30:00Z";

    #[test]
    fn another_google_calendars_reminders_are_its_own() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = db::upsert_account(c, "google", "b@x.com", None, b"t").unwrap().id;
            calendar::save_sync_state(c, a, &calendar::SyncState { delta_link: None, window_start: String::new(), window_end: String::new() }).unwrap();
            calendar::save_default_reminders(c, a, None, &[15]).unwrap();
            c.execute("INSERT INTO calendars (account_id, remote_id, name, role, shown) VALUES (?1, 'holidays', 'Holidays', 'reader', 1)", [a]).unwrap();
            calendar::save_default_reminders(c, a, Some("holidays"), &[]).unwrap();
            upsert_event(c, a, &event("mine", START, END, Reminders::Default)).unwrap();
            upsert_event(c, a, &EventUpsert { calendar_id: Some("holidays".into()), ..event("holidays/theirs", START, END, Reminders::Default) }).unwrap();
            assert_eq!(due(c, "2026-10-27T02:50:00Z"), ["mine"]);

            // The same meeting in both reminds once; what a calendar that's off left behind doesn't.
            let copy = |id: &str, calendar: Option<&str>| EventUpsert { calendar_id: calendar.map(String::from), subject: "Plan".into(), organizer_address: Some("team@g".into()), ..event(id, "2026-10-28T03:00:00Z", "2026-10-28T03:30:00Z", at(&[15])) };
            upsert_event(c, a, &copy("plan", None)).unwrap();
            upsert_event(c, a, &copy("holidays/plan", Some("holidays"))).unwrap();
            assert_eq!(due(c, "2026-10-28T02:50:00Z").len(), 1);
            c.execute("UPDATE calendars SET shown = 0", []).unwrap();
            upsert_event(c, a, &EventUpsert { calendar_id: Some("holidays".into()), ..event("holidays/late", "2026-10-29T03:00:00Z", "2026-10-29T03:30:00Z", at(&[15])) }).unwrap();
            assert!(due(c, "2026-10-29T02:50:00Z").is_empty());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn reminds_once_at_its_time_and_again_when_the_meeting_moves() {
        with_account(|c, a| {
            upsert_event(c, a, &event("e", START, END, at(&[15]))).unwrap();
            assert!(due(c, "2026-10-27T02:44:59Z").is_empty());
            assert_eq!(due(c, "2026-10-27T02:45:00Z"), ["e"]);
            assert!(due(c, "2026-10-27T02:45:05Z").is_empty(), "once");
            upsert_event(c, a, &event("e", START, END, at(&[15]))).unwrap();
            assert!(due(c, "2026-10-27T02:46:00Z").is_empty(), "a resync doesn't repeat it");

            upsert_event(c, a, &event("e", "2026-10-27T05:00:00Z", "2026-10-27T05:30:00Z", at(&[15]))).unwrap();
            assert!(due(c, "2026-10-27T02:50:00Z").is_empty());
            assert_eq!(due(c, "2026-10-27T04:45:00Z"), ["e"], "moved");
        });
    }

    #[test]
    fn each_of_several_reminders_shows_and_a_later_one_set_afterwards_does_too() {
        with_account(|c, a| {
            upsert_event(c, a, &event("e", START, END, at(&[1440, 10]))).unwrap();
            assert_eq!(due(c, "2026-10-26T03:00:00Z"), ["e"]);
            assert!(due(c, "2026-10-27T02:49:00Z").is_empty());
            assert_eq!(due(c, "2026-10-27T02:50:00Z"), ["e"]);
            upsert_event(c, a, &event("e", START, END, at(&[5]))).unwrap();
            assert!(due(c, "2026-10-27T02:51:00Z").is_empty());
            assert_eq!(due(c, "2026-10-27T02:55:00Z"), ["e"]);
        });
    }

    #[test]
    fn a_missed_reminder_shows_until_the_meeting_is_over_or_well_under_way() {
        with_account(|c, a| {
            upsert_event(c, a, &event("short", START, END, at(&[15]))).unwrap();
            upsert_event(c, a, &event("long", START, "2026-10-27T09:00:00Z", at(&[15]))).unwrap();
            upsert_event(c, a, &event("instant", START, START, at(&[0]))).unwrap();
            assert!(due(c, "2026-10-27T04:00:00Z").is_empty(), "an hour in");
            assert_eq!(due(c, "2026-10-27T03:30:00Z"), ["long"], "the short one has just ended");
            assert_eq!(due(c, "2026-10-27T03:04:00Z"), ["short", "instant"], "an event with no length still shows");
            upsert_event(c, a, &event("brief", START, "2026-10-27T03:02:00Z", at(&[15]))).unwrap();
            assert!(due(c, "2026-10-27T03:03:00Z").is_empty(), "over, however short");
        });
    }

    #[test]
    fn declined_cancelled_and_reminderless_events_stay_quiet_as_do_signed_out_accounts() {
        with_account(|c, a| {
            upsert_event(c, a, &EventUpsert { response: Some("declined".into()), ..event("declined", START, END, at(&[15])) }).unwrap();
            upsert_event(c, a, &EventUpsert { is_cancelled: true, ..event("cancelled", START, END, at(&[15])) }).unwrap();
            upsert_event(c, a, &event("none", START, END, at(&[]))).unwrap();
            upsert_event(c, a, &EventUpsert { reminders: None, ..event("unknown", START, END, at(&[])) }).unwrap();
            assert!(due(c, "2026-10-27T02:50:00Z").is_empty());

            upsert_event(c, a, &EventUpsert { response: Some("notResponded".into()), ..event("unanswered", START, END, at(&[15])) }).unwrap();
            c.execute("UPDATE accounts SET token_blob = NULL", []).unwrap();
            assert!(due(c, "2026-10-27T02:50:00Z").is_empty(), "signed out");
            c.execute("UPDATE accounts SET token_blob = x'00'", []).unwrap();
            assert_eq!(due(c, "2026-10-27T02:50:00Z"), ["unanswered"]);
        });
    }

    #[test]
    fn all_day_events_count_from_local_midnight() {
        with_account(|c, a| {
            // The evening before, 18:00 in Brisbane.
            upsert_event(c, a, &event("off", "2026-10-28", "2026-10-30", at(&[360]))).unwrap();
            assert!(due(c, "2026-10-27T07:59:00Z").is_empty());
            assert_eq!(due(c, "2026-10-27T08:00:00Z"), ["off"]);
            c.execute("UPDATE events SET reminded_at = NULL", []).unwrap();
            assert_eq!(due(c, "2026-10-28T13:59:00Z"), ["off"], "missed, but it's still the first day");
            c.execute("UPDATE events SET reminded_at = NULL", []).unwrap();
            assert!(due(c, "2026-10-28T14:00:00Z").is_empty(), "the second day");
        });
    }

    #[test]
    fn occurrences_take_their_series_reminder_and_google_events_their_calendars() {
        with_account(|c, a| {
            let bare = EventUpsert { has_details: false, reminders: None, series_master_id: Some("series".into()), event_type: "occurrence".into(), ..event("occ", START, END, at(&[])) };
            upsert_event(c, a, &bare).unwrap();
            upsert_event(c, a, &EventUpsert { event_type: "seriesMaster".into(), ..event("series", "2026-01-05T03:00:00Z", "2026-01-05T03:30:00Z", at(&[15])) }).unwrap();
            assert_eq!(due(c, "2026-10-27T02:45:00Z"), ["occ"]);

            let later = ("2026-10-27T06:00:00Z", "2026-10-27T06:30:00Z");
            upsert_event(c, a, &event("g", later.0, later.1, Reminders::Default)).unwrap();
            upsert_event(c, a, &event("g-day", "2026-10-27", "2026-10-28", Reminders::Default)).unwrap();
            assert!(due(c, "2026-10-27T05:55:00Z").is_empty(), "the calendar's reminders aren't known");
            calendar::save_sync_state(c, a, &calendar::SyncState { delta_link: None, window_start: String::new(), window_end: String::new() }).unwrap();
            calendar::save_default_reminders(c, a, None, &[30]).unwrap();
            assert_eq!(due(c, "2026-10-27T05:30:00Z"), ["g"]);
        });
    }

    #[test]
    fn a_meeting_on_two_calendars_reminds_once() {
        with_account(|c, a| {
            let b = db::upsert_account(c, "google", "b@gmail.com", None, b"t").unwrap().id;
            let by = |id: &str, who: Option<&str>| EventUpsert { subject: "Stand-up".into(), organizer_address: who.map(String::from), ..event(id, START, END, at(&[15])) };
            upsert_event(c, a, &by("e", Some("Sam@x.com"))).unwrap();
            upsert_event(c, b, &by("e", Some("sam@x.com"))).unwrap();
            assert_eq!(due(c, "2026-10-27T02:45:00Z"), ["e"]);
            assert!(due(c, "2026-10-27T02:45:05Z").is_empty());
            // Another team's, or one that doesn't say whose it is, is its own.
            upsert_event(c, a, &by("ours", Some("lee@x.com"))).unwrap();
            upsert_event(c, b, &by("theirs", Some("jo@y.com"))).unwrap();
            upsert_event(c, b, &by("whose", None)).unwrap();
            assert_eq!(due(c, "2026-10-27T02:45:30Z"), ["ours", "theirs", "whose"]);
            // Two of the same name in one calendar are two events.
            for id in ["x", "y"] {
                upsert_event(c, a, &EventUpsert { subject: "Interview".into(), ..event(id, START, END, at(&[15])) }).unwrap();
            }
            assert_eq!(due(c, "2026-10-27T02:46:00Z"), ["x", "y"]);
        });
    }

    #[test]
    fn a_meeting_that_reaches_the_second_calendar_late_doesnt_remind_again() {
        with_account(|c, a| {
            let b = db::upsert_account(c, "google", "b@gmail.com", None, b"t").unwrap().id;
            let copy = |minutes: &[i64]| EventUpsert { subject: "Stand-up".into(), organizer_address: Some("sam@x.com".into()), ..event("e", START, END, at(minutes)) };
            upsert_event(c, a, &copy(&[15])).unwrap();
            assert_eq!(due(c, "2026-10-27T02:50:00Z"), ["e"]);
            upsert_event(c, b, &copy(&[15, 5])).unwrap();
            assert!(due(c, "2026-10-27T02:51:00Z").is_empty(), "it was announced a minute ago");
            assert_eq!(due(c, "2026-10-27T02:55:00Z"), ["e"], "a reminder only this calendar has");
        });
    }

    #[test]
    fn one_occurrence_declined_here_stays_quiet_before_the_server_hears() {
        with_account(|c, a| {
            upsert_event(c, a, &EventUpsert { event_type: "seriesMaster".into(), response: Some("accepted".into()), ..event("series", "2026-01-05T03:00:00Z", "2026-01-05T03:30:00Z", at(&[15])) }).unwrap();
            for (id, start, end) in [("one", START, END), ("next", "2026-10-28T03:00:00Z", "2026-10-28T03:30:00Z")] {
                let bare = EventUpsert { has_details: false, reminders: None, response: None, series_master_id: Some("series".into()), event_type: "occurrence".into(), ..event(id, start, end, at(&[])) };
                upsert_event(c, a, &bare).unwrap();
            }
            calendar::respond(c, a, "one", crate::outbox::Rsvp::Decline).unwrap();
            let response = |c: &Connection, id: &str| calendar::event_by_remote(c, a, id).unwrap().unwrap().response;
            assert_eq!((response(c, "one").as_deref(), response(c, "next").as_deref()), (Some("declined"), Some("accepted")));
            assert!(due(c, "2026-10-27T02:50:00Z").is_empty());
            assert_eq!(due(c, "2026-10-28T02:50:00Z"), ["next"]);
            // Answering the series answers them all, and they follow it from then on.
            calendar::respond(c, a, "series", crate::outbox::Rsvp::Tentative).unwrap();
            assert_eq!(response(c, "one"), response(c, "next"));
            c.execute("UPDATE events SET response = 'declined' WHERE remote_id = 'series'", []).unwrap();
            assert_eq!(response(c, "one").as_deref(), Some("declined"));
        });
    }

    /// London in 2026: an hour ahead from 01:00 UTC on 29 March to 01:00 UTC on 25 October.
    #[derive(Clone, Copy)]
    struct London;

    impl London {
        fn at(hours: i32) -> FixedOffset {
            FixedOffset::east_opt(hours * 3600).unwrap()
        }

        fn is_summer(utc: &chrono::NaiveDateTime) -> bool {
            (stamp("2026-03-29T01:00:00Z".parse().unwrap())..stamp("2026-10-25T01:00:00Z".parse().unwrap())).contains(&stamp(utc.and_utc()))
        }
    }

    impl TimeZone for London {
        type Offset = FixedOffset;

        fn from_offset(_: &FixedOffset) -> Self {
            London
        }

        fn offset_from_local_date(&self, _: &NaiveDate) -> chrono::LocalResult<FixedOffset> {
            unimplemented!("deprecated")
        }

        fn offset_from_local_datetime(&self, local: &chrono::NaiveDateTime) -> chrono::LocalResult<FixedOffset> {
            let fits = |hours: i64| London::is_summer(&(*local - Duration::hours(hours))) == (hours == 1);
            match (fits(1), fits(0)) {
                (true, true) => chrono::LocalResult::Ambiguous(London::at(1), London::at(0)),
                (true, false) => chrono::LocalResult::Single(London::at(1)),
                (false, true) => chrono::LocalResult::Single(London::at(0)),
                (false, false) => chrono::LocalResult::None,
            }
        }

        fn offset_from_utc_date(&self, _: &NaiveDate) -> FixedOffset {
            unimplemented!("deprecated")
        }

        fn offset_from_utc_datetime(&self, utc: &chrono::NaiveDateTime) -> FixedOffset {
            London::at(London::is_summer(utc) as i32)
        }
    }

    #[test]
    fn an_all_day_event_counts_until_midnight_when_the_clocks_change() {
        // Clocks go forward in London on 29 March 2026 (23 hours) and back on 25 October (25).
        with_account(|c, a| {
            for (id, start, end, last, over) in [
                ("short", "2026-03-29", "2026-03-30", "2026-03-29T22:59:00Z", "2026-03-29T23:00:00Z"),
                ("long", "2026-10-25", "2026-10-26", "2026-10-25T23:59:00Z", "2026-10-26T00:00:00Z"),
            ] {
                upsert_event(c, a, &event(id, start, end, at(&[60]))).unwrap();
                let clock = |now: &str| Clock { now: now.parse().unwrap(), zone: London, hour12: false };
                assert!(take_due(c, &clock(over), Duration::zero()).unwrap().is_empty(), "{id}");
                assert_eq!(take_due(c, &clock(last), Duration::zero()).unwrap().len(), 1, "{id}");
            }
        });
    }

    #[test]
    fn a_series_that_reminded_before_the_server_had_it_doesnt_again() {
        with_account(|c, a| {
            let series = EventUpsert { event_type: "seriesMaster".into(), ..event("series", START, END, at(&[15])) };
            upsert_event(c, a, &series).unwrap();
            // What finish_create carries over from the placeholder.
            c.execute("UPDATE events SET reminded_start = ?1, reminded_at = '2026-10-27T02:45:00Z' WHERE remote_id = 'series'", [START]).unwrap();
            let occurrence = |id: &str, start: &str, end: &str| EventUpsert { series_master_id: Some("series".into()), event_type: "occurrence".into(), ..event(id, start, end, at(&[15])) };
            upsert_event(c, a, &occurrence("first", START, END)).unwrap();
            upsert_event(c, a, &occurrence("second", "2026-10-28T03:00:00Z", "2026-10-28T03:30:00Z")).unwrap();
            assert!(due(c, "2026-10-27T02:46:00Z").is_empty());
            assert_eq!(due(c, "2026-10-28T02:45:00Z"), ["second"]);
        });
    }

    #[test]
    fn a_background_run_shows_what_falls_due_before_the_next_one() {
        with_account(|c, a| {
            upsert_event(c, a, &event("e", START, END, at(&[15]))).unwrap();
            let run = |c: &mut Connection, now: &str| take_due(c, &clock(now), Duration::minutes(15)).unwrap().len();
            assert_eq!(run(c, "2026-10-27T02:29:00Z"), 0);
            assert_eq!(run(c, "2026-10-27T02:31:00Z"), 1);
            assert_eq!(run(c, "2026-10-27T02:46:00Z"), 0, "not again once it's really due");
        });
    }

    #[test]
    fn the_notification_says_how_soon_when_and_where() {
        with_account(|c, a| {
            let show = |now: &str, hour12: bool, e: EventUpsert| {
                upsert_event(c, a, &e).unwrap();
                let e = calendar::event_by_remote(c, a, &e.remote_id).unwrap().unwrap();
                toasts(&Clock { hour12, ..clock(now) }, &[e]).remove(0)
            };
            let e = || event("e", START, END, at(&[15]));
            let t = show("2026-10-27T02:45:04Z", false, EventUpsert { location: Some("Room 4".into()), ..e() });
            assert_eq!((t.title.as_str(), t.body.as_str()), ("Event e", "In 15 minutes, 13:00–13:30\nRoom 4"));
            assert_eq!((t.open, t.join, t.always), (Some(Target::Event(a, "e".into())), false, true));

            let link = "https://teams.microsoft.com/l/meetup-join/1";
            let t = show("2026-10-27T03:00:20Z", true, EventUpsert { location: Some(link.into()), subject: String::new(), ..e() });
            assert_eq!((t.title.as_str(), t.body.as_str(), t.join), ("(no title)", "Starting now, 1:00 pm–1:30 pm\nMicrosoft Teams", true));

            assert_eq!(show("2026-10-27T03:01:30Z", false, e()).body, "Started 1 minute ago, 13:00–13:30");
            assert_eq!(show("2026-10-27T02:00:03Z", false, e()).body, "In 1 hour, 13:00–13:30");
            assert_eq!(show("2026-10-27T01:00:00Z", false, e()).body, "Today, 13:00–13:30");
            assert_eq!(show("2026-10-26T03:00:00Z", false, e()).body, "Tomorrow, 13:00–13:30");
            assert_eq!(show("2026-10-20T03:00:00Z", false, e()).body, "Tue 27 Oct, 13:00–13:30");
            assert_eq!(show("2026-10-27T02:45:00Z", false, event("e", START, "2026-10-28T03:00:00Z", at(&[15]))).body, "In 15 minutes, 13:00");
            assert_eq!(show("2026-10-26T23:00:00Z", false, event("day", "2026-10-28", "2026-10-29", at(&[15]))).body, "Tomorrow, all day");
        });
    }

    #[test]
    fn many_at_once_become_one_summary() {
        with_account(|c, a| {
            for id in ["1", "2", "3", "4", "5"] {
                upsert_event(c, a, &event(id, START, END, at(&[15]))).unwrap();
            }
            let clock = clock("2026-10-27T02:45:00Z");
            let events = take_due(c, &clock, Duration::zero()).unwrap();
            let t = toasts(&clock, &events);
            assert_eq!(t.len(), 1);
            assert_eq!((t[0].title.as_str(), t[0].body.as_str()), ("5 events coming up", "Event 1, Event 2, Event 3 and 2 more"));
            assert_eq!(t[0].open, None);
        });
    }
}
