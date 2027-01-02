-- A chat bridge (docs/CHAT-BRIDGE.md): one linked device on the user's server, for all their PCs.

-- The bridge an account comes through. Null: this PC is linked itself.
ALTER TABLE links ADD COLUMN bridge TEXT;

CREATE TABLE bridges (
  id      TEXT PRIMARY KEY,
  keys    TEXT NOT NULL,                -- the chat keys, encrypted as they are on the sync server
  seen_at INTEGER NOT NULL,             -- when it was last there, in milliseconds
  missed  INTEGER NOT NULL DEFAULT 0,   -- the user has been told that it's been away for long
  pairing BLOB                          -- a code that's waiting for its bridge, sealed
);

-- How far each log has been read.
CREATE TABLE bridge_logs (
  log     TEXT PRIMARY KEY,
  bridge  TEXT NOT NULL,
  acct    TEXT,                         -- whose messages are in it, once that's been read
  mark    TEXT NOT NULL,
  ignored INTEGER NOT NULL DEFAULT 0    -- its account was deleted from this PC
);

-- Which records a message came in, to have them removed when it's gone.
CREATE TABLE bridge_records (
  log        TEXT NOT NULL,
  seq        INTEGER NOT NULL,
  acct       TEXT NOT NULL,
  message_id TEXT NOT NULL,             -- as it was named there: see `versions`
  itself     INTEGER NOT NULL,          -- 1: the message, 0: something about it
  file       TEXT,                      -- stored on the sync server for it
  PRIMARY KEY (log, seq)
) WITHOUT ROWID;
CREATE INDEX bridge_records_message ON bridge_records (acct, message_id);

-- Messages of an account with a bridge that were here, or came too late to be, and are gone for
-- good: disappeared, deleted or cleared. Only what's known to be gone is removed from the sync
-- server, which has the only whole copy. That a message isn't here says nothing.
CREATE TABLE gone (
  acct       TEXT NOT NULL,
  message_id TEXT NOT NULL,
  PRIMARY KEY (acct, message_id)
) WITHOUT ROWID;

-- Pictures the bridge has stored on the sync server, and the keys to them.
CREATE TABLE bridge_pictures (
  acct TEXT NOT NULL,
  url  TEXT NOT NULL,
  file TEXT NOT NULL,
  PRIMARY KEY (acct, url)
) WITHOUT ROWID;
