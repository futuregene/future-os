//! Durable store for `future-tasks`.
//!
//! Single SQLite database at `<home>/.future/tasks/tasks.db`, WAL +
//! `busy_timeout=5000`. One host (the tick loop) is the writer; other hosts
//! (CLI, remote bridge) open the same file read/write through the same
//! `Store` — WAL serializes them. Schema lives here and is applied
//! idempotently; `meta.schema_version` guards future migrations.

use crate::types::*;
use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};

pub const STORE_SCHEMA_VERSION: i64 = 7;
pub const STORE_FILE: &str = "tasks.db";
pub const STORE_DIR: &str = "tasks";

/// The `tasks` column list, once — every task query selects exactly these, in
/// this order, and `task_from_row` reads them positionally.
const TASK_COLUMNS: &str = "
    id, name, enabled, prompt, prompt_version, cwd, model_id, thinking_level,
    session_policy, conversation_mode, thread_id, trigger_kind, trigger_json,
    next_due_at, pending_request_at, pending_origin, pending_actor,
    session_retention, created_at, updated_at, deleted_at,
    -- Appended rather than slotted next to `thinking_level`: `task_from_row`
    -- reads these positionally, so growing the list at the end keeps every
    -- older index where it was.
    timezone, action, command, command_timeout_secs";

const SQL_INSERT_TASK: &str = "
    INSERT INTO tasks (
        id, name, enabled, prompt, prompt_version, cwd, model_id, thinking_level,
        session_policy, conversation_mode, thread_id, trigger_kind, trigger_json,
        next_due_at, pending_request_at, pending_origin, pending_actor,
        session_retention, created_at, updated_at, deleted_at, timezone,
        action, command, command_timeout_secs
    ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,
              ?23,?24,?25)";

const SQL_UPDATE_TASK: &str = "
    UPDATE tasks SET
        name=?2, enabled=?3, prompt=?4, prompt_version=?5, cwd=?6, model_id=?7,
        thinking_level=?8, session_policy=?9, conversation_mode=?10, thread_id=?11,
        trigger_kind=?12, trigger_json=?13, next_due_at=?14,
        pending_request_at=?15, pending_origin=?16, pending_actor=?17,
        session_retention=?18, updated_at=?19, deleted_at=?20, timezone=?21,
        action=?22, command=?23, command_timeout_secs=?24
    WHERE id=?1";

/// `(enabled = 1)` plus "due now or explicitly requested" — the tick's query.
const SQL_DUE_TASKS: &str = "
    SELECT %COLUMNS% FROM tasks
    WHERE deleted_at IS NULL AND enabled = 1
      AND (pending_request_at IS NOT NULL
           OR (trigger_kind = 'schedule' AND next_due_at IS NOT NULL AND next_due_at <= ?1))
    ORDER BY next_due_at, created_at";

/// The earliest slot still ahead among live scheduled tasks. The tick loop
/// sleeps until it when it is sooner than the loop's own cadence, so a
/// second-level interval fires on its interval instead of on the cadence.
const SQL_NEXT_SCHEDULED_DUE: &str = "
    SELECT MIN(next_due_at) FROM tasks
    WHERE deleted_at IS NULL AND enabled = 1
      AND trigger_kind = 'schedule' AND next_due_at IS NOT NULL";

/// The `task_runs` column list (see `TASK_COLUMNS`).
/// The run's small columns: `result_text` (the saved answer) is deliberately
/// *not* here — listing 20 runs must not drag 20 answers across the wire. Read
/// it with [`Store::run_output`], one run at a time.
const RUN_COLUMNS: &str = "
    id, task_id, kind, origin, actor, due_at, status, thread_id, session_id,
    run_id, prompt_version, result_summary, feedback, feedback_note,
    started_at, finished_at, error_message, session_deleted, finish_reason, finish_note";

const SQL_INSERT_RUN: &str = "
    INSERT INTO task_runs (
        id, task_id, kind, origin, actor, due_at, status, thread_id, session_id,
        run_id, prompt_version, result_summary, feedback, feedback_note,
        started_at, finished_at, error_message, session_deleted, finish_reason, finish_note,
        owner
    ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)";

const SQL_UPDATE_RUN: &str = "
    UPDATE task_runs SET
        kind=?2, origin=?3, actor=?4, due_at=?5, status=?6, thread_id=?7, session_id=?8,
        run_id=?9, prompt_version=?10, result_summary=?11,
        feedback=?12, feedback_note=?13, started_at=?14, finished_at=?15, error_message=?16,
        session_deleted=?17, finish_reason=?18, finish_note=?19
    WHERE id=?1";

const SQL_RUNS_FOR_TASK: &str = "
    SELECT %COLUMNS% FROM task_runs WHERE task_id = ?1 ORDER BY started_at DESC LIMIT ?2";
/// Runs that are still in flight *for the task itself*. (The removed suggestion
/// pass was exempt from this: it was a side activity over a finished run and
/// must not hold a scheduled slot back. Its rows are deleted by the migration,
/// so nothing that is not the task's own work can be pending here.)
const SQL_COUNT_RUNNING: &str =
    "SELECT COUNT(*) FROM task_runs WHERE task_id = ?1 AND status = 'running'";

/// Every run still marked `running`, with the host process that claimed it.
///
/// This is the input to liveness reconciliation: `status` alone says a run has
/// not settled, never whether anyone is still carrying it. See
/// [`Store::reap_running_run`] for what settling one looks like.
const SQL_RUNNING_RUN_OWNERS: &str =
    "SELECT id, owner FROM task_runs WHERE status = 'running' ORDER BY started_at";

/// Settle one run that no live executor owns. Guarded on `status = 'running'`
/// so it can never rewrite a row that settled in the meantime (a run that came
/// back and finished between the liveness check and this write keeps its own
/// outcome).
const SQL_REAP_RUN: &str = "
    UPDATE task_runs SET status = 'failed', finished_at = ?2, error_message = ?3,
        finish_reason = ?4, finish_note = ?5
    WHERE id = ?1 AND status = 'running'";

const SQL_INTERRUPT_RUNNING: &str = "
    UPDATE task_runs SET status = 'failed', finished_at = ?1, error_message = 'interrupted',
        finish_reason = ?2, finish_note = ?3
    WHERE status = 'running'";

const SQL_INSERT_REVISION: &str = "
    INSERT INTO task_prompt_revisions (
        id, task_id, version, prompt, source, status, reason, confidence, source_run_id, created_at
    ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)";
const SQL_REVISIONS_FOR_TASK: &str = "
    SELECT id, task_id, version, prompt, source, status, reason, confidence, source_run_id, created_at
    FROM task_prompt_revisions WHERE task_id = ?1 ORDER BY version";
const SQL_NEXT_REVISION_VERSION: &str =
    "SELECT MAX(version) FROM task_prompt_revisions WHERE task_id = ?1";

/// Expand a `%COLUMNS%` template. Kept out of the query strings themselves so
/// the column list has exactly one definition.
fn with_columns(template: &str, columns: &str) -> String {
    template.replace("%COLUMNS%", columns)
}

const SQL_SET_SCHEMA_VERSION: &str = "
    INSERT INTO meta (key, value) VALUES ('schema_version', ?1)
    ON CONFLICT(key) DO NOTHING";

