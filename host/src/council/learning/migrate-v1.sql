-- Run in the initialization transaction with foreign keys enabled. Rename
-- both ends of the FK together, then restore parents before their children.
-- Recreate the triggers/indexes by name against the new tables, not the old
-- names SQLite would otherwise rewrite into the triggers on handoffs.
DROP TRIGGER IF EXISTS council_learning_consent;
DROP TRIGGER IF EXISTS council_learning_forget;
DROP INDEX IF EXISTS council_learning_cohort;
DROP INDEX IF EXISTS council_learning_source;
ALTER TABLE council_learning_changes RENAME TO council_learning_v1_changes;
ALTER TABLE council_learning_cases RENAME TO council_learning_v1_cases;
ALTER TABLE council_learning_roots ADD COLUMN generation INTEGER NOT NULL DEFAULT 0;
