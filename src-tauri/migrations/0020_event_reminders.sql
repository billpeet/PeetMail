-- When to remind about each event (reminders.rs): a JSON list of minutes before the start,
-- '[]' for none, 'default' for the calendar's own reminders (Google), or NULL while it isn't
-- known: bare occurrences, whose reminder is their series master's, and events synced before
-- this column existed.
ALTER TABLE events ADD COLUMN reminders TEXT;
-- The last reminder shown: the start it was for (a moved meeting reminds again), and
-- through what time reminders for that start are done.
ALTER TABLE events ADD COLUMN reminded_start TEXT;
ALTER TABLE events ADD COLUMN reminded_at TEXT;
-- What 'default' means on this calendar: a JSON list of minutes.
ALTER TABLE calendar_sync ADD COLUMN default_reminders TEXT;

-- Fetch every event again, to learn its reminder.
UPDATE calendar_sync SET delta_link = NULL;

DROP VIEW event_view;
CREATE VIEW event_view AS
SELECT
  e.id, e.account_id, e.remote_id,
  CASE WHEN e.has_details = 1 THEN e.subject ELSE COALESCE(m.subject, e.subject) END AS subject,
  e.start_at, e.end_at, e.is_all_day,
  CASE WHEN e.has_details = 1 THEN e.location ELSE m.location END AS location,
  CASE WHEN e.has_details = 1 THEN e.organizer_name ELSE m.organizer_name END AS organizer_name,
  CASE WHEN e.has_details = 1 THEN e.organizer_address ELSE m.organizer_address END AS organizer_address,
  CASE WHEN e.has_details = 1 THEN e.attendees_json ELSE COALESCE(m.attendees_json, '[]') END AS attendees_json,
  CASE WHEN e.has_details = 1 THEN e.response ELSE m.response END AS response,
  CASE WHEN e.has_details = 1 THEN e.is_organizer ELSE COALESCE(m.is_organizer, 0) END AS is_organizer,
  e.is_cancelled,
  CASE WHEN e.has_details = 1 THEN e.show_as ELSE m.show_as END AS show_as,
  CASE WHEN e.has_details = 1 THEN e.join_url ELSE m.join_url END AS join_url,
  CASE WHEN e.has_details = 1 THEN e.web_link ELSE m.web_link END AS web_link,
  CASE WHEN e.has_details = 1 THEN e.preview ELSE COALESCE(m.preview, '') END AS preview,
  e.event_type, e.series_master_id, e.has_details,
  COALESCE(e.reminders, m.reminders) AS reminders, e.reminded_start, e.reminded_at
FROM events e
LEFT JOIN events m ON m.account_id = e.account_id AND m.remote_id = e.series_master_id
WHERE e.event_type <> 'seriesMaster';
