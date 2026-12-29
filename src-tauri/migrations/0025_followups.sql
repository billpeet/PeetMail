-- "Remind me if nobody replies": conversations to bring back to the inbox at a time, unless
-- someone answers first. Kept here only; the mail itself doesn't move, here or on the server.
CREATE TABLE followups (
  account_id      INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  conversation_id TEXT NOT NULL,
  until           TEXT NOT NULL,           -- UTC, '%Y-%m-%dT%H:%M:%fZ' (compared as text)
  since           TEXT NOT NULL,           -- received_at of its newest message when set: later ones are replies
  fired_at        TEXT,                    -- when it came back; null while waiting
  PRIMARY KEY (account_id, conversation_id)
);

-- When a sync that got all of the account's mail began. Until one begins after a reminder is
-- due, a reply may be waiting on the server.
ALTER TABLE accounts ADD COLUMN mail_checked_at TEXT;
