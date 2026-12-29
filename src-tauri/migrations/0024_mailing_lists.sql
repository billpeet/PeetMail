-- What a message's List-Unsubscribe header says, for the "Unsubscribe" key. A row without a
-- header: looked, and it isn't from a mailing list.
CREATE TABLE mailing_lists (
  message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
  header     TEXT,
  one_click  INTEGER NOT NULL DEFAULT 0    -- List-Unsubscribe-Post: List-Unsubscribe=One-Click
);
