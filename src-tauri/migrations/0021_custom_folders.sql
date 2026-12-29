-- Custom Outlook folders are `folders` rows without a role (mail_folders.rs).

-- The folders it's inside, for telling two of the same name apart: "Inbox / Clients".
ALTER TABLE folders ADD COLUMN parent_path TEXT NOT NULL DEFAULT '';
-- When PeetMail first saw the folder. Mail from before then is never announced as new.
ALTER TABLE folders ADD COLUMN added_at TEXT;
-- The server's counts when its messages were last synced: while they stay the same there's
-- nothing new to fetch, so a mailbox with a hundred folders doesn't cost a hundred requests.
ALTER TABLE folders ADD COLUMN seen_total INTEGER;
ALTER TABLE folders ADD COLUMN seen_unread INTEGER;

-- Messages a folder's sync said have left it. They're dropped once every folder has synced:
-- one that only moved has its new folder by then, and keeps its row (its id, its body, and
-- having been announced already).
CREATE TABLE removed_messages (
  folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
  remote_id TEXT NOT NULL,
  PRIMARY KEY (folder_id, remote_id)
) WITHOUT ROWID;
