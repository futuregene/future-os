CREATE TABLE IF NOT EXISTS council_policy_config (
    id INTEGER PRIMARY KEY CHECK(id=1), schema_version INTEGER NOT NULL, payload TEXT NOT NULL
);

-- The only executable variant in v1 is the built-in two-profile comparison.
-- Store identifiers and counters, never case text, paths, prompts or scripts.
CREATE TABLE IF NOT EXISTS council_policy_trials (
    id TEXT PRIMARY KEY NOT NULL, revision INTEGER NOT NULL DEFAULT 1,
    policy_revision INTEGER NOT NULL, project TEXT NOT NULL, phase TEXT NOT NULL,
    base TEXT NOT NULL, challenger TEXT NOT NULL CHECK(challenger<>base),
    status TEXT NOT NULL CHECK(status IN ('candidate','shadow','trial','stable','rejected','revoked')),
    reason TEXT NOT NULL, created INTEGER NOT NULL, expires INTEGER NOT NULL,
    environment TEXT, comparison TEXT NOT NULL,
    UNIQUE(project,phase,policy_revision)
);
-- One active experiment in the routing module. Enforce even across connections.
CREATE UNIQUE INDEX IF NOT EXISTS council_policy_single_experiment
    ON council_policy_trials((1)) WHERE status IN ('shadow','trial');

CREATE TABLE IF NOT EXISTS council_policy_samples (
    run TEXT PRIMARY KEY NOT NULL, project TEXT NOT NULL, phase TEXT NOT NULL, model TEXT NOT NULL,
    policy_revision INTEGER NOT NULL, outcome TEXT NOT NULL, cost INTEGER, observed INTEGER NOT NULL,
    root TEXT UNIQUE, watermark INTEGER NOT NULL, basis TEXT
);
CREATE INDEX IF NOT EXISTS council_policy_cohort
    ON council_policy_samples(project,phase,policy_revision,model,observed DESC);

-- Cache only the committed terminal identity and optional bill, not a copy
-- of a verdict. Forgetting or moving a consenting root deletes its cache.
-- A NULL model is a retry marker, not a sample or a zero-price execution.
CREATE TABLE IF NOT EXISTS council_model_usage (
    work TEXT PRIMARY KEY NOT NULL REFERENCES council_learning_roots(root) ON DELETE CASCADE,
    run TEXT NOT NULL, model TEXT, cost INTEGER, checked_ms INTEGER NOT NULL
);

-- Immutable assignments, including shadows. A root cannot change arms, move
-- to a different trial, or be counted in both discovery and the holdout.
CREATE TABLE IF NOT EXISTS council_policy_assignments (
    root TEXT PRIMARY KEY NOT NULL, trial TEXT NOT NULL REFERENCES council_policy_trials(id),
    stage TEXT NOT NULL, model TEXT NOT NULL, admitted INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS council_policy_arms ON council_policy_assignments(trial,stage,model);
