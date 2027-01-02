-- WhatsApp through the chat bridge. What its messages go by only means something within a chat:
-- whoever writes one makes that up, and can use one they've seen elsewhere. Empty for Signal, where
-- it has the sender and the time in it.
ALTER TABLE bridge_records ADD COLUMN chat_id TEXT NOT NULL DEFAULT '';
-- And two people can use the same one in a group. Whose it is, if the record says so.
ALTER TABLE bridge_records ADD COLUMN sender TEXT NOT NULL DEFAULT '';

CREATE TABLE gone_in (
  acct       TEXT NOT NULL,
  chat_id    TEXT NOT NULL,
  message_id TEXT NOT NULL,
  sender     TEXT NOT NULL,
  PRIMARY KEY (acct, message_id, chat_id, sender)
) WITHOUT ROWID;
INSERT INTO gone_in (acct, chat_id, message_id, sender) SELECT acct, '', message_id, '' FROM gone;
DROP TABLE gone;
ALTER TABLE gone_in RENAME TO gone;
