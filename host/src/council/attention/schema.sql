-- One account-wide reminder overlay. A question id already binds its version.
-- No FK to a project: moving a session does not change its question identity.
CREATE TABLE council_attention_snoozes (
    session_id TEXT NOT NULL,
    question_id TEXT NOT NULL,
    until_ms INTEGER NOT NULL CHECK (until_ms >= 0),
    purge_ms INTEGER NOT NULL CHECK (purge_ms >= until_ms),
    kind TEXT CHECK (kind IN ('decision','invitation')),
    due_ms INTEGER CHECK (due_ms > until_ms),
    PRIMARY KEY (session_id, question_id)
) WITHOUT ROWID;

CREATE TABLE council_attention_phases (
    project_id TEXT NOT NULL REFERENCES council_projects(id) ON DELETE CASCADE,
    phase TEXT NOT NULL CHECK (phase IN ('plan','implement','review')),
    participation TEXT NOT NULL CHECK (participation IN ('delegate','decisions','explore','lead')),
    revision INTEGER NOT NULL CHECK (revision > 0),
    PRIMARY KEY (project_id, phase)
) WITHOUT ROWID;

INSERT INTO council_attention_meta(singleton, version) VALUES (1, 1);
