-- A picture pasted into a message's text: the id the text shows it by (`<img src="cid:…">`).
-- NULL: an ordinary attachment.
ALTER TABLE draft_files ADD COLUMN content_id TEXT;
