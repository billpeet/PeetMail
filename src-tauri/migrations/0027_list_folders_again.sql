-- Migration 0023 went by how much mail a folder has here now, so it passed over ones that were
-- cut off at 5,000 and tidied since. And a long folder tidied while it was being listed could
-- skip some mail for good. Every Outlook folder is listed once more, in full.
UPDATE folders SET delta_link = NULL
WHERE account_id IN (SELECT id FROM accounts WHERE provider = 'microsoft');
