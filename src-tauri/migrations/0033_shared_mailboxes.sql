-- A shared mailbox (shared_mailboxes.rs) is an account with no sign-in of its own: it's opened
-- through the account you were given access with, and goes when that one does.
ALTER TABLE accounts ADD COLUMN shared_via INTEGER REFERENCES accounts(id) ON DELETE CASCADE;

-- The accounts whose mail can be fetched: signed in, themselves or through another.
CREATE VIEW signed_in AS
SELECT a.id FROM accounts a
WHERE COALESCE(a.shared_via, a.id) IN (SELECT id FROM accounts WHERE token_blob IS NOT NULL);
