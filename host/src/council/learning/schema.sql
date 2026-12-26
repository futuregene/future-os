CREATE TABLE IF NOT EXISTS council_learning_meta (
    id INTEGER PRIMARY KEY CHECK(id=1), version INTEGER NOT NULL
);
INSERT OR IGNORE INTO council_learning_meta VALUES(1,1);

-- Do not infer past consent when migrating an existing ledger. Record just
-- eligibility at handoff, not a claim that a run started or had an outcome.
CREATE TABLE IF NOT EXISTS council_learning_roots (
    root TEXT PRIMARY KEY NOT NULL REFERENCES council_handoffs(work) ON DELETE CASCADE
);

-- A decision, including a refusal or a safety stop, exhausts this version
-- of the hypothesis for this scope. No re-proposal loop on the same data.
CREATE TABLE IF NOT EXISTS council_learning_changes (
    id TEXT PRIMARY KEY NOT NULL, project TEXT NOT NULL REFERENCES council_projects(id) ON DELETE CASCADE,
    phase TEXT NOT NULL CHECK(phase IN ('plan','implement','review')),
    kind TEXT NOT NULL CHECK(kind IN ('handoff','verification')),
    state TEXT NOT NULL DEFAULT 'suggested' CHECK(state IN ('suggested','active','withdrawn')),
    revision INTEGER NOT NULL DEFAULT 1, proposed_ms INTEGER NOT NULL, adopted_ms INTEGER,
    UNIQUE(project,phase)
);
CREATE TABLE IF NOT EXISTS council_learning_cases (
    root TEXT PRIMARY KEY NOT NULL REFERENCES council_learning_roots(root) ON DELETE CASCADE,
    change_id TEXT NOT NULL REFERENCES council_learning_changes(id) ON DELETE CASCADE,
    trial INTEGER NOT NULL CHECK(trial IN (0,1)),
    work TEXT REFERENCES council_entries(id) ON DELETE CASCADE,
    signal TEXT CHECK(signal IN ('ended','failed','rework','interrupted')), observed_ms INTEGER
);
CREATE INDEX IF NOT EXISTS council_learning_cohort ON council_learning_cases(change_id,trial);
CREATE INDEX IF NOT EXISTS council_learning_source ON council_learning_cases(work);
CREATE INDEX IF NOT EXISTS council_learning_run ON council_receipts(run_id) WHERE status='accepted';

-- Bound the observation queue on insert, even if no maintenance runs. Do
-- not evict the frozen evidence or in-flight cases of a decision.
CREATE TRIGGER IF NOT EXISTS council_learning_consent AFTER INSERT ON council_handoffs
WHEN EXISTS (SELECT 1 FROM council_settings WHERE enabled=1)
 AND EXISTS (SELECT 1 FROM council_policy_config WHERE id=1 AND schema_version=1
    AND json_extract(payload,'$.learning') IN ('observe','propose','managed')
    AND json_extract(payload,'$.frozen')=0)
 AND EXISTS (SELECT 1 FROM council_entries e JOIN council_projects p ON p.id=e.project_id
    WHERE e.id=NEW.work AND e.kind='work' AND e.source_id IS NULL AND p.paused=0)
BEGIN
    INSERT INTO council_learning_roots(root) VALUES(NEW.work);
    DELETE FROM council_learning_roots WHERE rowid=(
        SELECT l.rowid FROM council_learning_roots l WHERE NOT EXISTS
            (SELECT 1 FROM council_learning_cases c WHERE c.root=l.root)
        ORDER BY l.rowid DESC LIMIT 1 OFFSET 256);
END;

-- Forgetting a source or moving its session invalidates the affected
-- decision in the same transaction. Reassigning the session back later
-- cannot revive old cases or reopen slots in an exposure budget.
CREATE TRIGGER IF NOT EXISTS council_learning_forget AFTER DELETE ON council_learning_cases
BEGIN
    UPDATE council_learning_changes SET state='withdrawn', revision=revision+1
    WHERE state<>'withdrawn' AND id=OLD.change_id;
END;
CREATE TRIGGER IF NOT EXISTS council_learning_unassign AFTER DELETE ON council_memberships
BEGIN
    DELETE FROM council_learning_roots WHERE root IN
        (SELECT id FROM council_entries WHERE session_id=OLD.session_id AND project_id=OLD.project_id);
END;
CREATE TRIGGER IF NOT EXISTS council_learning_move AFTER UPDATE ON council_memberships
WHEN NEW.project_id<>OLD.project_id OR NEW.session_id<>OLD.session_id
BEGIN
    DELETE FROM council_learning_roots WHERE root IN
        (SELECT id FROM council_entries WHERE session_id=OLD.session_id AND project_id=OLD.project_id);
END;
