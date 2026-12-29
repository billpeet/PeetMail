-- Syncs in a row that couldn't get some folder, and when the first of them was. "No reply"
-- reminders wait for a sync that got everything, but not for good (db::set_mail_partly_checked).
ALTER TABLE accounts ADD COLUMN partly_checked INTEGER NOT NULL DEFAULT 0;
ALTER TABLE accounts ADD COLUMN partly_checked_since TEXT;
