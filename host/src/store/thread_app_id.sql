-- Contract 10 adds the app a conversation is bound to. The column shipped in
-- the base schema before it had a contract step, so existing version-9
-- databases lack it and must be upgraded before core validation.
ALTER TABLE threads ADD COLUMN app_id TEXT;
