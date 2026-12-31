-- The people saved in an account's contacts, so they're suggested when you address a message
-- (people.rs). Replaced whole each time they're fetched. Addresses are in lower case.
CREATE TABLE saved_contacts (
  account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  address    TEXT NOT NULL,
  name       TEXT,
  PRIMARY KEY (account_id, address)
) WITHOUT ROWID;

-- When they were last fetched. NULL: the account doesn't let PeetMail see them.
ALTER TABLE accounts ADD COLUMN contacts_at TEXT;