/// One schema step for a database written by an older build.
enum Migration {
    /// A column that database predates.
    Add(&'static str, &'static str, &'static str),
    /// A column the code stopped reading.
    Drop(&'static str, &'static str),
    /// One idempotent statement (a cleanup that leaves no state behind to
    /// guard on, so re-running it on every open is harmless).
    Exec(&'static str),
}

use Migration::{Add, Drop, Exec};

/// Applied in order on every open, each guarded by the column's own presence so
/// the list is idempotent and a database settles on the schema in one pass.
/// (`meta.schema_version` records when a database was born; it does not gate
/// these — a database written by any older build is brought forward by content,
/// not by version number.)
const MIGRATIONS: &[Migration] = &[
    Add(
        "tasks",
        "conversation_mode",
        "ALTER TABLE tasks ADD COLUMN conversation_mode TEXT NOT NULL DEFAULT 'workspace'",
    ),
    Drop("task_runs", "source_entry_id"),
    Drop("tasks", "last_run_at"),
    // The prompt-suggestion pass is gone. Its column goes with it, and so do the
    // rows it wrote: a leftover reflection pass still marked `running` would
    // block the task forever (the tick asks "is a run in flight?" and would
    // never hear back), and a pending suggestion is a record of something the
    // user can no longer see or act on. Versions the pass produced are *not*
    // touched: those became versions of the prompt, and the history is the
    // user's.
    Drop("tasks", "reflection"),
    Exec("DELETE FROM task_runs WHERE kind = 'reflection'"),
    Exec("DELETE FROM task_prompt_revisions WHERE status = 'proposed'"),
    // Per-task conversation retention, and the run-level answer it implies
    // (a deleted conversation takes the run's readability with it unless the
    // answer is saved on the row).
    Add(
        "tasks",
        "session_retention",
        "ALTER TABLE tasks ADD COLUMN session_retention TEXT NOT NULL DEFAULT 'keep'",
    ),
    Add(
        "task_runs",
        "result_text",
        "ALTER TABLE task_runs ADD COLUMN result_text TEXT",
    ),
    Add(
        "task_runs",
        "session_deleted",
        "ALTER TABLE task_runs ADD COLUMN session_deleted INTEGER NOT NULL DEFAULT 0",
    ),
    // Why a run ended, and the short note that outlives a deleted conversation.
    // Rows written before these existed keep NULL: unknown, which is the truth.
    Add(
        "task_runs",
        "finish_reason",
        "ALTER TABLE task_runs ADD COLUMN finish_reason TEXT",
    ),
    Add(
        "task_runs",
        "finish_note",
        "ALTER TABLE task_runs ADD COLUMN finish_note TEXT",
    ),
    // The zone a schedule's wall-clock times are read in. Rows written before
    // it existed keep NULL, which the kernel reads as "the host's zone, else
    // Beijing" — see `timezone::task_timezone`.
    Add(
        "tasks",
        "timezone",
        "ALTER TABLE tasks ADD COLUMN timezone TEXT",
    ),
    // Which host process claimed a run — the column that makes a leftover
    // `running` row decidable. Rows written before it existed keep NULL, which
    // a tick reads as "not this process's, and this process is the only host"
    // (see `host::tasks::reap_orphaned_runs`).
    Add(
        "task_runs",
        "owner",
        "ALTER TABLE task_runs ADD COLUMN owner TEXT",
    ),
    // What a run does: submit the prompt to the agent (the original action,
    // and the only one until now), or run a command line on the host. Rows
    // written before this existed are prompt tasks — that is what they were.
    Add(
        "tasks",
        "action",
        "ALTER TABLE tasks ADD COLUMN action TEXT NOT NULL DEFAULT 'prompt'",
    ),
    Add(
        "tasks",
        "command",
        "ALTER TABLE tasks ADD COLUMN command TEXT",
    ),
    Add(
        "tasks",
        "command_timeout_secs",
        "ALTER TABLE tasks ADD COLUMN command_timeout_secs INTEGER",
    ),
    // Council checks these bindings before and after reading each conversation.
    // Command runs with neither identity need no space in the index.
    Exec(
        "CREATE INDEX IF NOT EXISTS task_runs_binding ON task_runs(session_id, thread_id)
          WHERE session_id IS NOT NULL OR thread_id IS NOT NULL",
    ),
    Exec(
        "CREATE INDEX IF NOT EXISTS tasks_binding ON tasks(thread_id) WHERE thread_id IS NOT NULL",
    ),
];

/// The full schema. Single source of truth for a fresh database (see the
/// module doc: `meta.schema_version` guards later migrations).
const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS tasks (
  id               TEXT PRIMARY KEY,
  name             TEXT NOT NULL,
  enabled          INTEGER NOT NULL DEFAULT 1,
  prompt           TEXT NOT NULL,
  prompt_version   INTEGER NOT NULL DEFAULT 1,
  cwd              TEXT NOT NULL,
  model_id         TEXT,
  thinking_level   TEXT,
  session_policy   TEXT NOT NULL DEFAULT 'new',
  conversation_mode TEXT NOT NULL DEFAULT 'workspace',
  thread_id        TEXT,
  trigger_kind     TEXT NOT NULL,
  trigger_json     TEXT NOT NULL,
  -- Legacy column. Task dependencies were removed; nothing reads or writes it,
  -- and it is kept so an existing database needs no destructive migration.
  dep_join         TEXT NOT NULL DEFAULT 'all',
  next_due_at      INTEGER,
  pending_request_at INTEGER,
  pending_origin   TEXT,
  pending_actor    TEXT,
  session_retention TEXT NOT NULL DEFAULT 'keep',
  -- IANA zone the schedule's wall-clock times are in; NULL = the host's zone,
  -- else Beijing (a row from before the setting existed, or a hand-written one).
  timezone         TEXT,
  -- What a run does: 'prompt' (submit `prompt` to the agent) or 'command'
  -- (run `command` on the platform shell). `command_timeout_secs` bounds a
  -- command; NULL = the kernel's default.
  action           TEXT NOT NULL DEFAULT 'prompt',
  command          TEXT,
  command_timeout_secs INTEGER,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER
);
CREATE UNIQUE INDEX IF NOT EXISTS tasks_active_name ON tasks(name) WHERE deleted_at IS NULL;

-- Legacy tables. Task dependencies were removed; nothing reads or writes these
-- any more. They are kept (rather than dropped) so an existing database loses
-- no rows to a migration nobody asked for, and so a downgrade does not have to
-- recreate them. A future cleanup can drop them once no installation can still
-- carry rows worth keeping.
CREATE TABLE IF NOT EXISTS task_deps (
  task_id          TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  upstream_task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  on_condition     TEXT NOT NULL,
  PRIMARY KEY (task_id, upstream_task_id)
);

CREATE TABLE IF NOT EXISTS task_dep_state (
  task_id          TEXT NOT NULL,
  upstream_task_id TEXT NOT NULL,
  satisfied_run_id TEXT,
  satisfied_at     INTEGER,
  PRIMARY KEY (task_id, upstream_task_id),
  FOREIGN KEY (task_id) REFERENCES tasks(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS task_runs (
  id             TEXT PRIMARY KEY,
  task_id        TEXT NOT NULL REFERENCES tasks(id),
  kind           TEXT NOT NULL,
  origin         TEXT NOT NULL,
  actor          TEXT,
  due_at         INTEGER,
  status         TEXT NOT NULL,
  thread_id      TEXT,
  session_id     TEXT,
  run_id         TEXT,
  prompt_version INTEGER,
  result_summary TEXT,
  feedback       TEXT,
  feedback_note  TEXT,
  started_at     INTEGER,
  finished_at    INTEGER,
  error_message  TEXT,
  -- The answer this run gave, saved when the run settles. Kept out of the
  -- shared column list (see RUN_COLUMNS) so listing runs stays cheap.
  result_text    TEXT,
  -- The run's conversation was deleted after it settled.
  session_deleted INTEGER NOT NULL DEFAULT 0,
  -- Why the run ended (`answer`, `empty_answer`, `cancelled`, …). NULL means
  -- "not settled, or written before this was recorded" — never "succeeded".
  finish_reason   TEXT,
  -- One short line about where the output went (tools called, answer size),
  -- kept for runs that produced nothing usable so a deleted conversation is
  -- not the end of the story.
  finish_note     TEXT,
  -- The host process that claimed this run (`<pid>:<instance>`). NULL = a row
  -- written before this was recorded, or an insert that is not a claim. It is
  -- how a later tick tells a run that is still in flight from one whose process
  -- is gone — see `Store::running_run_owners`.
  owner           TEXT,
  UNIQUE(task_id, due_at)
);

CREATE TABLE IF NOT EXISTS task_prompt_revisions (
  id         TEXT PRIMARY KEY,
  task_id    TEXT NOT NULL REFERENCES tasks(id),
  version    INTEGER NOT NULL,
  prompt     TEXT NOT NULL,
  source     TEXT NOT NULL,
  status     TEXT NOT NULL,
  reason     TEXT,
  confidence REAL,
  source_run_id TEXT,
  created_at INTEGER NOT NULL,
  UNIQUE(task_id, version)
);
"#;

/// A write was refused because an undeleted task already carries that name —
/// the `tasks_active_name` index. Returned by [`Store::insert_task`] and
/// [`Store::update_task`] in place of the driver's
/// `UNIQUE constraint failed: tasks.name`, which is the database talking to a
/// developer: a host can print this one as-is and the user learns which task
/// holds the name and what to do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskNameTaken {
    /// The name the caller asked for.
    pub name: String,
    /// The task that already holds it (`""` when it could not be read back, so
    /// a racing delete still leaves a sentence rather than an empty pair of
    /// brackets).
    pub existing_id: String,
}

impl std::fmt::Display for TaskNameTaken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.existing_id.is_empty() {
            write!(
                f,
                "a task named \"{}\" already exists; rename this one or edit that task instead",
                self.name
            )
        } else {
            write!(
                f,
                "a task named \"{}\" already exists ({}); rename this one or edit that task instead",
                self.name, self.existing_id
            )
        }
    }
}

impl std::error::Error for TaskNameTaken {}

/// Whether the driver refused a write because a *live* task already has the
/// name being written (`tasks_active_name`). Only that one constraint has a
/// sentence for the user; every other failure passes through untouched.
fn is_taken_name_error(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(inner, Some(message))
            if inner.code == rusqlite::ErrorCode::ConstraintViolation
                && message.contains("tasks.name")
    )
}

pub fn store_dir(home: &Path) -> PathBuf {
    home.join(STORE_DIR)
}

pub fn store_path(home: &Path) -> PathBuf {
    store_dir(home).join(STORE_FILE)
}

