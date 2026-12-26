-- Account/host isolation comes from the enclosing ledger connection.
CREATE TABLE council_care_duties (
    id TEXT PRIMARY KEY NOT NULL,
    record TEXT NOT NULL,
    due_ms INTEGER,
    active_source TEXT,
    active_target TEXT,
    -- The report protocol identifies exactly this scope, not a project or
    -- predicate. Don't fan one verdict out to unrelated promises.
    UNIQUE(active_source, active_target)
);
CREATE INDEX council_care_due ON council_care_duties(due_ms) WHERE due_ms IS NOT NULL;

-- Only changes of mandate create a generation; measurements don't invalidate
-- the user's pause button. Keep the definition and time of every transition.
CREATE TABLE council_care_versions (
    duty_id TEXT NOT NULL REFERENCES council_care_duties(id),
    generation INTEGER NOT NULL,
    since_ms INTEGER NOT NULL,
    definition TEXT NOT NULL,
    PRIMARY KEY(duty_id, generation)
);
CREATE TABLE council_care_incidents (
    id TEXT PRIMARY KEY NOT NULL,
    duty_id TEXT NOT NULL REFERENCES council_care_duties(id),
    generation INTEGER NOT NULL,
    prior_id TEXT REFERENCES council_care_incidents(id),
    opened_ms INTEGER NOT NULL,
    evidence TEXT NOT NULL,
    closed_ms INTEGER,
    recovery_evidence TEXT
);
CREATE UNIQUE INDEX council_care_open ON council_care_incidents(duty_id) WHERE closed_ms IS NULL;
CREATE INDEX council_care_prior ON council_care_incidents(duty_id, opened_ms);

-- Separate transport deduplication from independent measurement windows.
CREATE TABLE council_care_reports (
    source_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    duty_id TEXT NOT NULL REFERENCES council_care_duties(id),
    generation INTEGER NOT NULL,
    target TEXT NOT NULL,
    window_id TEXT NOT NULL,
    measured_ms INTEGER NOT NULL,
    outcome TEXT NOT NULL,
    evidence TEXT NOT NULL,
    disposition TEXT NOT NULL,
    PRIMARY KEY(source_id, event_id)
);
CREATE INDEX council_care_window ON council_care_reports(source_id, target, window_id);
CREATE TABLE council_care_gaps (
    duty_id TEXT NOT NULL REFERENCES council_care_duties(id),
    generation INTEGER NOT NULL,
    start_ms INTEGER NOT NULL,
    end_ms INTEGER,
    PRIMARY KEY(duty_id, generation, start_ms)
);
CREATE UNIQUE INDEX council_care_missing ON council_care_gaps(duty_id) WHERE end_ms IS NULL;

CREATE TABLE council_care_reservations (
    action_id TEXT PRIMARY KEY NOT NULL,
    incident_id TEXT NOT NULL REFERENCES council_care_incidents(id),
    generation INTEGER NOT NULL,
    evidence_ms INTEGER NOT NULL,
    at_ms INTEGER NOT NULL,
    upper_micros INTEGER NOT NULL CHECK(upper_micros > 0),
    verification_micros INTEGER NOT NULL CHECK(verification_micros >= 0),
    UNIQUE(incident_id, evidence_ms)
);
CREATE INDEX council_care_daily ON council_care_reservations(at_ms);
INSERT INTO council_care_meta(singleton, version) VALUES (1, 1);
