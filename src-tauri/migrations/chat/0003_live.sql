-- Announced through this message.
ALTER TABLE chats ADD COLUMN told_at INTEGER;
-- No notifications from this chat, unless a message names me.
ALTER TABLE chats ADD COLUMN muted INTEGER NOT NULL DEFAULT 0;
-- The reminder for wake_at has been given.
ALTER TABLE chats ADD COLUMN woke INTEGER NOT NULL DEFAULT 0;
UPDATE chats SET woke = 1 WHERE wake_at <= CAST(strftime('%s', 'now') AS INTEGER) * 1000;
CREATE INDEX chats_wake ON chats (wake_at) WHERE woke = 0;
