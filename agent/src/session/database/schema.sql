CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY NOT NULL,
    revision INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER,
    updated_at_ms INTEGER,
    current_metadata_json TEXT CHECK(current_metadata_json IS NULL OR json_valid(current_metadata_json)),
    title TEXT GENERATED ALWAYS AS (json_extract(current_metadata_json,'$.session_name')) VIRTUAL,
    cwd TEXT GENERATED ALWAYS AS (json_extract(current_metadata_json,'$.cwd')) VIRTUAL,
    model TEXT GENERATED ALWAYS AS (json_extract(current_metadata_json,'$.model')) VIRTUAL,
    thinking_level TEXT GENERATED ALWAYS AS (json_extract(current_metadata_json,'$.thinking_level')) VIRTUAL,
    parent_session_id TEXT GENERATED ALWAYS AS (nullif(json_extract(current_metadata_json,'$.parent_session_id'),'')) VIRTUAL
);
CREATE TABLE IF NOT EXISTS compaction_operations (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    input_key TEXT NOT NULL,
    input_digest TEXT NOT NULL,
    operation_id TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('started','completed','failed')),
    result_json TEXT CHECK(result_json IS NULL OR json_valid(result_json)),
    PRIMARY KEY(session_id,input_key)
);
CREATE TABLE IF NOT EXISTS fork_operations (
    request_id TEXT PRIMARY KEY NOT NULL,
    request_fingerprint TEXT NOT NULL,
    parent_session_id TEXT NOT NULL,
    child_session_id TEXT NOT NULL UNIQUE REFERENCES sessions(id) ON DELETE CASCADE,
    created_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS fork_operations_parent
    ON fork_operations(parent_session_id, created_at_ms);
UPDATE sessions AS child
SET created_at_ms = (
    SELECT operation.created_at_ms
    FROM fork_operations operation
    WHERE operation.child_session_id = child.id
)
WHERE EXISTS (
    SELECT 1
    FROM fork_operations operation
    WHERE operation.child_session_id = child.id
      AND (
          child.created_at_ms IS NULL
          OR child.created_at_ms != operation.created_at_ms
      )
);
CREATE TABLE IF NOT EXISTS entries (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    entry_id TEXT NOT NULL,
    entry_type TEXT NOT NULL,
    role TEXT,
    run_id TEXT,
    timestamp_ms INTEGER,
    metadata_json TEXT NOT NULL CHECK(json_valid(metadata_json)),
    content_json TEXT CHECK(content_json IS NULL OR json_valid(content_json)),
    PRIMARY KEY(session_id, position)
);
CREATE TABLE IF NOT EXISTS message_blocks (
    session_id TEXT NOT NULL,
    entry_position INTEGER NOT NULL,
    ordinal INTEGER NOT NULL CHECK(ordinal>=0),
    kind TEXT,
    text TEXT,
    tool_call_id TEXT,
    tool_name TEXT,
    arguments_json TEXT CHECK(arguments_json IS NULL OR json_valid(arguments_json)),
    is_error INTEGER CHECK(is_error IN (0,1)),
    metadata_json TEXT NOT NULL CHECK(json_valid(metadata_json)),
    PRIMARY KEY(session_id,entry_position,ordinal),
    FOREIGN KEY(session_id,entry_position) REFERENCES entries(session_id,position) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS message_blocks_tool ON message_blocks(session_id,tool_call_id,kind);
-- Text and tool arguments stored compressed, for blocks written as plaintext.
--
-- `message_blocks.text`/`arguments_json` are the legacy representation of a
-- message; sessions in the current format keep their bodies in
-- `content_segments`. A row big enough to be worth it is moved here by the
-- operator-invoked sweep and its column is left NULL, so the projections that
-- read a block (`resolved_message_blocks`, `header_message_blocks`, the
-- transcript reader) hydrate it through `future_gunzip`. The cascade is the only
-- owner: a block that goes away takes its body with it.
CREATE TABLE IF NOT EXISTS message_block_bodies (
    session_id TEXT NOT NULL,
    entry_position INTEGER NOT NULL,
    ordinal INTEGER NOT NULL,
    field TEXT NOT NULL CHECK(field IN ('text','args')),
    encoding TEXT NOT NULL CHECK(encoding='gzip'),
    body BLOB NOT NULL,
    PRIMARY KEY(session_id,entry_position,ordinal,field),
    FOREIGN KEY(session_id,entry_position,ordinal)
        REFERENCES message_blocks(session_id,entry_position,ordinal) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE UNIQUE INDEX IF NOT EXISTS entries_identity_unique ON entries(session_id, entry_id);
-- An entry's metadata document, stored compressed once it is big enough.
--
-- `entries.metadata_json` is the envelope every projection rebuilds a message
-- from: on a real store it averages 607 bytes a row for 133 MiB. A row over
-- 1 KiB moves its document here and the column is cleared, in one transaction;
-- `entry_records` and the readers that select the column directly hydrate it
-- through `future_gunzip`, so the projection is byte for byte what it was.
CREATE TABLE IF NOT EXISTS entry_bodies (
    session_id TEXT NOT NULL,
    position INTEGER NOT NULL,
    field TEXT NOT NULL CHECK(field='metadata'),
    encoding TEXT NOT NULL CHECK(encoding='gzip'),
    body BLOB NOT NULL,
    PRIMARY KEY(session_id,position,field),
    FOREIGN KEY(session_id,position) REFERENCES entries(session_id,position) ON DELETE CASCADE
) WITHOUT ROWID;
DROP INDEX IF EXISTS entries_identity;
CREATE INDEX IF NOT EXISTS entries_kind ON entries(session_id, entry_type, position);
CREATE INDEX IF NOT EXISTS entries_run ON entries(session_id,run_id,position);
CREATE TABLE IF NOT EXISTS runs (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL,
    status TEXT NOT NULL,
    run_sequence INTEGER,
    epoch INTEGER,
    started_at_ms INTEGER,
    completed_at_ms INTEGER,
    error TEXT,
    cache_write_tokens INTEGER,
    input_baseline INTEGER,
    cache_read_baseline INTEGER,
    input_tokens INTEGER,
    cache_read_tokens INTEGER,
    output_tokens INTEGER,
    duration_ms INTEGER,
    reasoning_tokens INTEGER,
    request_usage_json TEXT,
    PRIMARY KEY(session_id,run_id)
);
CREATE INDEX IF NOT EXISTS runs_status ON runs(session_id,status,run_sequence);
CREATE TABLE IF NOT EXISTS run_events (
    sequence INTEGER PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL,
    epoch INTEGER NOT NULL,
    idx INTEGER NOT NULL,
    event_id TEXT,
    payload TEXT NOT NULL CHECK(json_valid(payload)),
    UNIQUE(session_id, run_id, idx, epoch)
);
CREATE TABLE IF NOT EXISTS run_snapshots (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(version=1),
    cursor INTEGER NOT NULL CHECK(cursor>=0),
    payload TEXT NOT NULL CHECK(json_valid(payload)),
    pricing_payloads TEXT NOT NULL CHECK(json_valid(pricing_payloads)),
    PRIMARY KEY(session_id,run_id)
);
DROP INDEX IF EXISTS run_snapshots_cleanup;
-- The folded body of a published snapshot, encoded.
--
-- `run_snapshots.payload` is the fold itself, and a published fold is hundreds
-- of KiB of JSON that gzips about six times (measured on a real store: 7.4 MiB
-- of sampled payloads fell to 1.2 MiB). This table is that same JSON in another
-- encoding, never a second document: the publishing transaction writes both,
-- and the marker row keeps a stub so `payload` stays valid JSON. A reader that
-- finds a body decodes it; a reader that finds none reads `payload` exactly as
-- before, so a store written by an older build still replays.
CREATE TABLE IF NOT EXISTS run_snapshot_bodies (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL,
    encoding TEXT NOT NULL CHECK(encoding='gzip'),
    body BLOB NOT NULL,
    PRIMARY KEY(session_id,run_id)
);
-- The marker row owns the body: nothing else can name that run's fold, so a
-- transcript rewrite that drops the row must take the body with it.
CREATE TRIGGER IF NOT EXISTS run_snapshot_body_removed AFTER DELETE ON run_snapshots BEGIN
    DELETE FROM run_snapshot_bodies WHERE session_id=OLD.session_id AND run_id=OLD.run_id;
END;
-- A fold kept *beside* the raw journal, not instead of it.
--
-- `run_snapshots` above is the reclaim row: writing one marks the run
-- compacted, and the sweep then deletes its raw events. That makes it the wrong
-- place for a replay cache — a cached fold must not stop the operator from
-- reclaiming a journal. This table holds the same fold, keyed and versioned so
-- a miss is always safe: the reader falls back to folding the journal.
CREATE TABLE IF NOT EXISTS run_snapshot_cache (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    epoch INTEGER NOT NULL,
    cursor INTEGER NOT NULL CHECK(cursor>=0),
    payload TEXT NOT NULL CHECK(json_valid(payload)),
    PRIMARY KEY(session_id,run_id)
);
-- Per-event pricing of a legacy run, kept after its replay storage goes away.
--
-- `run_snapshots.pricing_payloads` is the only place a legacy run's per-step
-- usage lived, and the snapshot itself is replay storage the product no longer
-- keeps. The retirement copies the elements here, one row per event, before it
-- deletes the snapshot, so the usage projection answers what it answered before
-- while the JSON wrapper, the fold and the raw journal all go.
-- Payloads of a legacy session whose conversion is in flight.
--
-- Old headers remain readable while canonical bodies stage under separate
-- checkpoint owners. The receipt pins the source revision until format, headers
-- and body ownership switch atomically. Older array-only receipts remain
-- recoverable as well.
CREATE TABLE IF NOT EXISTS legacy_conversions (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    payloads TEXT NOT NULL CHECK(json_valid(payloads)),
    started_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS run_pricing (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL,
    sequence INTEGER NOT NULL,
    payload TEXT NOT NULL CHECK(json_valid(payload)),
    PRIMARY KEY(session_id,run_id,sequence)
);
CREATE TABLE IF NOT EXISTS legacy_imports (
    session_id TEXT PRIMARY KEY NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('imported', 'skipped', 'deleted')),
    fingerprint TEXT NOT NULL,
    error_file TEXT,
    error_line INTEGER,
    error_kind TEXT,
    warnings INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS storage_meta (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS history_shapes (
    session_id TEXT NOT NULL,
    position INTEGER NOT NULL,
    payload TEXT NOT NULL,
    PRIMARY KEY(session_id,position),
    FOREIGN KEY(session_id,position) REFERENCES entries(session_id,position) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS history_display (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    source_position INTEGER,
    is_user INTEGER NOT NULL,
    payload TEXT NOT NULL,
    PRIMARY KEY(session_id,ordinal)
);
CREATE INDEX IF NOT EXISTS history_users ON history_display(session_id,is_user,ordinal);
CREATE INDEX IF NOT EXISTS history_sources ON history_display(session_id,source_position,ordinal);
CREATE TABLE IF NOT EXISTS history_index_state (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    projection_version INTEGER NOT NULL
);
CREATE TRIGGER IF NOT EXISTS history_shapes_inserted AFTER INSERT ON history_shapes BEGIN
    DELETE FROM history_index_state WHERE session_id=NEW.session_id;
END;
CREATE TRIGGER IF NOT EXISTS history_shapes_updated AFTER UPDATE ON history_shapes BEGIN
    DELETE FROM history_index_state WHERE session_id=OLD.session_id OR session_id=NEW.session_id;
END;
CREATE TRIGGER IF NOT EXISTS history_shapes_deleted AFTER DELETE ON history_shapes BEGIN
    DELETE FROM history_index_state WHERE session_id=OLD.session_id;
END;
CREATE TRIGGER IF NOT EXISTS history_display_inserted AFTER INSERT ON history_display BEGIN
    DELETE FROM history_index_state WHERE session_id=NEW.session_id;
END;
CREATE TRIGGER IF NOT EXISTS history_display_updated AFTER UPDATE ON history_display BEGIN
    DELETE FROM history_index_state WHERE session_id=OLD.session_id OR session_id=NEW.session_id;
END;
CREATE TRIGGER IF NOT EXISTS history_display_deleted AFTER DELETE ON history_display BEGIN
    DELETE FROM history_index_state WHERE session_id=OLD.session_id;
END;
PRAGMA application_id = 1179997266;

CREATE TABLE IF NOT EXISTS session_tombstones (
    session_id TEXT PRIMARY KEY NOT NULL,
    deleted_at_ms INTEGER NOT NULL
);
INSERT INTO session_tombstones(session_id,deleted_at_ms)
SELECT session_id,0 FROM legacy_imports WHERE status='deleted'
ON CONFLICT DO NOTHING;

-- Durable per-session usage ledger, kept independently of the live session rows.
-- Every session_info write records its latest total_cost here in the same
-- transaction; deleting a session leaves its row in place, so cumulative usage
-- no longer falls when sessions are removed. Older databases seed their live
-- sessions once; historical usage already deleted before this table cannot be
-- recovered (accepted) but no usage is lost from this point on.
CREATE TABLE IF NOT EXISTS session_usage_ledger (
    session_id TEXT PRIMARY KEY NOT NULL,
    total_cost REAL NOT NULL DEFAULT 0 CHECK(total_cost>=0),
    updated_at_ms INTEGER NOT NULL
);
INSERT INTO session_usage_ledger(session_id,total_cost,updated_at_ms)
SELECT id,
       max(CAST(json_extract(current_metadata_json,'$.total_cost') AS REAL),0),
       0
FROM sessions
WHERE current_metadata_json IS NOT NULL
  AND json_valid(current_metadata_json)
  AND json_type(current_metadata_json,'$.total_cost') IN ('integer','real')
ON CONFLICT DO NOTHING;

CREATE TABLE IF NOT EXISTS queued_run_receipts (
    session_id TEXT NOT NULL,
    run_id TEXT NOT NULL,
    client_request_id TEXT NOT NULL,
    run_sequence INTEGER NOT NULL,
    fingerprint TEXT NOT NULL,
    payload_json TEXT CHECK(payload_json IS NULL OR json_valid(payload_json)),
    user_entry_json TEXT CHECK(user_entry_json IS NULL OR json_valid(user_entry_json)),
    status TEXT NOT NULL CHECK(status IN ('queued','cancel_requested','started','merged','cancelled','interrupted','recovery_failed')),
    PRIMARY KEY(session_id,run_id),
    UNIQUE(session_id,client_request_id)
);

CREATE TABLE IF NOT EXISTS persistent_tasks (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    task_id TEXT NOT NULL,
    state_json TEXT NOT NULL CHECK(json_valid(state_json)),
    owner_boot TEXT NOT NULL,
    cost_baseline_micros INTEGER NOT NULL DEFAULT 0,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS persistent_control_receipts (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    request_id TEXT NOT NULL,
    request_fingerprint TEXT NOT NULL,
    response_json TEXT NOT NULL CHECK(json_valid(response_json)),
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY(session_id, request_id)
);

CREATE TABLE IF NOT EXISTS persistent_wake_tickets (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    ticket_id TEXT NOT NULL UNIQUE,
    task_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    prompt TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS persistent_cost_entries (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL,
    request_seq INTEGER NOT NULL CHECK(request_seq > 0),
    task_id TEXT NOT NULL,
    reserved_micros INTEGER NOT NULL DEFAULT 0,
    charged_micros INTEGER NOT NULL DEFAULT 0,
    state TEXT NOT NULL CHECK(state IN ('reserved','settled')),
    created_at_ms INTEGER NOT NULL,
    settled_at_ms INTEGER,
    PRIMARY KEY (session_id, run_id, request_seq)
);
CREATE INDEX IF NOT EXISTS persistent_cost_entries_session
    ON persistent_cost_entries(session_id, created_at_ms);
