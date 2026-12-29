-- Drafts, scheduled sends and undo hold messages and folders by row id, so the id of one that's
-- deleted must never come back as another: a saved forward would go out with someone else's
-- mail. New rows get ids above the highest one ever deleted (db.rs), however it was deleted:
-- triggers also see rows that go with their folder or account.
CREATE TRIGGER messages_id_floor AFTER DELETE ON messages
WHEN OLD.id > COALESCE((SELECT MAX(id) FROM messages), 0)
BEGIN
  INSERT INTO settings (key, value) VALUES ('message_id_floor', CAST(OLD.id AS TEXT))
  ON CONFLICT (key) DO UPDATE SET value = excluded.value WHERE CAST(value AS INTEGER) < CAST(excluded.value AS INTEGER);
END;
CREATE TRIGGER folders_id_floor AFTER DELETE ON folders
WHEN OLD.id > COALESCE((SELECT MAX(id) FROM folders), 0)
BEGIN
  INSERT INTO settings (key, value) VALUES ('folder_id_floor', CAST(OLD.id AS TEXT))
  ON CONFLICT (key) DO UPDATE SET value = excluded.value WHERE CAST(value AS INTEGER) < CAST(excluded.value AS INTEGER);
END;

-- An answer given here to one bare occurrence is its own, not the series' (calendar::respond).
UPDATE events SET response = NULL WHERE has_details = 0;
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
  COALESCE(e.reminders, m.reminders) AS reminders, e.reminded_start, e.reminded_at
FROM events e
LEFT JOIN events m ON m.account_id = e.account_id AND m.remote_id = e.series_master_id
WHERE e.event_type <> 'seriesMaster';
