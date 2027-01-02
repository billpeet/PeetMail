-- A Google account's calendars (gcal.rs). The primary one's sync state stays in calendar_sync;
-- the others, synced while they're shown, keep theirs here.
CREATE TABLE calendars (
  account_id        INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  remote_id         TEXT NOT NULL,
  name              TEXT NOT NULL,
  color             TEXT,             -- #rrggbb, as in Google Calendar
  role              TEXT NOT NULL,    -- owner | writer | writerWithoutPrivateAccess | reader | freeBusyReader
  mine              INTEGER NOT NULL DEFAULT 0, -- it's the account's: "owner" is anyone who manages it
  meet              INTEGER,          -- events in it can have a Google Meet; NULL when not said
  is_primary        INTEGER NOT NULL DEFAULT 0,
  shown             INTEGER NOT NULL,
  position          INTEGER NOT NULL DEFAULT 0,
  turned            INTEGER NOT NULL DEFAULT 0, -- times turned on or off: what was asked before doesn't count
  delta_link        TEXT,
  window_start      TEXT,
  window_end        TEXT,
  default_reminders TEXT,
  PRIMARY KEY (account_id, remote_id)
);

-- Which of them an event is in; NULL for the account's own calendar. The same event can be in
-- several, so these have "<calendar>/<event>" as their remote_id.
ALTER TABLE events ADD COLUMN calendar_id TEXT;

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
  CASE WHEN e.has_details = 1 THEN e.response ELSE COALESCE(e.response, m.response) END AS response,
  CASE WHEN e.has_details = 1 THEN e.is_organizer ELSE COALESCE(m.is_organizer, 0) END AS is_organizer,
  e.is_cancelled,
  CASE WHEN e.has_details = 1 THEN e.show_as ELSE m.show_as END AS show_as,
  CASE WHEN e.has_details = 1 THEN e.join_url ELSE m.join_url END AS join_url,
  CASE WHEN e.has_details = 1 THEN e.web_link ELSE m.web_link END AS web_link,
  CASE WHEN e.has_details = 1 THEN e.preview ELSE COALESCE(m.preview, '') END AS preview,
  e.event_type, e.series_master_id, e.has_details,
  COALESCE(e.reminders, m.reminders) AS reminders, e.reminded_start, e.reminded_at,
  e.calendar_id, k.name AS calendar_name, k.color AS calendar_color,
  -- One that's no longer listed is nobody's, and doesn't show.
  CASE WHEN e.calendar_id IS NULL THEN 'owner' ELSE COALESCE(k.role, 'none') END AS calendar_role,
  CASE WHEN e.calendar_id IS NULL THEN 1 ELSE COALESCE(k.mine, 0) END AS calendar_mine,
  COALESCE(k.shown, e.calendar_id IS NULL) AS calendar_shown
FROM events e
LEFT JOIN events m ON m.account_id = e.account_id AND m.remote_id = e.series_master_id
LEFT JOIN calendars k ON k.account_id = e.account_id AND (k.remote_id = e.calendar_id OR (e.calendar_id IS NULL AND k.is_primary = 1))
WHERE e.event_type <> 'seriesMaster';
