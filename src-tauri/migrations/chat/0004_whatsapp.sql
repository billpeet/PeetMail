-- WhatsApp hands a message over once: what's here under a `whatsapp:<number>` account is the
-- only copy PeetMail will get. An older PeetMail, which would clear it like a cache, leaves
-- the file alone from this version on.

ALTER TABLE messages ADD COLUMN sender TEXT;         -- who wrote it: only they may change it
ALTER TABLE messages ADD COLUMN author TEXT;         -- the same person, by the id this message had them under
ALTER TABLE messages ADD COLUMN raw BLOB;            -- as WhatsApp sent it (protobuf): files, quoting
ALTER TABLE messages ADD COLUMN expires_at INTEGER;  -- a disappearing message goes then
CREATE INDEX messages_expiry ON messages (expires_at) WHERE expires_at IS NOT NULL;

ALTER TABLE chats ADD COLUMN vanish_secs INTEGER;    -- new messages disappear after this long
ALTER TABLE chats ADD COLUMN address TEXT;           -- the id WhatsApp uses for it at the moment
ALTER TABLE chats ADD COLUMN receipted_at INTEGER;   -- read receipts have gone out through this message
ALTER TABLE chats ADD COLUMN muted_until INTEGER;    -- when `muted` is over by itself; NULL = never

-- Linked accounts. `acct` is NULL until the phone has scanned the code.
CREATE TABLE whatsapp (
  id      INTEGER PRIMARY KEY AUTOINCREMENT,
  acct    TEXT UNIQUE,
  keys    BLOB,                        -- the device's secret keys, encrypted (secure.rs)
  linked  INTEGER NOT NULL DEFAULT 0,
  stopped TEXT,                        -- why it isn't connected to, when it isn't: a code
  detail  TEXT                         -- and in words
);

-- What people are called. Messages name people by id, filled in when they're shown.
CREATE TABLE people (
  acct      TEXT NOT NULL,
  id        TEXT NOT NULL,
  name      TEXT,                      -- as saved in the phone's contacts
  push_name TEXT,                      -- as they call themselves
  PRIMARY KEY (acct, id)
);

-- WhatsApp knows a person by a number and by an id that hides it. The number stands for both.
CREATE TABLE aliases (
  acct TEXT NOT NULL,
  lid  TEXT NOT NULL,
  pn   TEXT NOT NULL,
  PRIMARY KEY (acct, lid)
);

-- How the phone has chats set that have nothing in them yet, for when they do.
CREATE TABLE set_up (
  acct        TEXT NOT NULL,
  chat_id     TEXT NOT NULL,
  muted       INTEGER NOT NULL DEFAULT 0,
  muted_until INTEGER,
  vanish_secs INTEGER,
  PRIMARY KEY (acct, chat_id)
);

-- Changes to messages that aren't here yet: one can overtake the history it's about.
CREATE TABLE early (
  acct       TEXT NOT NULL,
  chat_id    TEXT NOT NULL,
  message_id TEXT NOT NULL,
  sender     TEXT NOT NULL,
  by_admin   INTEGER NOT NULL,
  revoke     INTEGER NOT NULL,
  raw        BLOB NOT NULL,            -- the change, as WhatsApp sent it
  at         INTEGER NOT NULL,         -- seconds
  PRIMARY KEY (acct, chat_id, message_id, sender)
);

-- Parts of the history the phone has announced and that aren't in yet, by session. WhatsApp
-- doesn't announce them again.
CREATE TABLE history_parts (
  session INTEGER NOT NULL,
  chat    TEXT NOT NULL,
  sender  TEXT NOT NULL,
  id      TEXT NOT NULL,
  data    BLOB NOT NULL,
  tries   INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (session, chat, sender, id)
);

-- Copies of files made to open them. They go when their message does.
CREATE TABLE opened (
  dir        TEXT PRIMARY KEY,
  acct       TEXT NOT NULL,
  chat_id    TEXT NOT NULL,
  message_id TEXT NOT NULL
);

-- One per person and message. An empty emoji is one that was taken back.
CREATE TABLE reactions (
  acct       TEXT NOT NULL,
  chat_id    TEXT NOT NULL,
  message_id TEXT NOT NULL,
  sender     TEXT NOT NULL,
  emoji      TEXT NOT NULL,
  at         INTEGER NOT NULL,
  PRIMARY KEY (acct, chat_id, message_id, sender)
);
