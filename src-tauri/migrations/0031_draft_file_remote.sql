-- Which attachment of the server's draft (Outlook's id) a draft's file is, so another file of
-- the same name isn't taken for it. NULL: not there yet. '': from before this was noted, when
-- the name was all there was to go by.
ALTER TABLE draft_files ADD COLUMN remote_id TEXT;
UPDATE draft_files SET remote_id = '';