/// Open (creating if needed) the tasks store under `home`.
pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(home: &Path) -> Result<Self> {
        let dir = store_dir(home);
        std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        let path = store_path(home);
        let conn = Connection::open(&path).with_context(|| format!("open {}", path.display()))?;
        conn.execute_batch(
            future_rpc::storage::StorageMode::from_env()
                .map_err(anyhow::Error::msg)?
                .pragmas(),
        )?;
        let store = Self { conn };
        store.apply_schema()?;
        Ok(store)
    }

    /// Open an existing store **read-only**; `None` when there is no database.
    ///
    /// For readers that only list (the TUI's jobs panel): `open` creates the
    /// file, applies the schema and runs migrations, which is a writer's job
    /// and must not happen because someone opened a sidebar. Nothing is
    /// created here, and a store whose schema is too new to read is a `None`
    /// rather than an error — the panel then simply has fewer rows.
    pub fn open_existing_read_only(home: &Path) -> Result<Option<Self>> {
        let path = store_path(home);
        if !path.is_file() {
            return Ok(None);
        }
        let conn = Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("open {} read-only", path.display()))?;
        let store = Self { conn };
        if store.list_tasks(false).is_err() {
            return Ok(None);
        }
        Ok(Some(store))
    }

    fn apply_schema(&self) -> Result<()> {
        self.conn.execute_batch(SCHEMA_SQL)?;
        for step in MIGRATIONS {
            match step {
                // `CREATE TABLE IF NOT EXISTS` leaves an existing table alone, so
                // a database written before a column needs it added explicitly;
                // a fresh one already has it.
                Migration::Add(table, column, sql) => {
                    if !self.has_column(table, column)? {
                        self.conn.execute_batch(sql)?;
                    }
                }
                // SQLite has no `DROP COLUMN IF EXISTS`. The guard is what makes
                // this re-runnable, and it is why a dropped column never has to
                // be named in a query again — a database that still carries it is
                // repaired on the next open rather than on the next query.
                Migration::Drop(table, column) => {
                    if self.has_column(table, column)? {
                        self.conn
                            .execute_batch(&format!("ALTER TABLE {table} DROP COLUMN {column}"))?;
                    }
                }
                Migration::Exec(sql) => {
                    self.conn.execute_batch(sql)?;
                }
            }
        }
        let values = params![STORE_SCHEMA_VERSION.to_string()];
        self.conn.execute(SQL_SET_SCHEMA_VERSION, values)?;
        Ok(())
    }

    fn has_column(&self, table: &str, column: &str) -> Result<bool> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?1"
        ))?;
        let mut rows = stmt.query(params![column])?;
        Ok(rows.next()?.is_some())
    }

    // ─── tasks ────────────────────────────────────────────────────────────

    pub fn insert_task(&self, task: &Task) -> Result<()> {
        let values = params![
            task.id,
            task.name,
            task.enabled as i64,
            task.prompt,
            task.prompt_version,
            task.cwd,
            task.model_id,
            task.thinking_level,
            session_policy_str(task.session_policy),
            conversation_mode_str(task.conversation_mode),
            task.thread_id,
            trigger_kind_str(task.trigger_kind),
            serde_json::to_string(&task.trigger_json)?,
            task.next_due_at,
            task.pending_request_at,
            task.pending_origin.map(run_origin_str),
            task.pending_actor,
            session_retention_str(task.session_retention),
            task.created_at,
            task.updated_at,
            task.deleted_at,
            task.timezone,
            action_str(&task.action),
            task.action.command(),
            action_timeout(&task.action),
        ];
        if let Err(err) = self.conn.execute(SQL_INSERT_TASK, values) {
            return Err(self.explain_write_error(err, &task.name));
        }
        Ok(())
    }

    pub fn update_task(&self, task: &Task) -> Result<()> {
        let values = params![
            task.id,
            task.name,
            task.enabled as i64,
            task.prompt,
            task.prompt_version,
            task.cwd,
            task.model_id,
            task.thinking_level,
            session_policy_str(task.session_policy),
            conversation_mode_str(task.conversation_mode),
            task.thread_id,
            trigger_kind_str(task.trigger_kind),
            serde_json::to_string(&task.trigger_json)?,
            task.next_due_at,
            task.pending_request_at,
            task.pending_origin.map(run_origin_str),
            task.pending_actor,
            session_retention_str(task.session_retention),
            task.updated_at,
            task.deleted_at,
            task.timezone,
            action_str(&task.action),
            task.action.command(),
            action_timeout(&task.action),
        ];
        if let Err(err) = self.conn.execute(SQL_UPDATE_TASK, values) {
            return Err(self.explain_write_error(err, &task.name));
        }
        Ok(())
    }

    /// A name collision is the one write failure with something to say to the
    /// user: name the task that already holds the name. Everything else is the
    /// driver's own error, returned unchanged.
    fn explain_write_error(&self, err: rusqlite::Error, name: &str) -> anyhow::Error {
        if !is_taken_name_error(&err) {
            return err.into();
        }
        let existing_id = self
            .find_task_by_name(name)
            .ok()
            .flatten()
            .map(|t| t.id)
            .unwrap_or_default();
        anyhow::Error::new(TaskNameTaken {
            name: name.to_string(),
            existing_id,
        })
    }

    pub fn get_task(&self, id: &str) -> Result<Option<Task>> {
        let sql = format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id = ?1");
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query_map(params![id], task_from_row)?;
        Ok(rows.next().transpose()?)
    }

    pub fn find_task_by_name(&self, name: &str) -> Result<Option<Task>> {
        let sql =
            format!("SELECT {TASK_COLUMNS} FROM tasks WHERE name = ?1 AND deleted_at IS NULL");
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query_map(params![name], task_from_row)?;
        Ok(rows.next().transpose()?)
    }

    /// Newest first, so a task the user just created is at the top of the panel
    /// and of `future task list`. `created_at` alone ties when several tasks are
    /// created in the same millisecond (a script, a test), so `rowid` breaks the
    /// tie by insertion order instead of leaving those rows arbitrary.
    pub fn list_tasks(&self, include_deleted: bool) -> Result<Vec<Task>> {
        let filter = if include_deleted {
            ""
        } else {
            "WHERE deleted_at IS NULL"
        };
        let sql = format!(
            "SELECT {TASK_COLUMNS} FROM tasks {filter} ORDER BY created_at DESC, rowid DESC"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], task_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn list_due_tasks(&self, now_ms: i64) -> Result<Vec<Task>> {
        let sql = with_columns(SQL_DUE_TASKS, TASK_COLUMNS);
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params![now_ms], task_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// The earliest schedule slot still ahead among live enabled tasks, or
    /// `None` when nothing is scheduled.
    ///
    /// Read after a tick, once every due task has been claimed and had its
    /// `next_due_at` advanced, so the answer is the next real slot the loop
    /// has to wait for. A pending explicit request is deliberately not part of
    /// this: storing one wakes the loop (`future_tasks` host `wake`), so the
    /// wait never needs to know about it.
    pub fn next_scheduled_due_ms(&self) -> Result<Option<i64>> {
        let mut stmt = self.conn.prepare(SQL_NEXT_SCHEDULED_DUE)?;
        let due: Option<i64> = stmt.query_row([], |row| row.get(0))?;
        Ok(due)
    }

    // ─── runs ─────────────────────────────────────────────────────────────

    /// Record a run row. `owner` is who claimed it — the host process that will
    /// execute and settle it — and `None` for a row that is not a claim (a
    /// fixture, an imported record). The tick stamps its own instance so a later
    /// tick can tell a run still in flight from one whose process is gone; see
    /// [`Store::running_run_owners`].
    pub fn insert_run(&self, run: &TaskRun) -> Result<()> {
        self.insert_run_owned(run, None)
    }

    /// [`Store::insert_run`], stamped with the claiming host.
    pub fn insert_run_owned(&self, run: &TaskRun, owner: Option<&str>) -> Result<()> {
        let values = params![
            run.id,
            run.task_id,
            run_kind_str(run.kind),
            run_origin_str(run.origin),
            run.actor,
            run.due_at,
            run_status_str(run.status),
            run.thread_id,
            run.session_id,
            run.run_id,
            run.prompt_version,
            run.result_summary,
            run.feedback,
            run.feedback_note,
            run.started_at,
            run.finished_at,
            run.error_message,
            run.session_deleted as i64,
            run.finish_reason,
            run.finish_note,
            owner,
        ];
        self.conn.execute(SQL_INSERT_RUN, values)?;
        Ok(())
    }

    pub fn update_run(&self, run: &TaskRun) -> Result<()> {
        let values = params![
            run.id,
            run_kind_str(run.kind),
            run_origin_str(run.origin),
            run.actor,
            run.due_at,
            run_status_str(run.status),
            run.thread_id,
            run.session_id,
            run.run_id,
            run.prompt_version,
            run.result_summary,
            run.feedback,
            run.feedback_note,
            run.started_at,
            run.finished_at,
            run.error_message,
            run.session_deleted as i64,
            run.finish_reason,
            run.finish_note,
        ];
        self.conn.execute(SQL_UPDATE_RUN, values)?;
        Ok(())
    }

    /// The answer a run gave, saved when it settled (head…tail, capped). `None`
    /// for a run recorded before this was stored, and for one that never
    /// reached an answer.
    ///
    /// Read one run at a time on purpose: the text is the biggest column in the
    /// table and every list query would otherwise carry it.
    pub fn run_output(&self, run_id: &str) -> Result<Option<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT result_text FROM task_runs WHERE id = ?1")?;
        let mut rows = stmt.query(params![run_id])?;
        Ok(rows
            .next()?
            .map(|row| row.get::<_, Option<String>>(0))
            .transpose()?
            .flatten())
    }

    /// Save the answer a run gave. Separate from [`Store::update_run`] so the
    /// text is written exactly once, at settle time, and no later row update
    /// (status, feedback, a cleared conversation) can blank it.
    pub fn set_run_output(&self, run_id: &str, text: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE task_runs SET result_text = ?2 WHERE id = ?1",
            params![run_id, text],
        )?;
        Ok(())
    }

    /// Record that the run's conversation was deleted, and forget the ids: a
    /// conversation nobody can open must not look openable in any client.
    pub fn mark_run_conversation_deleted(&self, run_id: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE task_runs SET thread_id = NULL, session_id = NULL, session_deleted = 1
             WHERE id = ?1",
            params![run_id],
        )?;
        Ok(())
    }

    pub fn get_run(&self, id: &str) -> Result<Option<TaskRun>> {
        let sql = format!("SELECT {RUN_COLUMNS} FROM task_runs WHERE id = ?1");
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query_map(params![id], run_from_row)?;
        Ok(rows.next().transpose()?)
    }

    pub fn list_runs_for_task(&self, task_id: &str, limit: i64) -> Result<Vec<TaskRun>> {
        let sql = with_columns(SQL_RUNS_FOR_TASK, RUN_COLUMNS);
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params![task_id, limit], run_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn latest_run_for_task(&self, task_id: &str) -> Result<Option<TaskRun>> {
        Ok(self.list_runs_for_task(task_id, 1)?.into_iter().next())
    }

    pub fn has_running_run(&self, task_id: &str) -> Result<bool> {
        let n: i64 = self
            .conn
            .query_row(SQL_COUNT_RUNNING, params![task_id], |row| row.get(0))?;
        Ok(n > 0)
    }

    /// Every run still marked `running`, paired with the host that claimed it
    /// (`None` for a row written before the column existed).
    ///
    /// A running row says only that nobody settled it. This is what a caller
    /// needs to decide whether anyone is still carrying it — the tick does that
    /// with [`Store::reap_running_run`] when a run's owner is no longer alive.
    pub fn running_run_owners(&self) -> Result<Vec<(String, Option<String>)>> {
        let mut stmt = self.conn.prepare(SQL_RUNNING_RUN_OWNERS)?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Settle one run nobody is carrying any more, as `failed` with the given
    /// reason and note.
    ///
    /// An audit row is not thrown away to unblock a schedule: it keeps its id,
    /// its start, its conversation, and gains the terminal state plus
    /// `finished_at` that whoever claimed it could not write. Returns whether a
    /// row changed — `false` means it settled on its own in the meantime, and
    /// that outcome is left alone.
    pub fn reap_running_run(
        &self,
        run_id: &str,
        at_ms: i64,
        error: &str,
        finish_reason: &str,
        finish_note: &str,
    ) -> Result<bool> {
        let n = self.conn.execute(
            SQL_REAP_RUN,
            params![run_id, at_ms, error, finish_reason, finish_note],
        )?;
        Ok(n > 0)
    }

    /// Startup reconciliation: a tasks loop began, so every run still marked
    /// `running` was left by a process that is gone.
    ///
    /// The data directory admits one host process at a time
    /// (`instance::InstanceGuard`), so this cannot fail a run that someone is
    /// actually working on. It stays here as the one sweep that also settles
    /// rows written before runs recorded an owner; from then on the tick
    /// reconciles by owner, without needing a restart.
    pub fn mark_interrupted_runs(&self, at_ms: i64) -> Result<usize> {
        let values = params![
            at_ms,
            crate::types::finish_reason::INTERRUPTED,
            "the tasks loop started and found this run still marked `running`: the process that \
             claimed it is gone, so its conversation is the only record left"
        ];
        let n = self.conn.execute(SQL_INTERRUPT_RUNNING, values)?;
        Ok(n)
    }

    // ─── prompt revisions ─────────────────────────────────────────────────

    pub fn insert_revision(&self, rev: &PromptRevision) -> Result<()> {
        let values = params![
            rev.id,
            rev.task_id,
            rev.version,
            rev.prompt,
            rev.source,
            rev.status,
            rev.reason,
            rev.confidence,
            rev.source_run_id,
            rev.created_at,
        ];
        self.conn.execute(SQL_INSERT_REVISION, values)?;
        // At most one version is in force. A new active version replaces whatever
        // was active before, so the older row is demoted in the same write — two
        // rows claiming to be active is a query waiting to pick the wrong one
        // (and `proposed`/`applied` rows keep their own status either way).
        if rev.status == REVISION_STATUS_ACTIVE {
            self.conn.execute(
                "UPDATE task_prompt_revisions SET status = ?3
                 WHERE task_id = ?1 AND version < ?2 AND status = 'active'",
                params![rev.task_id, rev.version, REVISION_STATUS_SUPERSEDED],
            )?;
        }
        Ok(())
    }

    pub fn list_revisions(&self, task_id: &str) -> Result<Vec<PromptRevision>> {
        let mut stmt = self.conn.prepare(SQL_REVISIONS_FOR_TASK)?;
        let rows = stmt.query_map(params![task_id], revision_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn next_revision_version(&self, task_id: &str) -> Result<i64> {
        let v: Option<i64> =
            self.conn
                .query_row(SQL_NEXT_REVISION_VERSION, params![task_id], |row| {
                    row.get(0)
                })?;
        Ok(v.unwrap_or(0) + 1)
    }
}

// ─── row mapping ────────────────────────────────────────────────────────────

fn revision_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PromptRevision> {
    Ok(PromptRevision {
        id: row.get(0)?,
        task_id: row.get(1)?,
        version: row.get(2)?,
        prompt: row.get(3)?,
        source: row.get(4)?,
        status: row.get(5)?,
        reason: row.get(6)?,
        confidence: row.get(7)?,
        source_run_id: row.get(8)?,
        created_at: row.get(9)?,
    })
}

fn task_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: row.get(0)?,
        name: row.get(1)?,
        enabled: row.get::<_, i64>(2)? != 0,
        prompt: row.get(3)?,
        prompt_version: row.get(4)?,
        cwd: row.get(5)?,
        model_id: row.get(6)?,
        thinking_level: row.get(7)?,
        session_policy: parse_session_policy(&row.get::<_, String>(8)?)
            .unwrap_or(SessionPolicy::New),
        conversation_mode: parse_conversation_mode(&row.get::<_, String>(9)?)
            .unwrap_or(ConversationMode::Workspace),
        thread_id: row.get(10)?,
        trigger_kind: parse_trigger_kind(&row.get::<_, String>(11)?).unwrap_or(TriggerKind::Manual),
        trigger_json: serde_json::from_str(&row.get::<_, String>(12)?)
            .unwrap_or(serde_json::Value::Null),
        next_due_at: row.get(13)?,
        pending_request_at: row.get(14)?,
        pending_origin: row
            .get::<_, Option<String>>(15)?
            .and_then(|s| parse_run_origin(&s)),
        pending_actor: row.get(16)?,
        session_retention: parse_session_retention(&row.get::<_, String>(17)?)
            .unwrap_or(SessionRetention::Keep),
        created_at: row.get(18)?,
        updated_at: row.get(19)?,
        deleted_at: row.get(20)?,
        timezone: row.get(21)?,
        action: parse_action(&row.get::<_, String>(22)?, row.get(23)?, row.get(24)?),
    })
}

