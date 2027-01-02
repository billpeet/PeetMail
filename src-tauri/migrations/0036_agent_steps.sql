-- What agents changed (agent/steps.rs), so that it can be undone later, after a restart too.
-- Ids are never used twice: an agent names a step by it.
CREATE TABLE agent_steps (
  id        INTEGER PRIMARY KEY AUTOINCREMENT,
  at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  -- As shown: "Archived 3 conversations".
  label     TEXT NOT NULL,
  undone_at TEXT
);

-- One thing it did: to a conversation, say. They go with their account.
CREATE TABLE agent_step_parts (
  id         INTEGER PRIMARY KEY,
  step_id    INTEGER NOT NULL REFERENCES agent_steps (id) ON DELETE CASCADE,
  -- None: a phone's chats, whose account isn't one of these.
  account_id INTEGER REFERENCES accounts (id) ON DELETE CASCADE,
  -- JSON: what undoes it.
  part       TEXT NOT NULL,
  -- It had changed since, so undoing the step left it alone.
  kept       INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX agent_step_parts_step ON agent_step_parts (step_id);
CREATE INDEX agent_step_parts_account ON agent_step_parts (account_id);
