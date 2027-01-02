-- Messages a PC had before the chat bridge was linked, and that it's putting on the sync server for
-- the user's other PCs (docs/CHAT-BRIDGE.md → Older WhatsApp history).
CREATE TABLE bridge_uploads (
  acct  TEXT PRIMARY KEY,
  state TEXT NOT NULL,                  -- adding; ending: what's there so far is finished; done; or declined
  tail  TEXT,                           -- the log it's writing: what's in it is encrypted
  noted TEXT NOT NULL DEFAULT '[]',     -- what to remember of records the server may not have yet
  total INTEGER NOT NULL DEFAULT 0,     -- messages and pictures there were to add, and how many have been
  sent  INTEGER NOT NULL DEFAULT 0
);

-- When the bridge last wrote something out of the phone's history in this log, or that the phone was
-- linked (milliseconds). Until that's over, nobody knows what it will have.
ALTER TABLE bridge_logs ADD COLUMN history_at INTEGER;
-- This PC wrote it. So it's the one that notices when the server has lost it.
ALTER TABLE bridge_logs ADD COLUMN mine INTEGER NOT NULL DEFAULT 0;
CREATE INDEX aliases_pn ON aliases (acct, pn);
