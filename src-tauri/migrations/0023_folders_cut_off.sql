-- A first sync of a folder got at most 5,000 messages from Outlook, and the rest was never
-- asked for. Folders that may have been cut off are listed again, in full this time.
UPDATE folders SET delta_link = NULL
WHERE account_id IN (SELECT id FROM accounts WHERE provider = 'microsoft')
  AND (SELECT COUNT(*) FROM messages m WHERE m.folder_id = folders.id) >= 4500;
