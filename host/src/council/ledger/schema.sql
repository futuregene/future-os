CREATE TABLE council_settings (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1))
);
INSERT INTO council_settings VALUES (1, 0);

CREATE TABLE council_projects (
    id TEXT PRIMARY KEY NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    goal TEXT NOT NULL,
    brief TEXT NOT NULL,
    participation TEXT NOT NULL DEFAULT 'decisions'
        CHECK (participation IN ('decisions','delegate','explore','lead')),
    paused INTEGER NOT NULL CHECK (paused IN (0, 1))
);
CREATE TABLE council_memberships (
    session_id TEXT PRIMARY KEY NOT NULL,
    project_id TEXT NOT NULL REFERENCES council_projects(id)
);
CREATE INDEX council_members_by_project ON council_memberships(project_id, session_id);

-- Multiple devices may submit the same answer with different request IDs.
-- All such IDs refer to one authoritative receipt, including after recovery.
CREATE TABLE council_requests (
    id TEXT PRIMARY KEY NOT NULL,
    fingerprint BLOB NOT NULL,
    receipt_id TEXT NOT NULL REFERENCES council_receipts(request_id) DEFERRABLE INITIALLY DEFERRED
);
CREATE TABLE council_receipts (
    request_id TEXT PRIMARY KEY NOT NULL,
    operation TEXT NOT NULL,
    session_id TEXT,
    question_id TEXT,
    run_id TEXT,
    entry_id TEXT,
    detail TEXT,
    status TEXT NOT NULL DEFAULT 'saved'
        CHECK (status IN ('saved','pending','accepted','unknown','rejected')),
    UNIQUE (session_id, question_id),
    CHECK (status <> 'accepted' OR (session_id IS NOT NULL AND run_id IS NOT NULL))
);
CREATE INDEX council_request_receipt ON council_requests(receipt_id);
CREATE INDEX council_outstanding ON council_receipts(request_id)
    WHERE status IN ('pending','unknown');

-- Entries keep the project/session at creation, independent of later moves.
CREATE TABLE council_entries (
    id TEXT PRIMARY KEY NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    project_id TEXT REFERENCES council_projects(id),
    session_id TEXT,
    run_id TEXT,
    request_id TEXT UNIQUE REFERENCES council_receipts(request_id),
    kind TEXT NOT NULL CHECK (kind IN ('idea','work','result','feedback')),
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'saved'
        CHECK (status IN ('saved','pending','accepted','unknown','delivered','verified','rework','failed')),
    acceptance TEXT,
    evidence TEXT,
    build_id TEXT,
    source_id TEXT REFERENCES council_entries(id),
    pinned INTEGER NOT NULL DEFAULT 0,
    seen INTEGER NOT NULL DEFAULT 0,
    folded INTEGER NOT NULL DEFAULT 0,
    CHECK (status NOT IN ('delivered','verified') OR (build_id IS NOT NULL AND evidence IS NOT NULL)),
    CHECK (kind <> 'work' OR (acceptance IS NOT NULL AND request_id IS NOT NULL)),
    CHECK (kind <> 'feedback' OR (source_id IS NOT NULL AND build_id IS NOT NULL))
);
CREATE INDEX council_entries_by_project ON council_entries(project_id);
CREATE INDEX council_entries_by_source ON council_entries(source_id);
CREATE INDEX council_entries_by_date ON council_entries(updated_at_ms DESC);

-- Replacing the current result never overwrites the evidence for an earlier build.
CREATE TABLE council_outcomes (
    work_id TEXT NOT NULL REFERENCES council_entries(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL,
    outcome TEXT NOT NULL,
    build_id TEXT NOT NULL,
    evidence TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (work_id, revision)
);
