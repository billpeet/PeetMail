-- The draft a send made on the server, and whether Graph has been asked to send it (JSON, see
-- graph_send.rs `Handoff`). A retry, also after a restart, looks at that one before anything
-- else, so a message isn't sent twice or left behind in Drafts.
ALTER TABLE outbox ADD COLUMN server_draft TEXT;
