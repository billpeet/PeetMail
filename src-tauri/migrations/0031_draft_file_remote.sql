-- Which attachment of the server's draft (Outlook's id) a draft's file is, so another file of
-- the same name isn't taken for it. NULL: not there yet. '': from before this was noted, so
-- it's compared with what's there (draft_sync.rs).
-- A new table, for AUTOINCREMENT: the id of a file that was removed must never come back as
-- another's, which an upload still on its way would take for the one it's uploading.
CREATE TABLE draft_files_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    mime TEXT NOT NULL,
    size INTEGER NOT NULL,
    data BLOB NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    content_id TEXT,
    remote_id TEXT
);
INSERT INTO draft_files_new (id, name, mime, size, data, created_at, content_id, remote_id)
SELECT id, name, mime, size, data, created_at, content_id, '' FROM draft_files;
DROP TABLE draft_files;
ALTER TABLE draft_files_new RENAME TO draft_files;

-- Drafts from Outlook and Gmail came in without the pictures in their text until now: they're
-- brought in again (unless they were changed here since). '?': the version is one no draft has,
-- but still says whether it was changed there since (draft_sync.rs).
UPDATE drafts SET remote_version = '?' || remote_version
WHERE dirty = 0 AND hidden = 0 AND json_valid(data) AND json_extract(data, '$.imported');