fn run_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRun> {
    Ok(TaskRun {
        id: row.get(0)?,
        task_id: row.get(1)?,
        kind: parse_run_kind(&row.get::<_, String>(2)?).unwrap_or(RunKind::Main),
        origin: parse_run_origin(&row.get::<_, String>(3)?).unwrap_or(RunOrigin::Schedule),
        actor: row.get(4)?,
        due_at: row.get(5)?,
        status: parse_run_status(&row.get::<_, String>(6)?).unwrap_or(RunStatus::Failed),
        thread_id: row.get(7)?,
        session_id: row.get(8)?,
        run_id: row.get(9)?,
        prompt_version: row.get(10)?,
        result_summary: row.get(11)?,
        feedback: row.get(12)?,
        feedback_note: row.get(13)?,
        started_at: row.get(14)?,
        finished_at: row.get(15)?,
        error_message: row.get(16)?,
        session_deleted: row.get::<_, i64>(17)? != 0,
        finish_reason: row.get(18)?,
        finish_note: row.get(19)?,
    })
}

// ─── enum <-> str ───────────────────────────────────────────────────────────

fn trigger_kind_str(k: TriggerKind) -> &'static str {
    match k {
        TriggerKind::Manual => "manual",
        TriggerKind::Schedule => "schedule",
    }
}
fn parse_trigger_kind(s: &str) -> Option<TriggerKind> {
    match s {
        "manual" => Some(TriggerKind::Manual),
        "schedule" => Some(TriggerKind::Schedule),
        _ => None,
    }
}

fn action_str(action: &TaskAction) -> &'static str {
    match action {
        TaskAction::Prompt => "prompt",
        TaskAction::Command { .. } => "command",
    }
}

/// A stored row as the action it describes. An unknown kind — a row written by
/// a build that knows an action this one does not — reads as `prompt`: the
/// prompt column still holds whatever that task stored, so it keeps running the
/// way this build can run it rather than becoming unschedulable.
fn parse_action(kind: &str, command: Option<String>, timeout_secs: Option<i64>) -> TaskAction {
    match kind {
        "command" => TaskAction::Command {
            command: command.unwrap_or_default(),
            timeout_secs: timeout_secs
                .and_then(|secs| u64::try_from(secs).ok())
                .filter(|secs| *secs > 0),
        },
        _ => TaskAction::Prompt,
    }
}

/// The stored timeout: only a command carries one, and an absent value means
/// "the kernel's default" rather than a number this writer invented.
fn action_timeout(action: &TaskAction) -> Option<i64> {
    match action {
        TaskAction::Command { timeout_secs, .. } => timeout_secs.map(|secs| secs as i64),
        TaskAction::Prompt => None,
    }
}

fn conversation_mode_str(mode: ConversationMode) -> &'static str {
    match mode {
        ConversationMode::Chat => "chat",
        ConversationMode::Workspace => "workspace",
    }
}
fn parse_conversation_mode(s: &str) -> Option<ConversationMode> {
    match s {
        "chat" => Some(ConversationMode::Chat),
        "workspace" => Some(ConversationMode::Workspace),
        _ => None,
    }
}

fn session_policy_str(p: SessionPolicy) -> &'static str {
    match p {
        SessionPolicy::New => "new",
        SessionPolicy::Existing => "existing",
    }
}
fn parse_session_policy(s: &str) -> Option<SessionPolicy> {
    match s {
        "new" => Some(SessionPolicy::New),
        "existing" => Some(SessionPolicy::Existing),
        _ => None,
    }
}

fn session_retention_str(r: SessionRetention) -> &'static str {
    match r {
        // Whatever a caller stored, a task that reuses its conversation keeps
        // it: there is nothing to delete that the next run does not need.
        // `kernel::deletes_run_conversation` decides the effective behaviour;
        // this keeps the column honest about what the user asked for.
        SessionRetention::Keep => "keep",
        SessionRetention::Delete => "delete",
    }
}
fn parse_session_retention(s: &str) -> Option<SessionRetention> {
    match s {
        "keep" => Some(SessionRetention::Keep),
        "delete" => Some(SessionRetention::Delete),
        _ => None,
    }
}

fn run_kind_str(k: RunKind) -> &'static str {
    match k {
        RunKind::Main => "main",
        RunKind::Manual => "manual",
        RunKind::Chain => "chain",
    }
}
fn parse_run_kind(s: &str) -> Option<RunKind> {
    match s {
        "main" => Some(RunKind::Main),
        "manual" => Some(RunKind::Manual),
        "chain" => Some(RunKind::Chain),
        // `reflection` was the removed suggestion pass. A database from before
        // the removal has had those rows deleted by the migration above, and a
        // row that somehow survives reads as a plain main run rather than
        // failing the whole task.
        _ => None,
    }
}

fn run_origin_str(o: RunOrigin) -> &'static str {
    match o {
        RunOrigin::Schedule => "schedule",
        RunOrigin::Ui => "ui",
        RunOrigin::Cli => "cli",
        RunOrigin::Chain => "chain",
    }
}
fn parse_run_origin(s: &str) -> Option<RunOrigin> {
    match s {
        "schedule" => Some(RunOrigin::Schedule),
        "ui" => Some(RunOrigin::Ui),
        "cli" => Some(RunOrigin::Cli),
        "chain" => Some(RunOrigin::Chain),
        _ => None,
    }
}

