/// Full database schema for the desktop GUI store.
///
/// This is the single source of truth for **fresh** databases and is applied
/// idempotently. The GUI database has shipped: a post-release schema change
/// must also have a versioned migration for existing databases; changing this
/// constant alone is insufficient. See `desktop/CLAUDE.md`, “Released database
/// migrations”.
pub(super) const SCHEMA: &str = concat!(
    r#"
CREATE TABLE IF NOT EXISTS workspaces (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('user', 'temporary')),
    path TEXT NOT NULL,
    description TEXT,
    pinned INTEGER NOT NULL DEFAULT 0,
    cleanup_status TEXT NOT NULL DEFAULT 'active',
    cleanup_requested_at INTEGER,
    cleaned_at INTEGER,
    last_opened_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    -- Shelved by the user: hidden from the default lists (JOIN filter) without
    -- touching its conversations' own `status`. NULL means active.
    archived_at INTEGER,
    deleted_at INTEGER
);

CREATE TABLE IF NOT EXISTS threads (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    mode TEXT NOT NULL CHECK (mode IN ('chat', 'workspace')),
    title TEXT NOT NULL,
    -- The title this thread was minted with, when that title is a placeholder
    -- the Desktop may replace with a generated one (a fresh conversation, or a
    -- derived worker conversation the goal plane minted from its goal). NULL
    -- means "never auto-title": the thread arrived carrying a conversation's
    -- own name (an imported or forked conversation), and a later rename is
    -- permanent — see `store::rename_thread`. A thread is auto-titled only
    -- while it still wears this exact title (run_control::title_settled_thread_if_enabled).
    title_seed TEXT,
    -- The app whose modification conversation this is. Every app shares one
    -- workspace and one Git repository; this keeps each app's edits in its
    -- own conversation instead of the workspace's latest one.
    app_id TEXT,
    status TEXT NOT NULL DEFAULT 'active',
    pinned INTEGER NOT NULL DEFAULT 0,
    readonly INTEGER NOT NULL DEFAULT 0,
    -- model_provider, model_id, thinking_level removed — now from agent get_state
    agent_session_id TEXT,
    parent_session_id TEXT,
    -- Stable owner of shared attachment originals/thumbnails. Forks inherit
    -- this root so deleting an ancestor cannot invalidate child history.
    asset_root_id TEXT,
    last_message_at INTEGER,
    last_opened_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    archived_at INTEGER,
    restored_at INTEGER,
    deleted_at INTEGER
);

-- Active message history lives in Agent SQLite. Older GUI tables are copied
-- losslessly into legacy_* tables by the history-preservation migration.
CREATE TABLE IF NOT EXISTS legacy_thread_bindings (
    thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
    session_id TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS runs (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id),
    trigger_message_id TEXT,
    status TEXT NOT NULL,
    model_provider TEXT,
    model_id TEXT,
    started_at INTEGER,
    ended_at INTEGER,
    error_message TEXT,
    error_type TEXT,
    archived_at INTEGER,
    logs_purged_at INTEGER,
    remote_accepted_at INTEGER,
    -- The run's reply closed by offering the reader a choice (a
    -- `futureos-choice` card). Lists badge such a conversation as waiting on an
    -- answer; the fact is recorded once, at settlement, so no client has to read
    -- another conversation's reply to know it.
    offers_choice INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

