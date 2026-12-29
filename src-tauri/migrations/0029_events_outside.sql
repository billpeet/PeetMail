-- Events fetched because someone looked at a day outside the synced calendar window
-- (calendar::fetch_range). Delta doesn't report on them, so they're fetched again each time,
-- and replaced by the synced copy once the window reaches them.
ALTER TABLE events ADD COLUMN outside INTEGER NOT NULL DEFAULT 0;