fn run_status_str(s: RunStatus) -> &'static str {
    match s {
        RunStatus::Running => "running",
        RunStatus::Completed => "completed",
        RunStatus::Failed => "failed",
        RunStatus::Skipped => "skipped",
    }
}
fn parse_run_status(s: &str) -> Option<RunStatus> {
    match s {
        "running" => Some(RunStatus::Running),
        "completed" => Some(RunStatus::Completed),
        "failed" => Some(RunStatus::Failed),
        "skipped" => Some(RunStatus::Skipped),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn store() -> (TempDir, Store) {
        let dir = TempDir::new().unwrap();
        let s = Store::open(dir.path()).unwrap();
        (dir, s)
    }

    fn task(name: &str) -> Task {
        Task {
            id: new_task_id(),
            name: name.into(),
            enabled: true,
            prompt: "p".into(),
            prompt_version: 1,
            action: TaskAction::Prompt,
            cwd: "/tmp".into(),
            model_id: None,
            thinking_level: None,
            timezone: Some("Asia/Shanghai".into()),
            session_policy: SessionPolicy::New,
            conversation_mode: ConversationMode::Workspace,
            thread_id: None,
            trigger_kind: TriggerKind::Schedule,
            trigger_json: serde_json::json!({"mode":"daily","time":"09:00"}),
            next_due_at: Some(1_000),
            pending_request_at: None,
            pending_origin: None,
            pending_actor: None,
            session_retention: SessionRetention::Keep,
            created_at: 1,
            updated_at: 1,
            deleted_at: None,
        }
    }

    #[test]
    fn binding_indexes_are_installed_on_fresh_and_existing_ledgers_by_the_writer_only() {
        let (dir, s) = store();
        let indexes = |s: &Store| -> i64 {
            s.conn.query_row(
                "SELECT count(*) FROM sqlite_schema WHERE type='index' AND name IN ('task_runs_binding','tasks_binding')",
                [], |r| r.get(0),
            ).unwrap()
        };
        assert_eq!(indexes(&s), 2);
        s.conn
            .execute_batch(
                "DROP INDEX task_runs_binding; DROP INDEX tasks_binding;
            UPDATE meta SET value='6' WHERE key='schema_version'",
            )
            .unwrap();
        drop(s);
        let reader = Store::open_existing_read_only(dir.path()).unwrap().unwrap();
        assert_eq!(indexes(&reader), 0);
        drop(reader);
        for _ in 0..2 {
            assert_eq!(indexes(&Store::open(dir.path()).unwrap()), 2);
        }
    }

    #[test]
    fn a_reader_opens_the_store_without_creating_or_migrating_it() {
        let (dir, s) = store();
        s.insert_task(&task("listed")).unwrap();
        let reader = Store::open_existing_read_only(dir.path())
            .unwrap()
            .expect("an existing store opens read-only");
        let listed = reader.list_tasks(false).unwrap();
        let names: Vec<&str> = listed.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["listed"]);
        // Reading does not need a writer, and a write through a reader is the
        // failure SQLite is supposed to give us — not a silent mutation.
        assert!(reader.conn.execute("DELETE FROM tasks", []).is_err());

        // No database yet: a reader never creates one.
        let empty = TempDir::new().unwrap();
        assert!(Store::open_existing_read_only(empty.path())
            .unwrap()
            .is_none());
        assert!(!store_path(empty.path()).exists());
    }

    /// A store whose schema is too new (or whose file is not a database at all)
    /// is `None` for a reader, never an error and never a migration: the panel
    /// this feeds simply shows fewer rows instead of failing the host.
    #[test]
    fn a_reader_declines_a_store_it_cannot_read() {
        let dir = TempDir::new().unwrap();
        let path = store_path(dir.path());
        std::fs::create_dir_all(path.parent().expect("the store has a parent directory")).unwrap();
        std::fs::write(&path, b"this is not a sqlite database").unwrap();

        let opened = Store::open_existing_read_only(dir.path())
            .expect("an unreadable store must not be an error for a reader");
        assert!(
            opened.is_none(),
            "a file that is not a readable tasks database must be declined, not opened"
        );
    }

    /// The sentence a taken name produces must stay grammatical when the id of
    /// the task holding it could not be read back (a racing delete): no empty
    /// pair of brackets in a message a user reads.
    #[test]
    fn a_taken_name_without_an_id_still_reads_as_a_sentence() {
        let anonymous = TaskNameTaken {
            name: "daily backup".into(),
            existing_id: String::new(),
        }
        .to_string();
        assert_eq!(
            anonymous,
            "a task named \"daily backup\" already exists; rename this one or edit that task instead",
            "the sentence must not carry an empty id placeholder"
        );
        assert!(
            !anonymous.contains("()"),
            "no empty parentheses may reach the user, got {anonymous:?}"
        );

        let known = TaskNameTaken {
            name: "daily backup".into(),
            existing_id: "tsk_42".into(),
        }
        .to_string();
        assert!(
            known.contains("tsk_42"),
            "a known holder must be named for the user to act on, got {known:?}"
        );
    }

    #[test]
    fn insert_get_round_trip() {
        let (_dir, s) = store();
        let t = task("a");
        s.insert_task(&t).unwrap();
        let got = s.get_task(&t.id).unwrap().unwrap();
        assert_eq!(got.name, "a");
        assert_eq!(got.trigger_kind, TriggerKind::Schedule);
        assert_eq!(got.timezone.as_deref(), Some("Asia/Shanghai"));
    }

    /// A row written before the zone column existed reads back with none, which
    /// the kernel resolves to the host's zone rather than refusing to schedule.
    #[test]
    fn a_task_with_no_stored_zone_round_trips_as_none() {
        let (_dir, s) = store();
        let mut t = task("no-tz");
        t.timezone = None;
        s.insert_task(&t).unwrap();
        assert_eq!(s.get_task(&t.id).unwrap().unwrap().timezone, None);

        // And writing one through an update lands on the row.
        let mut stored = s.get_task(&t.id).unwrap().unwrap();
        stored.timezone = Some("Europe/Berlin".into());
        s.update_task(&stored).unwrap();
        assert_eq!(
            s.get_task(&t.id).unwrap().unwrap().timezone.as_deref(),
            Some("Europe/Berlin")
        );
    }

    #[test]
    fn active_name_is_unique() {
        let (_dir, s) = store();
        s.insert_task(&task("dup")).unwrap();
        let err = s.insert_task(&task("dup")).unwrap_err();
        assert!(
            err.downcast_ref::<TaskNameTaken>().is_some(),
            "a live name is unique: {err}"
        );
        // Soft-delete frees the name.
        let mut t = s.find_task_by_name("dup").unwrap().unwrap();
        t.deleted_at = Some(1);
        s.update_task(&t).unwrap();
        s.insert_task(&task("dup")).unwrap();
    }

    /// A rejected duplicate *insert* names the task that already holds the
    /// name, in words, and leaves the store as it was: one row, the first
    /// task's prompt, and a store that still takes writes.
    #[test]
    fn a_duplicate_name_is_refused_in_words_and_writes_nothing() {
        let (_dir, s) = store();
        let first = task("report");
        s.insert_task(&first).unwrap();

        let mut second = task("report");
        second.prompt = "the prompt that must not land".into();
        let err = s.insert_task(&second).unwrap_err();

        // The typed error, not the driver's text.
        let taken = err
            .downcast_ref::<TaskNameTaken>()
            .unwrap_or_else(|| panic!("expected a TaskNameTaken, got {err:?}"));
        assert_eq!(taken.name, "report");
        assert_eq!(taken.existing_id, first.id);

        let message = err.to_string();
        assert!(message.contains("\"report\""), "{message}");
        assert!(message.contains(&first.id), "{message}");
        assert!(
            message.contains("rename this one or edit that task instead"),
            "{message}"
        );
        assert!(!message.contains("UNIQUE"), "{message}");
        assert!(!message.contains("constraint"), "{message}");

        // Nothing half-written: one row, still the first task's prompt, and the
        // name still resolves to it.
        assert_eq!(s.list_tasks(false).unwrap().len(), 1);
        let stored = s.find_task_by_name("report").unwrap().unwrap();
        assert_eq!(stored.id, first.id);
        assert_eq!(stored.prompt, first.prompt);

        // The store is still usable after the refusal.
        s.insert_task(&task("another")).unwrap();
        assert_eq!(s.list_tasks(false).unwrap().len(), 2);
    }

    /// Renaming onto a taken name is the same refusal on the update path, and
    /// it names the *other* task, not the row being renamed.
    #[test]
    fn renaming_onto_a_taken_name_is_refused_in_words() {
        let (_dir, s) = store();
        let keep = task("keep");
        s.insert_task(&keep).unwrap();
        let mut other = task("other");
        s.insert_task(&other).unwrap();

        other.name = "keep".into();
        let err = s.update_task(&other).unwrap_err();
        let taken = err.downcast_ref::<TaskNameTaken>().expect("typed error");
        assert_eq!(taken.existing_id, keep.id);
        assert!(!err.to_string().contains("UNIQUE"), "{err}");

        // The row keeps its old name: the update was refused, not half-applied.
        assert_eq!(s.get_task(&other.id).unwrap().unwrap().name, "other");
    }

    /// Every other write failure keeps the driver's error: only the name index
    /// has a sentence for the user.
    #[test]
    fn a_non_name_failure_is_not_rewritten() {
        let (_dir, s) = store();
        s.insert_task(&task("kept")).unwrap();

        // Same primary key, different name: a collision on `tasks.id`, which is
        // not a taken name and must not be reported as one.
        let mut duplicate_id = task("fresh-name");
        duplicate_id.id = s.find_task_by_name("kept").unwrap().unwrap().id;
        let err = s.insert_task(&duplicate_id).unwrap_err();
        assert!(
            err.downcast_ref::<TaskNameTaken>().is_none(),
            "a primary-key collision must not be reported as a taken name: {err}"
        );
    }

    #[test]
    fn due_tasks_picks_pending_and_scheduled() {
        let (_dir, s) = store();
        let mut t1 = task("due");
        t1.next_due_at = Some(500);
        s.insert_task(&t1).unwrap();
        let mut t2 = task("pending");
        t2.next_due_at = None;
        t2.pending_request_at = Some(400);
        s.insert_task(&t2).unwrap();
        let mut t3 = task("future");
        t3.next_due_at = Some(10_000);
        s.insert_task(&t3).unwrap();
        let due = s.list_due_tasks(1_000).unwrap();
        let names: Vec<_> = due.iter().map(|t| t.name.as_str()).collect();
        assert!(names.contains(&"due"));
        assert!(names.contains(&"pending"));
        assert!(!names.contains(&"future"));
    }

    #[test]
    fn run_insert_update_and_interrupted() {
        let (_dir, s) = store();
        let t = task("r");
        s.insert_task(&t).unwrap();
        let run = TaskRun {
            id: new_run_id(),
            task_id: t.id.clone(),
            kind: RunKind::Main,
            origin: RunOrigin::Schedule,
            actor: None,
            due_at: Some(1_000),
            status: RunStatus::Running,
            thread_id: None,
            session_id: None,
            run_id: None,
            prompt_version: Some(1),
            result_summary: None,
            feedback: None,
            feedback_note: None,
            started_at: Some(1_000),
            finished_at: None,
            error_message: None,
            session_deleted: false,
            finish_reason: None,
            finish_note: None,
        };
        s.insert_run(&run).unwrap();
        assert!(s.has_running_run(&t.id).unwrap());
        let n = s.mark_interrupted_runs(2_000).unwrap();
        assert_eq!(n, 1);
        let got = s.get_run(&run.id).unwrap().unwrap();
        assert_eq!(got.status, RunStatus::Failed);
        assert_eq!(got.error_message.as_deref(), Some("interrupted"));
    }

    /// The prompt-suggestion pass is gone, and its leftovers are cleaned on
    /// open: the column it wrote is dropped, a pass still marked `running` is
    /// deleted (it would otherwise hold the task back forever — the tick asks
    /// "is a run in flight?" and would never hear back), and a pending
    /// suggestion goes with it. A version the pass produced is *not* touched:
    /// that became a version of the prompt.
    #[test]
    fn a_database_from_before_the_suggestion_pass_is_cleaned_on_open() {
        let dir = TempDir::new().unwrap();
        let s = Store::open(dir.path()).unwrap();
        let t = task("legacy");
        s.insert_task(&t).unwrap();
        let raw = Connection::open(store_path(dir.path())).unwrap();
        // A pass that was in flight when the old build was closed.
        raw.execute(
            "INSERT INTO task_runs (id, task_id, kind, origin, status, started_at)
             VALUES ('trn_reflection', ?1, 'reflection', 'reflection', 'running', 1)",
            params![t.id],
        )
        .unwrap();
        raw.execute(
            "INSERT INTO task_prompt_revisions (id, task_id, version, prompt, source, status, created_at)
             VALUES ('rev_pending', ?1, 0, 'a suggested prompt', 'reflection', 'proposed', 1)",
            params![t.id],
        )
        .unwrap();
        // …and one the user had already accepted, which is history now.
        raw.execute(
            "INSERT INTO task_prompt_revisions (id, task_id, version, prompt, source, status, created_at)
             VALUES ('rev_accepted', ?1, 1, 'the prompt that ran', 'reflection', 'active', 1)",
            params![t.id],
        )
        .unwrap();
        drop(raw);

        // Re-opening runs the migration.
        let s = Store::open(dir.path()).unwrap();
        assert!(
            s.list_runs_for_task(&t.id, 10).unwrap().is_empty(),
            "the pass's ledger rows are gone"
        );
        assert!(
            !s.has_running_run(&t.id).unwrap(),
            "a stale pass must not hold the task back"
        );
        let revisions = s.list_revisions(&t.id).unwrap();
        assert_eq!(revisions.len(), 1, "{revisions:?}");
        assert_eq!(revisions[0].id, "rev_accepted");
        assert_eq!(revisions[0].status, REVISION_STATUS_ACTIVE);

        let raw = Connection::open(store_path(dir.path())).unwrap();
        let has_column: i64 = raw
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('tasks') WHERE name = 'reflection'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(has_column, 0, "the column goes with the feature");
        // The task itself still reads, including its prompt version.
        let got = s.get_task(&t.id).unwrap().unwrap();
        assert_eq!(got.name, "legacy");
        // …and a task written before conversation retention existed reads as
        // "keep", the behaviour it was running with.
        assert_eq!(got.session_retention, SessionRetention::Keep);
    }

    /// A stored retention value this build does not know (a newer version wrote
    /// it, or the row was edited by hand) must not be read as "the user asked to
    /// delete the conversation": `keep` is the safe default. The pair of
    /// functions that spell the column is also the pair that parses it.
    #[test]
    fn an_unknown_session_retention_reads_as_keep_and_the_spelling_round_trips() {
        for retention in [SessionRetention::Keep, SessionRetention::Delete] {
            assert_eq!(
                parse_session_retention(session_retention_str(retention)),
                Some(retention),
                "the crate must read back exactly what it writes"
            );
        }
        assert_eq!(
            parse_session_retention("purge"),
            None,
            "an unknown value has no meaning"
        );

        let dir = TempDir::new().unwrap();
        let s = Store::open(dir.path()).unwrap();
        let t = task("unknown-retention");
        s.insert_task(&t).unwrap();
        let raw = Connection::open(store_path(dir.path())).unwrap();
        raw.execute(
            "UPDATE tasks SET session_retention = 'purge' WHERE id = ?1",
            params![t.id],
        )
        .unwrap();
        drop(raw);

        assert_eq!(
            s.get_task(&t.id).unwrap().unwrap().session_retention,
            SessionRetention::Keep,
            "an unreadable retention must never delete a conversation"
        );
    }

    /// A run row written before the answer was saved on it: reading it must not
    /// invent an answer, and the run must not claim its conversation was
    /// deleted.
    #[test]
    fn a_run_written_before_the_answer_was_stored_reads_as_empty() {
        let dir = TempDir::new().unwrap();
        let s = Store::open(dir.path()).unwrap();
        let t = task("old-run");
        s.insert_task(&t).unwrap();
        let raw = Connection::open(store_path(dir.path())).unwrap();
        raw.execute(
            "INSERT INTO task_runs (id, task_id, kind, origin, status, session_id, started_at)
             VALUES ('trn_old', ?1, 'main', 'schedule', 'completed', 'sess_old', 1)",
            params![t.id],
        )
        .unwrap();
        drop(raw);

        let run = s.get_run("trn_old").unwrap().unwrap();
        assert!(!run.session_deleted, "nothing deleted it");
        assert_eq!(run.session_id.as_deref(), Some("sess_old"));
        assert_eq!(s.run_output("trn_old").unwrap(), None);
    }

    #[test]
    fn revisions_are_ordered() {
        let (_dir, s) = store();
        let t = task("rev");
        s.insert_task(&t).unwrap();
        for v in 1..=3 {
            s.insert_revision(&PromptRevision {
                id: new_revision_id(),
                task_id: t.id.clone(),
                version: v,
                prompt: format!("p{v}"),
                source: "user".into(),
                status: if v == 3 { "active" } else { "superseded" }.into(),
                reason: None,
                confidence: None,
                source_run_id: None,
                created_at: v,
            })
            .unwrap();
        }
        let revs = s.list_revisions(&t.id).unwrap();
        assert_eq!(revs.len(), 3);
        assert_eq!(revs[2].version, 3);
        assert_eq!(s.next_revision_version(&t.id).unwrap(), 4);
    }

    /// Only one version is ever in force: writing a new active row demotes the
    /// older one, so a query for `status='active'` cannot return two answers
    /// (which is what applying a suggestion over an applied one used to leave
    /// behind).
    #[test]
    fn a_new_active_version_demotes_the_previous_one() {
        let (_dir, s) = store();
        let t = task("promote");
        s.insert_task(&t).unwrap();
        let row = |version: i64, status: &str| PromptRevision {
            id: new_revision_id(),
            task_id: t.id.clone(),
            version,
            prompt: format!("p{version}"),
            source: "user".into(),
            status: status.into(),
            reason: None,
            confidence: None,
            source_run_id: None,
            created_at: version,
        };
        s.insert_revision(&row(1, REVISION_STATUS_ACTIVE)).unwrap();
        s.insert_revision(&row(2, REVISION_STATUS_ACTIVE)).unwrap();
        let revs = s.list_revisions(&t.id).unwrap();
        assert_eq!(revs[0].status, REVISION_STATUS_SUPERSEDED);
        assert_eq!(revs[1].status, REVISION_STATUS_ACTIVE);

        // A suggestion is not in the version sequence and keeps its own status.
        s.insert_revision(&row(0, "proposed")).unwrap();
        let revs = s.list_revisions(&t.id).unwrap();
        assert_eq!(revs[0].status, "proposed");
        assert_eq!(revs[2].status, REVISION_STATUS_ACTIVE);
    }

    // ─── paths and opening ────────────────────────────────────────────────

    #[test]
    fn the_store_lives_under_the_home_it_was_opened_with() {
        let dir = TempDir::new().unwrap();
        assert_eq!(store_dir(dir.path()), dir.path().join("tasks"));
        assert_eq!(
            store_path(dir.path()),
            dir.path().join("tasks").join("tasks.db")
        );
        // Opening creates the directory (a fresh home has no `.future` yet), is
        // idempotent, and records the schema version once.
        let first = Store::open(dir.path()).unwrap();
        assert!(store_path(dir.path()).exists());
        drop(first);
        let second = Store::open(dir.path()).unwrap();
        let version: String = second
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(version, STORE_SCHEMA_VERSION.to_string());
        let rows: i64 = second
            .conn
            .query_row("SELECT COUNT(*) FROM meta", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1, "re-opening must not duplicate the meta row");
    }

    /// A database written before a column was dropped carries it until the next
    /// open, and the repair must not disturb the rows around it.
    #[test]
    fn a_dropped_column_is_removed_from_a_database_that_still_carries_it() {
        let dir = TempDir::new().unwrap();
        let t = task("legacy");
        {
            let s = Store::open(dir.path()).unwrap();
            s.insert_task(&t).unwrap();
            s.insert_run(&run_row(&t.id, RunStatus::Completed, 1))
                .unwrap();
            // An older build's `task_runs` had this column.
            s.conn
                .execute_batch("ALTER TABLE task_runs ADD COLUMN source_entry_id TEXT")
                .unwrap();
            assert!(s.has_column("task_runs", "source_entry_id").unwrap());
        }

        let reopened = Store::open(dir.path()).unwrap();
        assert!(
            !reopened.has_column("task_runs", "source_entry_id").unwrap(),
            "opening must bring the schema forward, not just tolerate the column"
        );
        // The rows are untouched, and reads work through the new column list.
        let runs = reopened.list_runs_for_task(&t.id, 10).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, RunStatus::Completed);
        assert_eq!(reopened.get_task(&t.id).unwrap().unwrap().name, "legacy");
    }

    /// The other half of the migration list: a database written before a column
    /// existed gets it added, and the guard makes a second open a no-op.
    #[test]
    fn a_missing_column_is_added_to_a_database_that_predates_it() {
        let dir = TempDir::new().unwrap();
        {
            let s = Store::open(dir.path()).unwrap();
            s.insert_task(&task("old")).unwrap();
            // Mimic a database from before `conversation_mode` was introduced.
            s.conn
                .execute_batch("ALTER TABLE tasks DROP COLUMN conversation_mode")
                .unwrap();
            assert!(!s.has_column("tasks", "conversation_mode").unwrap());
        }

        let reopened = Store::open(dir.path()).unwrap();
        assert!(
            reopened.has_column("tasks", "conversation_mode").unwrap(),
            "opening adds the column rather than failing on the missing one"
        );
        // Rows written against the old schema read back on the default.
        let t = reopened.find_task_by_name("old").unwrap().unwrap();
        assert_eq!(t.conversation_mode, ConversationMode::Workspace);

        // A database from before command actions gains all three columns, and
        // its rows read as the prompt tasks they were.
        drop(reopened);
        {
            let s = Store::open(dir.path()).unwrap();
            s.conn
                .execute_batch(
                    "ALTER TABLE tasks DROP COLUMN action; \
                     ALTER TABLE tasks DROP COLUMN command; \
                     ALTER TABLE tasks DROP COLUMN command_timeout_secs",
                )
                .unwrap();
        }
        let reopened = Store::open(dir.path()).unwrap();
        assert!(reopened.has_column("tasks", "action").unwrap());
        assert!(reopened.has_column("tasks", "command").unwrap());
        assert!(reopened
            .has_column("tasks", "command_timeout_secs")
            .unwrap());
        let t = reopened.find_task_by_name("old").unwrap().unwrap();
        assert_eq!(t.action, TaskAction::Prompt);

        // Re-running the list is idempotent: the column is there, so the step
        // does nothing and the open still succeeds.
        drop(reopened);
        let third = Store::open(dir.path()).unwrap();
        assert_eq!(third.find_task_by_name("old").unwrap().unwrap().name, "old");
    }

    /// The reason a run ended survives a round trip, and a database written
    /// before the column existed keeps `NULL` — which the readers must treat as
    /// "unknown", never as "answered".
    #[test]
    fn finish_reason_and_note_round_trip_and_default_to_unknown() {
        let (dir, s) = store();
        let t = task("reasons");
        s.insert_task(&t).unwrap();

        let mut run = crate::types::TaskRun {
            id: crate::types::new_run_id(),
            task_id: t.id.clone(),
            kind: RunKind::Main,
            origin: RunOrigin::Schedule,
            actor: None,
            due_at: Some(1),
            status: RunStatus::Running,
            thread_id: None,
            session_id: None,
            run_id: None,
            prompt_version: Some(1),
            result_summary: None,
            feedback: None,
            feedback_note: None,
            started_at: Some(1),
            finished_at: None,
            error_message: None,
            finish_reason: None,
            finish_note: None,
            session_deleted: false,
        };
        s.insert_run(&run).unwrap();
        let pending = s.get_run(&run.id).unwrap().unwrap();
        assert!(pending.finish_reason.is_none(), "an unsettled run has none");

        run.status = RunStatus::Failed;
        run.finished_at = Some(2);
        run.finish_reason = Some(crate::types::finish_reason::EMPTY_ANSWER.to_string());
        run.finish_note = Some("answer: 0 chars · last tool call: shell".into());
        s.update_run(&run).unwrap();
        let settled = s.get_run(&run.id).unwrap().unwrap();
        assert_eq!(
            settled.finish_reason.as_deref(),
            Some(crate::types::finish_reason::EMPTY_ANSWER)
        );
        assert_eq!(
            settled.finish_note.as_deref(),
            Some("answer: 0 chars · last tool call: shell")
        );

        // A database from before the column: dropping it must be repaired on
        // the next open, and the rows already there read as unknown.
        s.conn
            .execute_batch(
                "ALTER TABLE task_runs DROP COLUMN finish_reason; \
                 ALTER TABLE task_runs DROP COLUMN finish_note",
            )
            .unwrap();
        drop(s);
        let reopened = Store::open(dir.path()).unwrap();
        let read = reopened.get_run(&run.id).unwrap().unwrap();
        assert!(read.finish_reason.is_none(), "{read:?}");
        assert!(read.finish_note.is_none(), "{read:?}");
    }

    /// Both conversation modes round-trip, and an unparseable value falls back
    /// to the behaviour every task had before the setting existed.
    #[test]
    fn conversation_mode_round_trips_and_defaults_to_workspace() {
        let (_dir, s) = store();
        for mode in [ConversationMode::Chat, ConversationMode::Workspace] {
            let mut t = task("m");
            t.name = format!("{mode:?}");
            t.conversation_mode = mode;
            s.insert_task(&t).unwrap();
            let read = s.find_task_by_name(&t.name).unwrap().unwrap();
            assert_eq!(read.conversation_mode, mode);
        }

        // A row written by something that did not know the column: blank it out
        // and read it back.
        let mut t = task("blank");
        s.insert_task(&t).unwrap();
        s.conn
            .execute(
                "UPDATE tasks SET conversation_mode = 'nonsense' WHERE id = ?1",
                params![t.id],
            )
            .unwrap();
        let read = s.find_task_by_name("blank").unwrap().unwrap();
        assert_eq!(read.conversation_mode, ConversationMode::Workspace);

        // A `Task` serialized by a build that did not have the field deserializes
        // onto the mode every task had before the setting existed.
        t.conversation_mode = ConversationMode::Chat;
        assert_eq!(
            serde_json::to_string(&t.conversation_mode).unwrap(),
            "\"chat\""
        );
        let mut json = serde_json::to_value(&t).unwrap();
        json.as_object_mut().unwrap().remove("conversation_mode");
        let restored: Task = serde_json::from_value(json).unwrap();
        assert_eq!(restored.conversation_mode, ConversationMode::Workspace);
    }

    // ─── tasks ────────────────────────────────────────────────────────────

    /// Both actions round-trip; a row written before the columns existed (or
    /// blanked out) is a prompt task, which is what every task was.
    #[test]
    fn an_action_round_trips_and_defaults_to_prompt() {
        let (_dir, s) = store();

        let mut t = task("cmd");
        t.action = TaskAction::Command {
            command: "./run.sh --fast".into(),
            timeout_secs: Some(90),
        };
        s.insert_task(&t).unwrap();
        let read = s.find_task_by_name("cmd").unwrap().unwrap();
        assert_eq!(
            read.action,
            TaskAction::Command {
                command: "./run.sh --fast".into(),
                timeout_secs: Some(90),
            }
        );

        // No stored timeout means the kernel's default, not a number the reader
        // invented.
        let mut t = task("cmd-default");
        t.action = TaskAction::Command {
            command: "echo hi".into(),
            timeout_secs: None,
        };
        s.insert_task(&t).unwrap();
        let read = s.find_task_by_name("cmd-default").unwrap().unwrap();
        assert_eq!(
            read.action,
            TaskAction::Command {
                command: "echo hi".into(),
                timeout_secs: None,
            }
        );
        assert_eq!(read.action.timeout_secs(), DEFAULT_COMMAND_TIMEOUT_SECS);

        // A prompt task stores no line, even if the kernel keeps the column.
        let prompt = task("plain");
        s.insert_task(&prompt).unwrap();
        let read = s.find_task_by_name("plain").unwrap().unwrap();
        assert_eq!(read.action, TaskAction::Prompt);
        assert_eq!(read.action.command(), None);

        // A row an older build wrote has no action at all: the migration gives
        // it 'prompt'.
        s.conn
            .execute(
                "UPDATE tasks SET action = 'nonsense', command = 'x' WHERE id = ?1",
                params![prompt.id],
            )
            .unwrap();
        let read = s.find_task_by_name("plain").unwrap().unwrap();
        assert_eq!(read.action, TaskAction::Prompt);

        // A Task serialized by a build without the field deserializes onto the
        // action every task had before the setting existed.
        let json = serde_json::to_value(&prompt).unwrap();
        let mut json = json;
        json.as_object_mut().unwrap().remove("action");
        let restored: Task = serde_json::from_value(json).unwrap();
        assert_eq!(restored.action, TaskAction::Prompt);
    }

    #[test]
    fn every_optional_task_field_round_trips() {
        let (_dir, s) = store();
        let mut t = task("full");
        t.enabled = false;
        t.model_id = Some("future/model".into());
        t.thinking_level = Some("high".into());
        t.session_policy = SessionPolicy::Existing;
        t.thread_id = Some("thr_1".into());
        t.trigger_kind = TriggerKind::Manual;
        t.trigger_json = serde_json::json!({"mode":"interval","every_minutes":5,"anchor":7});
        t.pending_request_at = Some(42);
        t.pending_origin = Some(RunOrigin::Chain);
        t.pending_actor = Some("task:tsk_up".into());
        t.deleted_at = Some(9);
        s.insert_task(&t).unwrap();

        let got = s.get_task(&t.id).unwrap().unwrap();
        assert_eq!(got, t, "insert/get must be lossless");
        // A write through `update_task` reaches every column.
        let mut edited = got.clone();
        edited.enabled = true;
        edited.session_policy = SessionPolicy::New;
        edited.pending_origin = Some(RunOrigin::Ui);
        edited.deleted_at = None;
        s.update_task(&edited).unwrap();
        assert_eq!(s.get_task(&t.id).unwrap().unwrap(), edited);
    }

    #[test]
    fn find_by_name_skips_soft_deleted_tasks() {
        let (_dir, s) = store();
        let mut t = task("gone");
        t.deleted_at = Some(1);
        s.insert_task(&t).unwrap();
        assert!(s.find_task_by_name("gone").unwrap().is_none());
        assert!(s.find_task_by_name("never-existed").unwrap().is_none());
        assert!(s.get_task("never-existed").unwrap().is_none());
        assert!(s.get_run("never-existed").unwrap().is_none());
    }

    #[test]
    fn list_tasks_honours_the_include_deleted_flag() {
        let (_dir, s) = store();
        s.insert_task(&task("live")).unwrap();
        let mut dead = task("dead");
        dead.deleted_at = Some(1);
        s.insert_task(&dead).unwrap();

        let live = s.list_tasks(false).unwrap();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].name, "live");
        let all = s.list_tasks(true).unwrap();
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn list_tasks_returns_the_newest_first() {
        let (_dir, s) = store();
        let mut older = task("older");
        older.created_at = 1_000;
        s.insert_task(&older).unwrap();
        let mut newer = task("newer");
        newer.created_at = 2_000;
        s.insert_task(&newer).unwrap();
        // Same millisecond: insertion order decides, so a script that creates
        // several tasks at once still reads back the order it made them in.
        let mut tied = task("tied");
        tied.created_at = 2_000;
        s.insert_task(&tied).unwrap();

        let names: Vec<String> = s
            .list_tasks(false)
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(names, ["tied", "newer", "older"]);
    }

    #[test]
    fn due_tasks_exclude_disabled_deleted_and_future_rows() {
        let (_dir, s) = store();
        let mut disabled = task("disabled");
        disabled.enabled = false;
        disabled.next_due_at = Some(1);
        s.insert_task(&disabled).unwrap();

        let mut deleted = task("deleted");
        deleted.deleted_at = Some(1);
        deleted.next_due_at = Some(1);
        s.insert_task(&deleted).unwrap();

        let mut manual_due_by_time = task("manual-future");
        manual_due_by_time.trigger_kind = TriggerKind::Manual;
        manual_due_by_time.next_due_at = Some(1);
        s.insert_task(&manual_due_by_time).unwrap();

        let mut scheduled = task("scheduled");
        scheduled.next_due_at = Some(500);
        s.insert_task(&scheduled).unwrap();

        let due = s.list_due_tasks(1_000).unwrap();
        let names: Vec<&str> = due.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["scheduled"],
            "only an enabled, live schedule fires"
        );

        // A manual task is still claimable through its pending request.
        let mut manual = s.find_task_by_name("manual-future").unwrap().unwrap();
        manual.pending_request_at = Some(600);
        s.update_task(&manual).unwrap();
        let due = s.list_due_tasks(1_000).unwrap();
        let names: Vec<&str> = due.iter().map(|t| t.name.as_str()).collect();
        assert!(names.contains(&"manual-future"), "{names:?}");
    }

    /// The next-slot query sees only live enabled schedules — never a manual
    /// task, a removed one, or a disabled one — and reports the earliest. It is
    /// what the tick loop sleeps toward, so a second-level interval fires on its
    /// own grid instead of the loop's 30-second cadence.
    #[test]
    fn next_scheduled_due_is_the_earliest_live_slot() {
        let (_dir, s) = store();
        assert_eq!(s.next_scheduled_due_ms().unwrap(), None);

        let mut disabled = task("disabled");
        disabled.enabled = false;
        disabled.next_due_at = Some(100);
        s.insert_task(&disabled).unwrap();

        let mut removed = task("removed");
        removed.deleted_at = Some(1);
        removed.next_due_at = Some(200);
        s.insert_task(&removed).unwrap();

        let mut manual = task("manual");
        manual.trigger_kind = TriggerKind::Manual;
        manual.next_due_at = Some(300);
        s.insert_task(&manual).unwrap();

        let mut late = task("late");
        late.next_due_at = Some(9_000);
        s.insert_task(&late).unwrap();

        let mut soon = task("soon");
        soon.next_due_at = Some(1_500);
        s.insert_task(&soon).unwrap();

        assert_eq!(s.next_scheduled_due_ms().unwrap(), Some(1_500));

        // Taking the earliest off the schedule hands over the next one.
        soon.next_due_at = None;
        s.update_task(&soon).unwrap();
        assert_eq!(s.next_scheduled_due_ms().unwrap(), Some(9_000));
    }

    /// The schedule a run writes back across a spring-forward gap keeps the task
    /// in the tick's query instead of taking it off the schedule (h2-C1).
    ///
    /// `host/src/tasks.rs::claim` recomputes `next_due_at` exactly this way after
    /// a scheduled run; `None` here is not "nothing today" but the store's
    /// "no longer scheduled", which `SQL_DUE_TASKS` reads as never due again.
    #[test]
    fn a_daily_zone_task_stays_due_across_the_spring_forward_gap() {
        let (_dir, s) = store();
        let mut t = task("dst-daily");
        t.timezone = Some("America/New_York".into());
        t.trigger_json = serde_json::json!({"mode":"daily","time":"02:30"});
        // 2026-03-07 02:30 EST — the last run before the clocks jump.
        let ran_at: i64 = 1_772_868_600_000;
        t.next_due_at = Some(ran_at);
        s.insert_task(&t).unwrap();
        assert_eq!(
            s.list_due_tasks(ran_at).unwrap().len(),
            1,
            "the 03-07 slot is due"
        );

        // What the claim writes back after that run.
        t.next_due_at = crate::kernel::next_due(&t, ran_at);
        s.update_task(&t).unwrap();
        assert_eq!(
            t.next_due_at,
            Some(1_773_037_800_000),
            "2026-03-09 02:30 EDT, the next real 02:30"
        );
        assert_eq!(
            s.list_due_tasks(1_773_037_800_000).unwrap().len(),
            1,
            "the task is still scheduled the day after the gap"
        );
    }

    // ─── runs ─────────────────────────────────────────────────────────────

    fn run_row(task_id: &str, status: RunStatus, started: i64) -> TaskRun {
        TaskRun {
            id: new_run_id(),
            task_id: task_id.into(),
            kind: RunKind::Main,
            origin: RunOrigin::Schedule,
            actor: None,
            due_at: Some(started),
            status,
            thread_id: None,
            session_id: None,
            run_id: None,
            prompt_version: Some(1),
            result_summary: None,
            feedback: None,
            feedback_note: None,
            started_at: Some(started),
            finished_at: None,
            error_message: None,
            session_deleted: false,
            finish_reason: None,
            finish_note: None,
        }
    }

    #[test]
    fn runs_are_listed_newest_first_and_updates_are_lossless() {
        let (_dir, s) = store();
        let t = task("runs");
        s.insert_task(&t).unwrap();
        let older = run_row(&t.id, RunStatus::Completed, 100);
        let newer = run_row(&t.id, RunStatus::Running, 200);
        s.insert_run(&older).unwrap();
        s.insert_run(&newer).unwrap();

        let runs = s.list_runs_for_task(&t.id, 10).unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].id, newer.id, "newest first");
        assert_eq!(s.latest_run_for_task(&t.id).unwrap().unwrap().id, newer.id);
        assert!(s.has_running_run(&t.id).unwrap());
        assert!(s.list_runs_for_task("other", 10).unwrap().is_empty());
        assert!(s.latest_run_for_task("other").unwrap().is_none());

        // Every mutable field survives a full update.
        let mut done = newer.clone();
        done.kind = RunKind::Chain;
        done.origin = RunOrigin::Chain;
        done.actor = Some("task:tsk_up".into());
        done.due_at = None;
        done.status = RunStatus::Failed;
        done.thread_id = Some("thr_1".into());
        done.session_id = Some("sess_1".into());
        done.run_id = Some("run_1".into());
        done.prompt_version = Some(3);
        done.result_summary = Some("summary".into());
        done.feedback = Some("bad".into());
        done.feedback_note = Some("too terse".into());
        done.finished_at = Some(300);
        done.error_message = Some("boom".into());
        s.update_run(&done).unwrap();
        assert_eq!(s.get_run(&newer.id).unwrap().unwrap(), done);
        assert!(!s.has_running_run(&t.id).unwrap());
    }

    /// A run's saved answer is written once and survives every later row write:
    /// clearing the conversation, a feedback verdict, a status change.
    #[test]
    fn a_runs_saved_output_survives_later_row_updates() {
        let (_dir, s) = store();
        let t = task("output");
        s.insert_task(&t).unwrap();
        let mut run = run_row(&t.id, RunStatus::Running, 100);
        run.thread_id = Some("thr_1".into());
        run.session_id = Some("sess_1".into());
        s.insert_run(&run).unwrap();
        assert_eq!(
            s.run_output(&run.id).unwrap(),
            None,
            "a run that has not settled has no saved answer"
        );

        s.set_run_output(&run.id, "the whole answer").unwrap();
        assert_eq!(
            s.run_output(&run.id).unwrap().as_deref(),
            Some("the whole answer")
        );
        // The list queries never carry it.
        assert_eq!(s.list_runs_for_task(&t.id, 10).unwrap().len(), 1);
        assert_eq!(s.get_run(&run.id).unwrap().unwrap().result_summary, None);

        // A full update of the row (what `execute` does at settle time, and what
        // a feedback verdict does later) leaves the saved text alone.
        run.status = RunStatus::Completed;
        run.result_summary = Some("the summary".into());
        run.feedback = Some("good".into());
        s.update_run(&run).unwrap();
        assert_eq!(
            s.run_output(&run.id).unwrap().as_deref(),
            Some("the whole answer")
        );

        // Deleting the conversation forgets the ids and says so, and the answer
        // is still readable afterwards.
        s.mark_run_conversation_deleted(&run.id).unwrap();
        let settled = s.get_run(&run.id).unwrap().unwrap();
        assert!(settled.session_deleted);
        assert_eq!(settled.thread_id, None);
        assert_eq!(settled.session_id, None);
        assert_eq!(
            s.run_output(&run.id).unwrap().as_deref(),
            Some("the whole answer"),
            "the answer outlives the conversation"
        );
    }

    #[test]
    fn interrupted_runs_are_settled_as_failed() {
        let (_dir, s) = store();
        let t = task("crash");
        s.insert_task(&t).unwrap();
        let live = run_row(&t.id, RunStatus::Running, 100);
        let settled = run_row(&t.id, RunStatus::Completed, 50);
        s.insert_run(&live).unwrap();
        s.insert_run(&settled).unwrap();

        assert_eq!(s.mark_interrupted_runs(999).unwrap(), 1);
        let got = s.get_run(&live.id).unwrap().unwrap();
        assert_eq!(got.status, RunStatus::Failed);
        assert_eq!(got.error_message.as_deref(), Some("interrupted"));
        assert_eq!(got.finished_at, Some(999));
        // A settled run is untouched, and a second pass finds nothing.
        assert_eq!(
            s.get_run(&settled.id).unwrap().unwrap().status,
            RunStatus::Completed
        );
        assert_eq!(s.mark_interrupted_runs(1_000).unwrap(), 0);
    }

    // ─── run ownership and liveness ───────────────────────────────────────

    /// Every unsettled run is listed with the host that claimed it, which is
    /// what a tick needs to tell "in flight" from "its process is gone".
    #[test]
    fn running_runs_are_listed_with_the_host_that_claimed_them() {
        let (_dir, s) = store();
        let t = task("owners");
        s.insert_task(&t).unwrap();

        let owned = run_row(&t.id, RunStatus::Running, 100);
        let legacy = run_row(&t.id, RunStatus::Running, 200);
        let settled = run_row(&t.id, RunStatus::Completed, 300);
        s.insert_run_owned(&owned, Some("1234:abc")).unwrap();
        s.insert_run(&legacy).unwrap(); // a row from before owners were recorded
        s.insert_run(&settled).unwrap();

        let mut got = s.running_run_owners().unwrap();
        let mut expected = vec![
            (legacy.id.clone(), None),
            (owned.id.clone(), Some("1234:abc".to_string())),
        ];
        // Run IDs are random: compare both complete mappings in the same order.
        got.sort();
        expected.sort();
        assert_eq!(got, expected, "only unsettled runs, each with its host");
    }

    /// Settling an orphaned run is an audit write, not a cleanup: the row keeps
    /// everything it had and gains its terminal state, its end, and a reason.
    /// A run that settled on its own in the meantime keeps its own outcome.
    #[test]
    fn a_reaped_run_keeps_its_facts_and_only_running_rows_move() {
        let (_dir, s) = store();
        let t = task("reap");
        s.insert_task(&t).unwrap();
        let orphan = run_row(&t.id, RunStatus::Running, 100);
        s.insert_run_owned(&orphan, Some("1234:abc")).unwrap();

        assert!(s
            .reap_running_run(
                &orphan.id,
                2_000,
                "the host that claimed this run is gone",
                crate::types::finish_reason::INTERRUPTED,
                "no live executor owned this run",
            )
            .unwrap());

        let got = s.get_run(&orphan.id).unwrap().unwrap();
        assert_eq!(got.status, RunStatus::Failed);
        assert_eq!(got.finished_at, Some(2_000));
        assert_eq!(
            got.finish_reason.as_deref(),
            Some(crate::types::finish_reason::INTERRUPTED)
        );
        assert_eq!(
            got.error_message.as_deref(),
            Some("the host that claimed this run is gone")
        );
        assert_eq!(
            got.finish_note.as_deref(),
            Some("no live executor owned this run")
        );
        assert_eq!(got.started_at, orphan.started_at, "the start is kept");
        assert_eq!(got.task_id, orphan.task_id);

        // Idempotent: a row that is no longer `running` is not rewritten, so a
        // run that settled in between keeps its real outcome.
        assert!(!s
            .reap_running_run(
                &orphan.id,
                3_000,
                "second sweep",
                crate::types::finish_reason::INTERRUPTED,
                "second sweep",
            )
            .unwrap());
        let after = s.get_run(&orphan.id).unwrap().unwrap();
        assert_eq!(after.finished_at, Some(2_000));
        assert_eq!(
            after.error_message.as_deref(),
            Some("the host that claimed this run is gone")
        );
        assert!(!s.has_running_run(&t.id).unwrap(), "the task is free again");
    }

    /// A database written before runs recorded an owner opens with the column,
    /// and its existing rows read as "no owner" rather than failing.
    #[test]
    fn a_database_that_predates_the_owner_column_gains_it() {
        let dir = TempDir::new().unwrap();
        let t;
        let run;
        {
            let s = Store::open(dir.path()).unwrap();
            t = task("ownerless");
            s.insert_task(&t).unwrap();
            run = run_row(&t.id, RunStatus::Running, 100);
            s.insert_run(&run).unwrap();
            s.conn
                .execute_batch("ALTER TABLE task_runs DROP COLUMN owner")
                .unwrap();
            assert!(!s.has_column("task_runs", "owner").unwrap());
        }

        let reopened = Store::open(dir.path()).unwrap();
        assert!(
            reopened.has_column("task_runs", "owner").unwrap(),
            "opening adds the column rather than failing on the missing one"
        );
        assert_eq!(
            reopened.running_run_owners().unwrap(),
            vec![(run.id.clone(), None)],
            "a row from before the column reads as ownerless, not unreadable"
        );
    }

    // ─── enum decoding ────────────────────────────────────────────────────

    /// Rows written by a newer binary (or by hand) must decode to the safest
    /// default rather than failing the whole read.
    #[test]
    fn unknown_enum_strings_decode_to_defaults() {
        let dir = TempDir::new().unwrap();
        let s = Store::open(dir.path()).unwrap();
        let t = task("legacy");
        s.insert_task(&t).unwrap();
        let raw = Connection::open(store_path(dir.path())).unwrap();
        raw.execute(
            "UPDATE tasks SET session_policy='bogus', trigger_kind='bogus', trigger_json='not json',
                              pending_origin='bogus'
             WHERE id = ?1",
            params![t.id],
        )
        .unwrap();
        let got = s.get_task(&t.id).unwrap().unwrap();
        assert_eq!(got.session_policy, SessionPolicy::New);
        assert_eq!(got.trigger_kind, TriggerKind::Manual);
        assert_eq!(got.trigger_json, serde_json::Value::Null);
        assert!(got.pending_origin.is_none());

        s.insert_run(&run_row(&t.id, RunStatus::Running, 1))
            .unwrap();
        raw.execute(
            "UPDATE task_runs SET kind='bogus', origin='bogus', status='bogus'",
            [],
        )
        .unwrap();
        let run = s.list_runs_for_task(&t.id, 1).unwrap().remove(0);
        assert_eq!(run.kind, RunKind::Main);
        assert_eq!(run.origin, RunOrigin::Schedule);
        assert_eq!(
            run.status,
            RunStatus::Failed,
            "an unreadable status is not running"
        );
        assert_eq!(s.get_run(&run.id).unwrap().unwrap().kind, RunKind::Main);
    }

    /// Every enum value must round-trip through its stored spelling: these are
    /// the strings the desktop, the CLI and the phone all read back.
    #[test]
    fn every_enum_value_round_trips_through_its_stored_spelling() {
        let (_dir, s) = store();
        for (policy, retention) in [
            (SessionPolicy::New, SessionRetention::Keep),
            (SessionPolicy::Existing, SessionRetention::Keep),
            (SessionPolicy::New, SessionRetention::Delete),
        ] {
            let mut t = task(&format!("{policy:?}-{retention:?}"));
            t.session_policy = policy;
            t.session_retention = retention;
            t.trigger_kind = TriggerKind::Manual;
            t.pending_origin = Some(RunOrigin::Chain);
            s.insert_task(&t).unwrap();
            let got = s.get_task(&t.id).unwrap().unwrap();
            assert_eq!(got.session_policy, policy);
            assert_eq!(got.session_retention, retention);
            assert_eq!(got.trigger_kind, TriggerKind::Manual);
            assert_eq!(got.pending_origin, Some(RunOrigin::Chain));
        }

        for kind in [RunKind::Main, RunKind::Manual, RunKind::Chain] {
            for origin in [
                RunOrigin::Schedule,
                RunOrigin::Ui,
                RunOrigin::Cli,
                RunOrigin::Chain,
            ] {
                for status in [
                    RunStatus::Running,
                    RunStatus::Completed,
                    RunStatus::Failed,
                    RunStatus::Skipped,
                ] {
                    let t = task(&format!("runs-{kind:?}-{origin:?}-{status:?}"));
                    s.insert_task(&t).unwrap();
                    let mut run = run_row(&t.id, status, 1);
                    run.kind = kind;
                    run.origin = origin;
                    s.insert_run(&run).unwrap();
                    let got = s.get_run(&run.id).unwrap().unwrap();
                    assert_eq!(got.kind, kind);
                    assert_eq!(got.origin, origin);
                    assert_eq!(got.status, status);
                }
            }
        }
    }
}
