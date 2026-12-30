-- Teams chat's own database (chat.db, src-tauri/src/chat/store.rs), apart from the mail one.
-- `acct` is the account's address in lower case: account ids can be reused after a sign-out.
-- Times are milliseconds since 1970.

CREATE TABLE me (
  acct TEXT PRIMARY KEY,
  id   TEXT NOT NULL            -- my object id in the account's directory
);

CREATE TABLE chats (
  acct       TEXT NOT NULL,
  id         TEXT NOT NULL,
  json       TEXT NOT NULL,     -- model::Chat
  last_at    INTEGER NOT NULL,  -- its last message
  theirs_at  INTEGER,           -- the last message somebody else wrote, as far as the list has shown
  done_at    INTEGER,           -- marked done through this message; NULL = in the inbox
  read_at    INTEGER,           -- read here through this message, until Teams' own mark catches up
  watermark  TEXT,              -- lastModifiedDateTime the cached messages are complete up to
  checked_at INTEGER,           -- last_at when its messages were last fetched
  complete   INTEGER NOT NULL DEFAULT 0,  -- the cached messages reach the start of the chat
  PRIMARY KEY (acct, id)
);

-- For each chat an unbroken run of its newest messages.
CREATE TABLE messages (
  acct    TEXT NOT NULL,
  chat_id TEXT NOT NULL,
  id      TEXT NOT NULL,
  at      INTEGER NOT NULL,
  json    TEXT NOT NULL,        -- model::Message
  PRIMARY KEY (acct, chat_id, id)
);
CREATE INDEX messages_at ON messages (acct, chat_id, at, id);

CREATE TABLE drafts (
  acct    TEXT NOT NULL,
  chat_id TEXT NOT NULL,
  json    TEXT NOT NULL,        -- the window's own shape
  PRIMARY KEY (acct, chat_id)
);

CREATE TABLE outbox (
  seq     INTEGER PRIMARY KEY AUTOINCREMENT,
  id      TEXT NOT NULL UNIQUE, -- made by the window
  acct    TEXT NOT NULL,
  chat_id TEXT NOT NULL,
  at      INTEGER NOT NULL,
  json    TEXT NOT NULL,        -- Outgoing
  state   TEXT NOT NULL,        -- queued, sending or failed
  error   TEXT
);

CREATE TABLE pictures (
  acct TEXT NOT NULL,
  url  TEXT NOT NULL,
  kind TEXT NOT NULL,
  data BLOB NOT NULL,
  used INTEGER NOT NULL,
  PRIMARY KEY (acct, url)
);
