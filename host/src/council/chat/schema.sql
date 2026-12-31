CREATE TABLE IF NOT EXISTS council_chat_settings(
    singleton INTEGER PRIMARY KEY CHECK(singleton=1), model TEXT NOT NULL, revision INTEGER NOT NULL);
INSERT OR IGNORE INTO council_chat_settings VALUES(1,'',1);
CREATE TABLE IF NOT EXISTS council_chat_messages(
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    role TEXT NOT NULL CHECK(role IN ('user','assistant')),
    body TEXT NOT NULL, created_ms INTEGER NOT NULL,
    project_id TEXT REFERENCES council_projects(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL,
    reply_to TEXT UNIQUE REFERENCES council_chat_messages(id) ON DELETE CASCADE,
    quotes TEXT NOT NULL DEFAULT '[]', cards TEXT NOT NULL DEFAULT '[]',
    state TEXT NOT NULL CHECK(state IN ('pending','sent','failed','unknown')),
    request_id TEXT UNIQUE REFERENCES council_receipts(request_id) ON DELETE CASCADE);
CREATE TABLE IF NOT EXISTS council_chat_delegations(
    message TEXT PRIMARY KEY REFERENCES council_chat_messages(id) ON DELETE CASCADE,
    request TEXT NOT NULL UNIQUE REFERENCES council_receipts(request_id) ON DELETE CASCADE);
-- Bind only host-verified decisions. They are visible after, not before, acceptance.
CREATE TABLE IF NOT EXISTS council_chat_choices(
    work TEXT PRIMARY KEY REFERENCES council_entries(id) ON DELETE CASCADE,
    title TEXT NOT NULL, labels TEXT NOT NULL);
-- An unscoped manual submit can create its own project. Only its original
-- work (and accepted answers to it) belongs to the initiating global chat.
CREATE TABLE IF NOT EXISTS council_chat_global_work(
    work TEXT PRIMARY KEY REFERENCES council_entries(id) ON DELETE CASCADE);
CREATE TABLE IF NOT EXISTS council_chat_supplements(
    message TEXT PRIMARY KEY REFERENCES council_chat_messages(id) ON DELETE CASCADE,
    work TEXT NOT NULL REFERENCES council_entries(id) ON DELETE CASCADE,
    request TEXT NOT NULL UNIQUE);
-- A clarification is a pointer, not another copy of the user's request.
CREATE TABLE IF NOT EXISTS council_chat_clarifications(
    reply TEXT PRIMARY KEY REFERENCES council_chat_messages(id) ON DELETE CASCADE,
    original TEXT NOT NULL REFERENCES council_chat_messages(id) ON DELETE CASCADE);
CREATE INDEX IF NOT EXISTS council_chat_context ON council_chat_messages(project_id,seq DESC);
CREATE INDEX IF NOT EXISTS council_chat_pending ON council_chat_messages(created_ms) WHERE state='pending';
CREATE TRIGGER IF NOT EXISTS council_chat_revoke AFTER UPDATE OF enabled ON council_settings
    WHEN NEW.enabled=0 BEGIN
        UPDATE council_chat_messages SET state='unknown' WHERE state='pending';
        UPDATE council_chat_settings SET revision=revision+1;
    END;
CREATE TRIGGER IF NOT EXISTS council_chat_forget AFTER DELETE ON council_chat_messages BEGIN
    UPDATE council_page_epoch SET token=hex(randomblob(16));
END;
