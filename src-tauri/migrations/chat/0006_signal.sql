-- Signal is another service that hands a message over once. What's linked to a phone is in one
-- table, whichever service it's for, and numbered together.
ALTER TABLE whatsapp RENAME TO links;
ALTER TABLE links ADD COLUMN service TEXT NOT NULL DEFAULT 'whatsapp';

-- Signal doesn't tell people by their number.
ALTER TABLE people ADD COLUMN number TEXT;

-- It disappears so many seconds after it's read: `expires_at` is set then.
ALTER TABLE messages ADD COLUMN lasts INTEGER;
CREATE INDEX messages_to_time ON messages (acct, chat_id) WHERE lasts IS NOT NULL AND expires_at IS NULL;
-- Which change to vanish_secs this is: Signal's apps go by the latest.
ALTER TABLE chats ADD COLUMN vanish_version INTEGER;

-- Each change to a message has a time of its own, and what's done to the message after that
-- can go by either.
CREATE TABLE versions (
  acct       TEXT NOT NULL,
  id         TEXT NOT NULL,
  message_id TEXT NOT NULL,             -- the one it goes by here
  PRIMARY KEY (acct, id)
);

-- What's read on the phone is told by message, not by chat.
CREATE INDEX messages_by_id ON messages (acct, id);
