-- What was cleared or deleted on the phone stays gone, also when the history that has it is
-- still coming in.

-- A chat emptied through then (milliseconds).
CREATE TABLE cleared (
  acct    TEXT NOT NULL,
  chat_id TEXT NOT NULL,
  through INTEGER NOT NULL,
  PRIMARY KEY (acct, chat_id)
);

-- Single messages.
CREATE TABLE removed (
  acct       TEXT NOT NULL,
  chat_id    TEXT NOT NULL,
  message_id TEXT NOT NULL,
  PRIMARY KEY (acct, chat_id, message_id)
);

-- Reactions count to the millisecond now: two in one second have an order.
UPDATE reactions SET at = at * 1000 WHERE at < 100000000000;
