-- A Gmail account's own labels (labels.rs). Gmail's system ones (INBOX, SENT...) decide which
-- folder a message is in (gmail::role_for) and aren't kept here.
CREATE TABLE labels (
  id         INTEGER PRIMARY KEY AUTOINCREMENT, -- never given out again: undo and the open view hold it
  account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  remote_id  TEXT NOT NULL,
  name       TEXT NOT NULL, -- the whole of it: "Clients/Acme"
  color      TEXT,          -- #rrggbb, as in Gmail
  looked_at  TEXT,          -- when its colour was last asked for: the list doesn't say
  UNIQUE (account_id, remote_id)
);

-- Which messages have them, by Gmail's id: a message can come with a label that isn't listed yet.
CREATE TABLE message_labels (
  message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  label      TEXT NOT NULL,
  PRIMARY KEY (message_id, label)
) WITHOUT ROWID;
CREATE INDEX message_labels_by_label ON message_labels (label, message_id);