-- Applied database migrations. Fresh installs record every migration after the
-- complete schema is created; upgrades apply only the migrations they lack.
CREATE TABLE IF NOT EXISTS schema_migrations (
    version TEXT PRIMARY KEY,
    applied_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS approval_requests (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id),
    run_id TEXT REFERENCES runs(id),
    tool_call_id TEXT,
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    title TEXT NOT NULL,
    summary TEXT,
    risk_level TEXT,
    requested_action TEXT,
    decision_note TEXT,
    decided_at INTEGER,
    action_category TEXT,
    action_payload TEXT,
    sandbox_boundary TEXT,
    save_suggestion TEXT,
    reviewer TEXT NOT NULL DEFAULT 'user',
    decision_scope TEXT NOT NULL DEFAULT 'once',
    decision_source TEXT NOT NULL DEFAULT 'user',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

-- Snapshots taken before/after a Run for the shadow review pipeline.
CREATE TABLE IF NOT EXISTS review_snapshots (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    thread_id TEXT NOT NULL REFERENCES threads(id),
    run_id TEXT NOT NULL REFERENCES runs(id),
    phase TEXT NOT NULL CHECK (phase IN ('before', 'after')),
    commit_id TEXT,
    tree_id TEXT,
    status TEXT NOT NULL,
    file_count INTEGER NOT NULL DEFAULT 0,
    total_bytes INTEGER NOT NULL DEFAULT 0,
    ignored_count INTEGER NOT NULL DEFAULT 0,
    -- JSON list of the ignore-rule exclusions behind ignored_count:
    -- [{"path":"bugfind/h1.md","rule":"info/exclude:12:/bugfind/"}].
    ignored_paths TEXT,
    omitted_count INTEGER NOT NULL DEFAULT 0,
    error_message TEXT,
    created_at INTEGER NOT NULL,
    UNIQUE(run_id, phase)
);

CREATE TABLE IF NOT EXISTS review_changesets (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id),
    run_id TEXT REFERENCES runs(id),
    tool_call_id TEXT,
    title TEXT NOT NULL,
    summary TEXT,
    status TEXT NOT NULL,
    files_changed INTEGER NOT NULL DEFAULT 0,
    additions INTEGER NOT NULL DEFAULT 0,
    deletions INTEGER NOT NULL DEFAULT 0,
    -- Shadow review (source_kind = 'run_snapshot') columns; see desktop/ER.md §4.10.
    source_kind TEXT NOT NULL DEFAULT 'run_snapshot',
    workspace_id TEXT REFERENCES workspaces(id),
    before_snapshot_id TEXT REFERENCES review_snapshots(id),
    after_snapshot_id TEXT REFERENCES review_snapshots(id),
    binary_files INTEGER NOT NULL DEFAULT 0,
    omitted_files INTEGER NOT NULL DEFAULT 0,
    completeness TEXT NOT NULL DEFAULT 'complete',
    confidence TEXT NOT NULL DEFAULT 'normal',
    overlapped INTEGER NOT NULL DEFAULT 0,
    error_message TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS review_file_changes (
    id TEXT PRIMARY KEY,
    changeset_id TEXT NOT NULL REFERENCES review_changesets(id),
    target_type TEXT NOT NULL,
    target_id TEXT,
    path TEXT,
    change_type TEXT NOT NULL,
    before_ref TEXT,
    after_ref TEXT,
    diff TEXT,
    summary TEXT,
    additions INTEGER NOT NULL DEFAULT 0,
    deletions INTEGER NOT NULL DEFAULT 0,
    -- Shadow review columns; see desktop/ER.md §4.10.
    previous_path TEXT,
    binary INTEGER NOT NULL DEFAULT 0,
    before_size INTEGER,
    after_size INTEGER,
    mime TEXT,
    diff_truncated INTEGER NOT NULL DEFAULT 0,
    omission_reason TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS artifacts (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    thread_id TEXT REFERENCES threads(id),
    run_id TEXT REFERENCES runs(id),
    title TEXT NOT NULL,
    artifact_type TEXT NOT NULL,
    path TEXT,
    content TEXT,
    content_storage TEXT,
    summary TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    deleted_at INTEGER
);

-- NOTE: Research (`research_collections`, `research_resources`) was removed
-- before the first release. No tables are created, and `apply_schema` drops
-- any pre-existing research tables via `DROPPED_TABLES`.

-- NOTE: `data_sources`, `data_credentials`, `skills`, and `skill_enablements`
-- were removed on 2026-07-07. They were created by an early schema but never had
-- any CRUD code: the Data feature was abandoned and Skills went to a
-- platform-catalogue + filesystem model (see `crate::skills`), not the DB.
-- `apply_schema` drops them from pre-existing databases via `DROPPED_TABLES`.

-- Workspace-file and object-reference caches were retired by contract 4.
-- File search walks disk; explicit references resolve live business objects.

CREATE TABLE IF NOT EXISTS app_settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

-- A local tombstone/outbox: GUI deletion is immediate, while delivery of the
-- Agent delete command is retried after a sidecar/network outage.  The Agent
-- operation is idempotent, so retry is safe.
CREATE TABLE IF NOT EXISTS agent_delete_outbox (
    session_id TEXT PRIMARY KEY,
    requested_at INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT
);

-- One row per skill recommendation actually shown to the user. The client owns
-- the trigger rules, so their state lives here: `day` answers "how many
-- recommendations today", `skill_id` answers "has this skill been shown today"
-- and `message_hash` answers "has this message already produced one". Calls
-- that recommend nothing leave no row — the daily budget counts
-- recommendations, not calls (see `store/skill_reco.rs`).
CREATE TABLE IF NOT EXISTS skill_reco_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    day TEXT NOT NULL,
    skill_id TEXT NOT NULL,
    message_hash TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_threads_workspace ON threads(workspace_id);
CREATE INDEX IF NOT EXISTS idx_threads_recent ON threads(status, pinned, last_message_at, updated_at);
-- idx_threads_agent_session_unique is applied by a versioned migration after
-- duplicate legacy bindings are detached; creating it here would make SCHEMA
-- fail before that repair can run on an upgraded database.
-- idx_messages_thread removed with messages table
CREATE INDEX IF NOT EXISTS idx_runs_thread ON runs(thread_id, created_at);
CREATE INDEX IF NOT EXISTS idx_runs_trigger_message ON runs(trigger_message_id);
-- UNIQUE(run_id, phase) already provides the review snapshot lookup index.
CREATE INDEX IF NOT EXISTS idx_review_snapshots_workspace ON review_snapshots(workspace_id, created_at);
CREATE INDEX IF NOT EXISTS idx_review_changesets_run ON review_changesets(run_id);
-- FK columns used by hot list/join/cleanup queries (B-12).
-- idx_tool_calls_run removed with tool_calls table
-- idx_tool_outputs_call removed with tool_outputs table
CREATE INDEX IF NOT EXISTS idx_review_file_changes_changeset ON review_file_changes(changeset_id);
CREATE INDEX IF NOT EXISTS idx_approval_requests_thread ON approval_requests(thread_id);
CREATE INDEX IF NOT EXISTS idx_approval_requests_run_status ON approval_requests(run_id, status);
CREATE INDEX IF NOT EXISTS idx_artifacts_workspace ON artifacts(workspace_id, deleted_at);
-- Every read is "today's rows", so index the day the queries all filter on.
CREATE INDEX IF NOT EXISTS idx_skill_reco_events_day ON skill_reco_events(day);
"#,
    include_str!("approval_assessments.sql"),
    include_str!("managed_cleanup.sql"),
    include_str!("thread_sources.sql"),
    include_str!("delete_sources.sql")
);

/// Columns added to pre-existing tables after their initial `CREATE`. SQLite's
/// `CREATE TABLE IF NOT EXISTS` will not add columns to a table that already
/// exists, so these `ALTER`s run idempotently (a duplicate-column error is
/// swallowed). Every column here must be nullable or carry a `DEFAULT`, and its
/// definition must match `SCHEMA` exactly — including `REFERENCES` clauses
/// (which `ALTER TABLE ADD COLUMN` supports), so migrated and fresh databases
/// enforce the same constraints.
pub(super) const ADDED_COLUMNS: &[(&str, &str)] = &[
    (
        "review_changesets",
        "source_kind TEXT NOT NULL DEFAULT 'run_snapshot'",
    ),
    (
        "review_changesets",
        "workspace_id TEXT REFERENCES workspaces(id)",
    ),
    (
        "review_changesets",
        "before_snapshot_id TEXT REFERENCES review_snapshots(id)",
    ),
    (
        "review_changesets",
        "after_snapshot_id TEXT REFERENCES review_snapshots(id)",
    ),
    (
        "review_changesets",
        "binary_files INTEGER NOT NULL DEFAULT 0",
    ),
    (
        "review_changesets",
        "omitted_files INTEGER NOT NULL DEFAULT 0",
    ),
    (
        "review_changesets",
        "completeness TEXT NOT NULL DEFAULT 'complete'",
    ),
    (
        "review_changesets",
        "confidence TEXT NOT NULL DEFAULT 'normal'",
    ),
    ("review_changesets", "overlapped INTEGER NOT NULL DEFAULT 0"),
    ("review_changesets", "error_message TEXT"),
    ("review_snapshots", "ignored_paths TEXT"),
    ("review_file_changes", "previous_path TEXT"),
    ("review_file_changes", "binary INTEGER NOT NULL DEFAULT 0"),
    ("review_file_changes", "before_size INTEGER"),
    ("review_file_changes", "after_size INTEGER"),
    ("review_file_changes", "mime TEXT"),
    (
        "review_file_changes",
        "diff_truncated INTEGER NOT NULL DEFAULT 0",
    ),
    ("review_file_changes", "omission_reason TEXT"),
    // Phase 2 sandbox: suggested rule (JSON) for session/always-allow buttons.
    ("approval_requests", "save_suggestion TEXT"),
];

/// Optional run-archive migrations, whose failures do not block startup.
/// Required migrations belong in `db::apply_schema` with error propagation.
/// Existing entries are immutable once released.
pub(super) const VERSIONED_MIGRATIONS: &[(&str, &str, &str, &str)] = &[
    (
        "v1.1.3-runs-archived-at",
        "runs",
        "archived_at",
        "ALTER TABLE runs ADD COLUMN archived_at INTEGER",
    ),
    (
        "v1.1.9-thread-asset-root",
        "threads",
        "asset_root_id",
        "ALTER TABLE threads ADD COLUMN asset_root_id TEXT",
    ),
    (
        "v1.2.4-thread-title-seed",
        "threads",
        "title_seed",
        "ALTER TABLE threads ADD COLUMN title_seed TEXT",
    ),
    (
        "v1.2.5-thread-app-id",
        "threads",
        "app_id",
        "ALTER TABLE threads ADD COLUMN app_id TEXT",
    ),
];

/// A Desktop thread is a projection owner for at most one Agent session, and
/// an Agent session has at most one Desktop projection owner. This index is
/// installed by a dedicated migration after legacy duplicate bindings have
/// been detached.
pub(super) const AGENT_SESSION_BINDING_MIGRATION_VERSION: &str =
    "v1.1.5-unique-agent-session-binding";
pub(super) const REMOTE_PROMPT_RECEIPT_MIGRATION_VERSION: &str = "v1.1.7-remote-prompt-receipt";
pub(super) const SESSION_DELETE_INDEXES_MIGRATION_VERSION: &str = "v1.2.3-session-delete-indexes";
pub(super) const SESSION_DELETE_INDEXES_SQL: &str = include_str!("session_delete_indexes.sql");
pub(super) const UNIQUE_AGENT_SESSION_INDEX: &str =
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_threads_agent_session_unique \
     ON threads(agent_session_id) \
     WHERE agent_session_id IS NOT NULL AND agent_session_id != ''";

/// Columns renamed after their table's initial creation (N-3 aligned the DB
/// `type` columns with the Rust `*_type` fields). `CREATE TABLE IF NOT EXISTS`
/// can't rename a column on an existing table, so migrate in place. Applied
/// idempotently: only when the old name still exists and the new one does not.
/// `(table, old, new)`.
pub(super) const RENAMED_COLUMNS: &[(&str, &str, &str)] = &[
    // // ("run_events", "type", "event_type"), -- table dropped -- table dropped
    ("artifacts", "type", "artifact_type"),
];

/// Indexes that reference columns from `ADDED_COLUMNS`. These must run *after*
/// the `ALTER`s, not inside `SCHEMA`, or they fail with "no such column" on a
/// database created before those columns existed.
pub(super) const ADDED_INDEXES: &[&str] = &[
    "CREATE INDEX IF NOT EXISTS idx_runs_remote_prompt_receipt \
     ON runs(trigger_message_id, remote_accepted_at) \
     WHERE trigger_message_id IS NOT NULL",
    "CREATE INDEX IF NOT EXISTS idx_review_changesets_thread \
     ON review_changesets(thread_id, source_kind, created_at)",
    // One live artifact row per file per thread (see `ensure_artifact`). Kept
    // out of `SCHEMA` on purpose: development databases written by older builds
    // hold one row per write/edit of the same file, and this index cannot be
    // created until `dedupe_file_artifacts` has folded them — `SCHEMA` runs
    // first, before any migration step, so creating it there would fail on
    // exactly those legacy DBs. Do not extend this compatibility path for new
    // releases; any change to it must be an explicit versioned migration.
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_artifacts_thread_path \
     ON artifacts(thread_id, path) WHERE deleted_at IS NULL AND path IS NOT NULL",
];

/// Tables removed from the schema that must be dropped from pre-existing
/// databases. All four were created but never used (zero CRUD), so dropping them
/// can't lose data. Ordered so a table is dropped before the one it references,
/// keeping the drop FK-safe.
pub(super) const DROPPED_TABLES: &[&str] = &[
    // Research was removed: drop resources before collections (FK order).
    "research_resources",
    "research_collections",
    "data_credentials",
    "data_sources",
    "skill_enablements",
    "skills",
    // History tables are retired only by the transactional preservation
    // migration, never by this unconditional best-effort cleanup.
];

/// Columns to drop from existing tables (now read from agent).
pub(super) const DROPPED_COLUMNS: &[(&str, &str)] = &[
    ("threads", "model_provider"),
    ("threads", "model_id"),
    ("threads", "thinking_level"),
];
