-- A snoozed chat is done until this time.
ALTER TABLE chats ADD COLUMN wake_at INTEGER;

-- What a message says, without its markup, for searching. store.rs fills it in.
ALTER TABLE messages ADD COLUMN text TEXT NOT NULL DEFAULT '';

-- Keeps no copy of the text, only the index.
CREATE VIRTUAL TABLE messages_fts USING fts5 (
  text, content = 'messages', content_rowid = 'rowid', prefix = '2 3',
  tokenize = 'unicode61 remove_diacritics 2'
);
-- Words of deleted messages go from the index too, not only from its results.
INSERT INTO messages_fts (messages_fts, rank) VALUES ('secure-delete', 1);

-- The messages there are, so the triggers find them in the index.
INSERT INTO messages_fts (messages_fts) VALUES ('rebuild');

CREATE TRIGGER messages_fts_ai AFTER INSERT ON messages BEGIN
  INSERT INTO messages_fts (rowid, text) VALUES (new.rowid, new.text);
END;
CREATE TRIGGER messages_fts_ad AFTER DELETE ON messages BEGIN
  INSERT INTO messages_fts (messages_fts, rowid, text) VALUES ('delete', old.rowid, old.text);
END;
CREATE TRIGGER messages_fts_au AFTER UPDATE OF text ON messages WHEN new.text IS NOT old.text BEGIN
  INSERT INTO messages_fts (messages_fts, rowid, text) VALUES ('delete', old.rowid, old.text);
  INSERT INTO messages_fts (rowid, text) VALUES (new.rowid, new.text);
END;
