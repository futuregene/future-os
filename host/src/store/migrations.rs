//! Admission, independent upgrade snapshots and the versioned schema contract.//! The historical migration chain keeps its released identities and transactions.
use std::{collections::HashSet, path::PathBuf};

use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

use super::util::{create_id, now_millis};
use crate::Error;

const CONTRACT_SQL: &str = include_str!("app_schema_contract.sql");

const STEPS: &[(i64, &str)] = &[
    (1, CONTRACT_SQL),
    (2, include_str!("thread_sources.sql")),
    (3, include_str!("delete_sources.sql")),
    (4, include_str!("retire_reference_caches.sql")),
    (5, include_str!("workspace_archive.sql")),
    (6, include_str!("review_snapshot_ignored_paths.sql")),
    (7, include_str!("runs_offers_choice.sql")),
    (8, include_str!("run_log_cleanup.sql")),
    (9, include_str!("thread_restore_activity.sql")),
    (10, include_str!("thread_app_id.sql")),
];

/// Contract steps that add exactly one column. A fresh database already has
/// every `schema::SCHEMA` column, and a database written by a build that
/// shipped the column before its contract step has it too, so the step runs
/// only when the column is missing — under the same transactional, checksummed
/// record either way.
const ADDITIVE_COLUMN_STEPS: &[(i64, &str, &str)] = &[
    (5, "workspaces", "archived_at"),
    (6, "review_snapshots", "ignored_paths"),
    (7, "runs", "offers_choice"),
    (8, "runs", "logs_purged_at"),
    (9, "threads", "restored_at"),
    (10, "threads", "app_id"),
];

fn checksum(version: i64) -> String {
    let sql = STEPS
        .iter()
        .find(|step| step.0 == version)
        .expect("admitted contract version")
        .1;
    format!("{:x}", Sha256::digest(sql))
}

/// Contract 7–9 were renumbered mid-flight: an unreleased build recorded the
/// archive-cleanup steps as 7/8 and the run's choice mark as 9, and once that
/// build wrote a database, the ledger said so while `main` numbered the same
/// three steps differently (choice mark 7, cleanup 8, restore 9). The columns
/// are identical, only the labels differ, so a database carrying the interim
/// ordering is adopted instead of being refused: the ledger is rewritten to the
/// current numbering once the columns those steps add are all present. Without
/// this, a single developer build would leave a database no later build opens.
const INTERIM_CONTRACT_7: &str = "d0da5a5cd23dc37af80dbdf8f7ef54ae1db3261df3ffdf43ecd445a6439e6f90";
const INTERIM_CONTRACT_8: &str = "c2f127262f6ef1ebb5a17348389e7eb31fe69bb87fb18b53e855881c1dfedf9c";
const INTERIM_CONTRACT_9: &str = "079f26aed8b786033d678310f792b66ce194cc946c58f358e6c45fdfbdee34ec";

/// Columns the interim ordering's three steps added, and therefore the proof
/// that the interim ledger describes a database that does hold them.
const INTERIM_CONTRACT_COLUMNS: &[(&str, &str)] = &[
    ("runs", "logs_purged_at"),
    ("threads", "restored_at"),
    ("runs", "offers_choice"),
];

/// Rewrite an interim ledger to the current numbering. Returns whether it did.
/// Refuses when the database lacks a column the interim steps added: that is a
/// database we cannot vouch for, and guessing would make it look migrated.
fn adopt_interim_contract(conn: &Connection) -> Result<bool, Error> {
    if conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))? < 9 {
        return Ok(false);
    }
    let stored: Vec<String> = conn
        .prepare("SELECT checksum FROM app_schema_migrations WHERE version BETWEEN 7 AND 9 ORDER BY version")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if stored
        != [
            INTERIM_CONTRACT_7.to_string(),
            INTERIM_CONTRACT_8.to_string(),
            INTERIM_CONTRACT_9.to_string(),
        ]
    {
        return Ok(false);
    }
    for (table, column) in INTERIM_CONTRACT_COLUMNS {
        if !column_names(conn, table)?.contains(*column) {
            return Err(format!(
                "Desktop database records the retired migration ordering but is missing {table}.{column}; preserve it for recovery."
            )
            .into());
        }
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    for step in 7..=9 {
        tx.execute(
            "UPDATE app_schema_migrations SET checksum=?2 WHERE version=?1",
            params![step, checksum(step)],
        )?;
    }
    tx.commit()?;
    tracing::info!(
        event = "database_adopted_interim_contract",
        database = "app"
    );
    Ok(true)
}

/// Runs before WAL configuration or any schema write, including on pooled opens.
pub(super) fn admit(conn: &Connection) -> Result<i64, Error> {
    future_app_settings::validate_database_header(conn)?;
    let version = conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?;
    if version != 0 {
        // A database written by the interim ordering is valid data under a
        // retired label; adopt it before the ledger check would refuse it.
        adopt_interim_contract(conn)?;
        let ledger: (i64, i64, i64) = conn.query_row(
            "SELECT count(*),min(version),max(version) FROM app_schema_migrations",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        if ledger != (version, 1, version) {
            return Err("Desktop database version header disagrees with its migration ledger; preserve it for recovery.".into());
        }
        for applied in 1..=version {
            let stored: Option<String> = conn
                .query_row(
                    "SELECT checksum FROM app_schema_migrations WHERE version=?1",
                    [applied],
                    |row| row.get(0),
                )
                .optional()?;
            if stored.as_deref() != Some(checksum(applied).as_str()) {
                return Err("Desktop database migration contract is missing or changed; preserve this database and restore a matching backup.".into());
            }
        }
        let identity: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM app_database_identity WHERE id='main' AND database_id!='' AND restore_generation!='')", [], |row| row.get(0))?;
        if !identity {
            return Err(
                "Desktop database identity is missing; preserve this database for recovery.".into(),
            );
        }
        let tables = table_names(conn)?;
        if ["messages", "run_events", "tool_calls", "tool_outputs"]
            .iter()
            .any(|table| tables.contains(*table))
        {
            return Err("Legacy GUI history appeared after upgrade; preserve both sources and restore a consistent backup.".into());
        }
        return Ok(version);
    }
    let tables = table_names(conn)?;
    if tables.contains("app_schema_migrations") {
        let highest: Option<i64> = conn.query_row(
            "SELECT max(version) FROM app_schema_migrations",
            [],
            |row| row.get(0),
        )?;
        if highest.is_some() {
            return Err("Desktop database version header disagrees with its migration ledger; preserve it for recovery.".into());
        }
    }
    if tables.is_empty() {
        return Ok(0);
    }
    // The CLI can create settings/workspaces before Desktop has ever run.
    // Recognize those partial installs, plus the oldest supported Desktop cores.
    for (table, columns) in [
        ("app_settings", &["key", "value", "updated_at"][..]),
        (
            "workspaces",
            &["id", "name", "kind", "path", "created_at", "updated_at"][..],
        ),
        (
            "threads",
            &[
                "id",
                "workspace_id",
                "mode",
                "title",
                "created_at",
                "updated_at",
            ][..],
        ),
    ] {
        if tables.contains(table) {
            let actual = column_names(conn, table)?;
            if columns.iter().any(|column| !actual.contains(*column)) {
                return Err(format!(
                    "Unrecognized Desktop database layout in {table}; no migration was started."
                )
                .into());
            }
        }
    }
    if !tables.contains("workspaces") && !tables.contains("app_settings") {
        return Err("Unrecognized Desktop database; no migration was started.".into());
    }
    Ok(0)
}

pub(super) fn initialize(conn: &Connection) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let version = admit(conn).inspect_err(|error| {
        tracing::error!(event = "database_admission_failed", database = "app", %error);
    })?;
    tracing::debug!(
        event = "database_header_read",
        database = "app",
        schema_version = version,
        target_version = future_app_settings::APP_DB_SCHEMA_VERSION
    );
    if version == future_app_settings::APP_DB_SCHEMA_VERSION {
        validate_core(conn)?;
        // Optional metadata can retry independently without replaying old cleanup.
        super::db::apply_versioned_migrations(conn).unwrap_or_else(|error| {
            tracing::warn!(event = "database_optional_metadata_failed", database = "app", %error);
        });
        return Ok(());
    }
    tracing::info!(
        event = "database_upgrade_started",
        database = "app",
        from_version = version,
        to_version = future_app_settings::APP_DB_SCHEMA_VERSION
    );
    let backup = snapshot_before_upgrade(conn).inspect_err(|error| {
        tracing::error!(event = "database_upgrade_backup_failed", database = "app", from_version = version, %error);
    })?;
    let result = (|| {
        if version == 0 {
            super::db::apply_schema(conn)?;
        }
        for (step, sql) in STEPS.iter().filter(|step| step.0 > version) {
            let step_started = std::time::Instant::now();
            tracing::debug!(
                event = "database_migration_step_started",
                database = "app",
                schema_version = step
            );
            let tx = rusqlite::Transaction::new_unchecked(
                conn,
                rusqlite::TransactionBehavior::Immediate,
            )?;
            // A fresh database already has every `SCHEMA` column, and a
            // database written by a build that shipped a column before its
            // contract step has it too (nightly 109's version-4 contract, for
            // instance, lacks `workspaces.archived_at` while nightly 110 has
            // it). Adopt either layout under the same transactional,
            // checksummed migration.
            let column_present = match ADDITIVE_COLUMN_STEPS
                .iter()
                .find(|(additive_step, ..)| additive_step == step)
            {
                Some((_, table, column)) => column_names(&tx, table)?.contains(*column),
                None => false,
            };
            if !column_present {
                tx.execute_batch(sql)?;
            }
            if *step == 1 {
                tx.execute("INSERT INTO app_database_identity(id,database_id,restore_generation) VALUES ('main',?1,?2)",params![create_id("database"),create_id("restore")])?;
            }
            if *step == future_app_settings::APP_DB_SCHEMA_VERSION {
                validate_core(&tx)?;
            }
            tx.execute(
                "INSERT INTO app_schema_migrations(version,checksum,applied_at) VALUES (?1,?2,?3)",
                params![step, checksum(*step), now_millis()],
            )?;
            tx.pragma_update(
                None,
                "application_id",
                future_app_settings::APP_DB_APPLICATION_ID,
            )?;
            tx.pragma_update(None, "user_version", step)?;
            tx.commit()?;
            tracing::info!(
                event = "database_migration_step_committed",
                database = "app",
                schema_version = step,
                elapsed_ms = step_started.elapsed().as_millis() as u64
            );
        }
        tracing::info!(
            event = "database_upgrade_completed",
            database = "app",
            from_version = version,
            to_version = future_app_settings::APP_DB_SCHEMA_VERSION,
            elapsed_ms = started.elapsed().as_millis() as u64
        );
        Ok(())
    })();
    result.map_err(|error: Error| {
        tracing::error!(event = "database_upgrade_failed", database = "app", from_version = version,
            to_version = future_app_settings::APP_DB_SCHEMA_VERSION,
            snapshot = ?backup, elapsed_ms = started.elapsed().as_millis() as u64, %error);
        match backup {
            Some(path) => format!("Desktop database upgrade failed: {error}. Pre-upgrade snapshot: {}. Keep both databases; restart to retry the remaining migration steps.",path.display()).into(),
            None => error,
        }
    })
}

fn table_names(conn: &Connection) -> rusqlite::Result<HashSet<String>> {
    conn.prepare("SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'")?
        .query_map([], |row| row.get(0))?
        .collect()
}

fn column_names(conn: &Connection, table: &str) -> rusqlite::Result<HashSet<String>> {
    conn.prepare("SELECT name FROM pragma_table_info(?1)")?
        .query_map([table], |row| row.get(0))?
        .collect()
}

/// Validate required structure, never interpret a missing source table as empty.
/// Row-level orphans are left addressable for explicit cancellation and recovery.
fn validate_core(conn: &Connection) -> Result<(), Error> {
    let fresh = Connection::open_in_memory()?;
    fresh.execute_batch(super::schema::SCHEMA)?;
    let actual_tables = table_names(conn)?;
    for table in table_names(&fresh)? {
        let actual = column_names(conn, &table)?;
        for column in column_names(&fresh, &table)? {
            if table == "runs" && column == "archived_at" {
                continue;
            }
            if !actual.contains(&column) {
                return Err(format!("Desktop database is incomplete: required {table}.{column} is missing. Preserve this database for recovery.").into());
            }
        }
        let mut statement = conn.prepare("SELECT \"table\" FROM pragma_foreign_key_list(?1)")?;
        let targets = statement
            .query_map([&table], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for target in targets {
            if !actual_tables.contains(&target) {
                return Err(format!(
                    "Desktop database has a missing foreign-key target: {table} -> {target}."
                )
                .into());
            }
        }
    }
    let unique: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_index_list('threads') WHERE name='idx_threads_agent_session_unique' AND \"unique\"=1)", [], |row| row.get(0))?;
    let sql: Option<String> = conn.query_row("SELECT sql FROM sqlite_schema WHERE type='index' AND name='idx_threads_agent_session_unique'", [], |row| row.get(0)).optional()?;
    let normalized = |sql: &str| {
        sql.split_whitespace()
            .collect::<String>()
            .to_lowercase()
            .replace("ifnotexists", "")
    };
    if !unique
        || sql.as_deref().map(normalized)
            != Some(normalized(super::schema::UNIQUE_AGENT_SESSION_INDEX))
    {
        return Err(
            "Desktop database is missing its valid unique conversation binding index.".into(),
        );
    }
    Ok(())
}

/// VACUUM INTO creates a coherent SQLite snapshot, including committed WAL data.
/// Never copy just app.db or overwrite a previous snapshot on an upgrade retry.
fn snapshot_before_upgrade(conn: &Connection) -> Result<Option<PathBuf>, Error> {
    if table_names(conn)?.is_empty() {
        return Ok(None);
    }
    let Some(source) = conn.path().filter(|path| !path.is_empty()) else {
        return Ok(None);
    };
    let directory = std::path::Path::new(source)
        .parent()
        .ok_or("Desktop database has no parent directory")?
        .join("backups");
    let path = future_agent::session::create_database_snapshot(conn, &directory, "app-before-schema-upgrade")
        .map_err(|error| Error::from(format!("Cannot create a verified Desktop pre-upgrade snapshot: {error}; migration was not started.")))?;
    tracing::info!(event = "database_upgrade_snapshot_preserved", database = "app", path = %path.display());
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Reconstruct both released contract-4 layouts: nightly 109 lacks the
    /// archive column, while nightly 110's fresh databases already have it.
    fn workspace_archive_contract_four(conn: &Connection, has_archive_column: bool) {
        legacy(conn);
        initialize(conn).unwrap();
        conn.execute_batch(
            "DELETE FROM app_schema_migrations WHERE version>=5; PRAGMA user_version=4;",
        )
        .unwrap();
        if has_archive_column {
            conn.execute("UPDATE workspaces SET archived_at=123 WHERE id='w'", [])
                .unwrap();
        } else {
            conn.execute_batch("ALTER TABLE workspaces DROP COLUMN archived_at")
                .unwrap();
        }
        assert_eq!(admit(conn).unwrap(), 4);
    }

    #[test]
    fn both_contract_four_archive_layouts_upgrade_without_losing_data() {
        for has_archive_column in [false, true] {
            let conn = Connection::open_in_memory().unwrap();
            workspace_archive_contract_four(&conn, has_archive_column);
            if !has_archive_column {
                let error = validate_core(&conn).unwrap_err().to_string();
                assert!(
                    error.contains("workspaces.archived_at is missing"),
                    "{error}"
                );
            }
            let identity: (String, String) = conn
                .query_row(
                    "SELECT database_id,restore_generation FROM app_database_identity",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            // A current open must not replay the new ALTER or change existing
            // archive state, history, identity, or released contract checksums.
            initialize(&conn).unwrap();
            initialize(&conn).unwrap();
            validate_core(&conn).unwrap();
            assert_eq!(
                admit(&conn).unwrap(),
                future_app_settings::APP_DB_SCHEMA_VERSION
            );
            assert_eq!(
                conn.query_row(
                    "SELECT archived_at FROM workspaces WHERE id='w'",
                    [],
                    |row| { row.get::<_, Option<i64>>(0) }
                )
                .unwrap(),
                has_archive_column.then_some(123)
            );
            assert_eq!(
                conn.query_row("SELECT title FROM threads WHERE id='t'", [], |row| {
                    row.get::<_, String>(0)
                })
                .unwrap(),
                "History"
            );
            assert_eq!(
                conn.query_row(
                    "SELECT content FROM legacy_messages WHERE id='u'",
                    [],
                    |row| { row.get::<_, String>(0) }
                )
                .unwrap(),
                "保留历史"
            );
            assert_eq!(
                conn.query_row(
                    "SELECT database_id,restore_generation FROM app_database_identity",
                    [],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )
                .unwrap(),
                identity
            );
        }
    }

    #[test]
    fn workspace_archive_upgrade_rolls_back_and_retries_with_its_ledger() {
        let conn = Connection::open_in_memory().unwrap();
        workspace_archive_contract_four(&conn, false);
        conn.execute_batch(
            "CREATE TRIGGER refuse_v5 BEFORE INSERT ON app_schema_migrations
             WHEN NEW.version=5 BEGIN SELECT RAISE(ABORT,'injected'); END;",
        )
        .unwrap();
        assert!(initialize(&conn).is_err());
        assert_eq!(admit(&conn).unwrap(), 4);
        assert!(!column_names(&conn, "workspaces")
            .unwrap()
            .contains("archived_at"));
        assert_eq!(
            conn.query_row(
                "SELECT content FROM legacy_messages WHERE id='u'",
                [],
                |row| { row.get::<_, String>(0) }
            )
            .unwrap(),
            "保留历史"
        );
        conn.execute_batch("DROP TRIGGER refuse_v5").unwrap();
        initialize(&conn).unwrap();
        assert_eq!(
            admit(&conn).unwrap(),
            future_app_settings::APP_DB_SCHEMA_VERSION
        );
        validate_core(&conn).unwrap();
    }

    /// The released contract-5 layout: snapshots count the paths their
    /// Workspace's ignore rules kept out (`ignored_count`) but cannot say which
    /// ones — the column arrived after the contract shipped. Nightly builds in
    /// between wrote both layouts, so a current open must adopt either.
    fn contract_five_without_snapshot_ignored_paths(conn: &Connection) {
        legacy(conn);
        initialize(conn).unwrap();
        conn.execute_batch(
            "INSERT INTO runs(id,thread_id,status,created_at,updated_at) VALUES('run','t','completed',1,1);
             INSERT INTO review_snapshots(id,workspace_id,thread_id,run_id,phase,status,file_count,total_bytes,ignored_count,ignored_paths,created_at)
                 VALUES('snapshot','w','t','run','before','complete',3,100,1,'[{\"path\":\"bugfind/h1.md\"}]',7);
             DELETE FROM app_schema_migrations WHERE version>=6; PRAGMA user_version=5;
             ALTER TABLE review_snapshots DROP COLUMN ignored_paths;",
        )
        .unwrap();
        assert_eq!(admit(conn).unwrap(), 5);
    }

    #[test]
    fn contract_five_upgrade_adds_the_snapshot_ignore_record() {
        for wrote_the_column_early in [false, true] {
            let conn = Connection::open_in_memory().unwrap();
            contract_five_without_snapshot_ignored_paths(&conn);
            if wrote_the_column_early {
                // A nightly build that shipped the column before its contract:
                // the step records itself without replaying the ALTER, and the
                // values it already wrote survive.
                conn.execute_batch(
                    "ALTER TABLE review_snapshots ADD COLUMN ignored_paths TEXT;
                     UPDATE review_snapshots SET ignored_paths='kept' WHERE id='snapshot';",
                )
                .unwrap();
                validate_core(&conn).unwrap();
            } else {
                let error = validate_core(&conn).unwrap_err().to_string();
                assert!(
                    error.contains("review_snapshots.ignored_paths is missing"),
                    "{error}"
                );
            }
            initialize(&conn).unwrap();
            initialize(&conn).unwrap();
            validate_core(&conn).unwrap();
            assert_eq!(
                admit(&conn).unwrap(),
                future_app_settings::APP_DB_SCHEMA_VERSION
            );
            // The snapshot written before the column existed keeps its counts;
            // only the paths it could not name yet are NULL.
            let row: (i64, i64, Option<String>) = conn
                .query_row(
                    "SELECT ignored_count,total_bytes,ignored_paths FROM review_snapshots WHERE id='snapshot'",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .unwrap();
            assert_eq!(row, (1, 100, wrote_the_column_early.then(|| "kept".into())));
            assert_eq!(
                conn.query_row(
                    "SELECT content FROM legacy_messages WHERE id='u'",
                    [],
                    |row| { row.get::<_, String>(0) }
                )
                .unwrap(),
                "保留历史"
            );
        }
    }

    #[test]
    fn contract_six_upgrade_rolls_back_and_retries_with_its_ledger() {
        let conn = Connection::open_in_memory().unwrap();
        contract_five_without_snapshot_ignored_paths(&conn);
        conn.execute_batch(
            "CREATE TRIGGER refuse_v6 BEFORE INSERT ON app_schema_migrations
             WHEN NEW.version=6 BEGIN SELECT RAISE(ABORT,'injected'); END;",
        )
        .unwrap();
        assert!(initialize(&conn).is_err());
        assert_eq!(admit(&conn).unwrap(), 5);
        assert!(!column_names(&conn, "review_snapshots")
            .unwrap()
            .contains("ignored_paths"));
        assert_eq!(
            conn.query_row(
                "SELECT ignored_count FROM review_snapshots WHERE id='snapshot'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        conn.execute_batch("DROP TRIGGER refuse_v6").unwrap();
        initialize(&conn).unwrap();
        assert!(column_names(&conn, "review_snapshots")
            .unwrap()
            .contains("ignored_paths"));
        assert_eq!(
            admit(&conn).unwrap(),
            future_app_settings::APP_DB_SCHEMA_VERSION
        );
        validate_core(&conn).unwrap();
    }

    /// The released contract-6 layout: a run cannot say whether its reply closed
    /// with a choice card, because the column reached `SCHEMA` without a contract
    /// of its own. Every database written before that contract — the released 6
    /// and every developer's desktop — is at version 6 without it, while a fresh
    /// install already has it, so a current open must adopt either layout.
    fn contract_six_without_run_offers_choice(conn: &Connection) {
        legacy(conn);
        initialize(conn).unwrap();
        conn.execute_batch(
            "INSERT INTO runs(id,thread_id,status,offers_choice,created_at,updated_at)
                 VALUES('run','t','completed',1,1,1);
             DELETE FROM app_schema_migrations WHERE version>=7; PRAGMA user_version=6;
             ALTER TABLE runs DROP COLUMN offers_choice;",
        )
        .unwrap();
        assert_eq!(admit(conn).unwrap(), 6);
    }

    #[test]
    fn contract_six_upgrade_adds_the_run_choice_mark() {
        for wrote_the_column_early in [false, true] {
            let conn = Connection::open_in_memory().unwrap();
            contract_six_without_run_offers_choice(&conn);
            if wrote_the_column_early {
                // A build that shipped the column before its contract: the step
                // records itself without replaying the ALTER, and the marks it
                // already wrote survive.
                conn.execute_batch(
                    "ALTER TABLE runs ADD COLUMN offers_choice INTEGER NOT NULL DEFAULT 0;
                     UPDATE runs SET offers_choice=1 WHERE id='run';",
                )
                .unwrap();
                validate_core(&conn).unwrap();
            } else {
                // The reported failure: startup validated the contract before any
                // migration could add the column, so the desktop refused to open.
                let error = validate_core(&conn).unwrap_err().to_string();
                assert!(error.contains("runs.offers_choice is missing"), "{error}");
            }
            initialize(&conn).unwrap();
            initialize(&conn).unwrap();
            validate_core(&conn).unwrap();
            assert_eq!(
                admit(&conn).unwrap(),
                future_app_settings::APP_DB_SCHEMA_VERSION
            );
            // The run written before the column existed keeps its row, and the
            // mark defaults to "no choice offered" rather than NULL.
            assert_eq!(
                conn.query_row("SELECT offers_choice FROM runs WHERE id='run'", [], |row| {
                    row.get::<_, i64>(0)
                })
                .unwrap(),
                i64::from(wrote_the_column_early)
            );
            assert_eq!(
                conn.query_row(
                    "SELECT content FROM legacy_messages WHERE id='u'",
                    [],
                    |row| { row.get::<_, String>(0) }
                )
                .unwrap(),
                "保留历史"
            );
        }
    }

    #[test]
    fn contract_seven_upgrade_rolls_back_and_retries_with_its_ledger() {
        let conn = Connection::open_in_memory().unwrap();
        contract_six_without_run_offers_choice(&conn);
        conn.execute_batch(
            "CREATE TRIGGER refuse_v7 BEFORE INSERT ON app_schema_migrations
             WHEN NEW.version=7 BEGIN SELECT RAISE(ABORT,'injected'); END;",
        )
        .unwrap();
        assert!(initialize(&conn).is_err());
        assert_eq!(admit(&conn).unwrap(), 6);
        assert!(!column_names(&conn, "runs")
            .unwrap()
            .contains("offers_choice"));
        assert_eq!(
            conn.query_row("SELECT status FROM runs WHERE id='run'", [], |row| {
                row.get::<_, String>(0)
            })
            .unwrap(),
            "completed"
        );
        conn.execute_batch("DROP TRIGGER refuse_v7").unwrap();
        initialize(&conn).unwrap();
        assert!(column_names(&conn, "runs")
            .unwrap()
            .contains("offers_choice"));
        assert_eq!(
            admit(&conn).unwrap(),
            future_app_settings::APP_DB_SCHEMA_VERSION
        );
        validate_core(&conn).unwrap();
    }

    #[test]
    fn reference_cache_retirement_is_atomic_retryable_and_preserves_live_history() {
        let conn = Connection::open_in_memory().unwrap();
        legacy(&conn);
        initialize(&conn).unwrap();
        // Reinstall the exact retired DDL to reconstruct the contract-3 boundary.
        conn.execute_batch(include_str!("fixtures/retired-reference-tables.sql"))
            .unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;
            INSERT INTO workspace_files VALUES('file','w','/file','file',NULL,1,1,1,1);
            INSERT INTO reference_targets VALUES('target','artifact','artifact','workspace','w','Cached',NULL,NULL,1,1);
            INSERT INTO object_references VALUES('reference','message','u','target',1);
            INSERT INTO runs(id,thread_id,status,created_at,updated_at) VALUES('run','t','completed',1,1);
            INSERT INTO review_snapshots(id,workspace_id,thread_id,run_id,phase,status,created_at) VALUES('snapshot','w','t','run','before','complete',1);
            INSERT INTO artifacts(id,workspace_id,thread_id,title,artifact_type,content,created_at,updated_at) VALUES('artifact','w','t','Keep','markdown','original artifact',1,1);
            DELETE FROM app_schema_migrations WHERE version>=4; PRAGMA user_version=3;
            CREATE TRIGGER refuse_v4 BEFORE INSERT ON app_schema_migrations WHEN NEW.version=4 BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
        let identity: String = conn
            .query_row("SELECT database_id FROM app_database_identity", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(initialize(&conn).is_err());
        assert_eq!(admit(&conn).unwrap(), 3);
        for table in ["workspace_files", "reference_targets", "object_references"] {
            assert_eq!(
                conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                1
            );
        }
        assert!(conn
            .prepare("SELECT 1 FROM sqlite_schema WHERE name='idx_review_snapshots_run'")
            .unwrap()
            .exists([])
            .unwrap());
        conn.execute_batch("DROP TRIGGER refuse_v4").unwrap();
        initialize(&conn).unwrap();
        initialize(&conn).unwrap();
        assert_eq!(
            admit(&conn).unwrap(),
            future_app_settings::APP_DB_SCHEMA_VERSION
        );
        for table in ["workspace_files", "reference_targets", "object_references"] {
            assert!(!table_names(&conn).unwrap().contains(table));
        }
        for (sql, expected) in [
            (
                "SELECT content FROM legacy_messages WHERE id='u'",
                "保留历史",
            ),
            (
                "SELECT content FROM artifacts WHERE id='artifact'",
                "original artifact",
            ),
            ("SELECT status FROM runs WHERE id='run'", "completed"),
            (
                "SELECT status FROM review_snapshots WHERE id='snapshot'",
                "complete",
            ),
        ] {
            assert_eq!(
                conn.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap(),
                expected
            );
        }
        assert_eq!(
            conn.query_row("SELECT database_id FROM app_database_identity", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
            identity
        );
        assert!(!conn
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .exists([])
            .unwrap());
        let plan: String = conn.query_row(
            "EXPLAIN QUERY PLAN SELECT id FROM review_snapshots WHERE run_id='run' AND phase='before'", [], |r| r.get(3),
        ).unwrap();
        assert!(
            plan.contains("sqlite_autoindex_review_snapshots_"),
            "{plan}"
        );
        assert!(!conn
            .prepare("SELECT 1 FROM sqlite_schema WHERE name='idx_review_snapshots_run'")
            .unwrap()
            .exists([])
            .unwrap());
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM app_schema_migrations WHERE version=4",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
    }

    #[test]
    fn fresh_schema_has_no_retired_caches_and_current_open_does_not_replay_retirement() {
        let conn = Connection::open_in_memory().unwrap();
        initialize(&conn).unwrap();
        for table in ["workspace_files", "reference_targets", "object_references"] {
            assert!(!table_names(&conn).unwrap().contains(table));
        }
        // A later restore must not make every pooled open repeat destructive SQL.
        conn.execute_batch("CREATE TABLE workspace_files(restored TEXT); INSERT INTO workspace_files VALUES('keep');").unwrap();
        initialize(&conn).unwrap();
        assert_eq!(
            conn.query_row("SELECT restored FROM workspace_files", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "keep"
        );
    }

    #[test]
    fn version_two_qualifies_only_proven_deletion_sources() {
        let conn = Connection::open_in_memory().unwrap();
        legacy(&conn);
        initialize(&conn).unwrap();
        conn.execute_batch("UPDATE threads SET agent_session_id='session' WHERE id='t';
            INSERT INTO thread_sources VALUES('t','session','original-agent','generation');
            INSERT INTO agent_delete_outbox(session_id,requested_at) VALUES('session',1),('unknown',2);
            DROP TABLE agent_delete_sources;
            DELETE FROM app_schema_migrations WHERE version>=3; PRAGMA user_version=2;
            CREATE TRIGGER refuse_v3 BEFORE INSERT ON app_schema_migrations WHEN NEW.version=3 BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
        assert!(initialize(&conn).is_err());
        assert_eq!(admit(&conn).unwrap(), 2);
        assert!(!table_names(&conn).unwrap().contains("agent_delete_sources"));
        conn.execute_batch("DROP TRIGGER refuse_v3").unwrap();
        initialize(&conn).unwrap();
        let rows: Vec<(String, String)> = conn
            .prepare("SELECT session_id,database_id FROM agent_delete_sources")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(rows, vec![("session".into(), "original-agent".into())]);
        let archive: String = conn
            .query_row(
                "SELECT content FROM legacy_messages WHERE id='u'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(archive, "保留历史");
        assert_eq!(
            admit(&conn).unwrap(),
            future_app_settings::APP_DB_SCHEMA_VERSION
        );
    }

    #[test]
    fn version_one_upgrades_in_order_and_preserves_database_identity() {
        let conn = Connection::open_in_memory().unwrap();
        initialize(&conn).unwrap();
        let identity: String = conn
            .query_row("SELECT database_id FROM app_database_identity", [], |row| {
                row.get(0)
            })
            .unwrap();
        conn.execute_batch("DROP TABLE agent_delete_sources; DROP TABLE thread_sources; DELETE FROM app_schema_migrations WHERE version>=2; PRAGMA user_version=1;
            CREATE TRIGGER refuse_v2 BEFORE INSERT ON app_schema_migrations WHEN NEW.version=2 BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
        assert!(initialize(&conn).is_err());
        assert_eq!(admit(&conn).unwrap(), 1);
        assert!(!table_names(&conn).unwrap().contains("thread_sources"));
        conn.execute_batch("DROP TRIGGER refuse_v2").unwrap();
        initialize(&conn).unwrap();
        let after: String = conn
            .query_row("SELECT database_id FROM app_database_identity", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(identity, after);
        assert_eq!(
            admit(&conn).unwrap(),
            future_app_settings::APP_DB_SCHEMA_VERSION
        );
    }

    fn legacy(conn: &Connection) {
        conn.execute_batch(include_str!("fixtures/pre-agent.sql"))
            .unwrap();
        conn.execute_batch("INSERT INTO workspaces(id,name,kind,path,created_at,updated_at) VALUES('w','W','user','.',1,1);
            INSERT INTO threads(id,workspace_id,mode,title,created_at,updated_at) VALUES('t','w','chat','History',1,1);
            INSERT INTO messages(id,thread_id,role,content,created_at,updated_at) VALUES('u','t','user','保留历史',1,1);").unwrap();
    }

    #[test]
    fn fresh_and_released_layouts_converge_without_replaying_cleanup() {
        for fixture in [
            None,
            Some(include_str!("fixtures/v1.2.1.sql")),
            Some(include_str!("fixtures/pre-agent.sql")),
        ] {
            let conn = Connection::open_in_memory().unwrap();
            if let Some(fixture) = fixture {
                conn.execute_batch(fixture).unwrap();
            }
            initialize(&conn).unwrap();
            let identity: String = conn
                .query_row("SELECT database_id FROM app_database_identity", [], |row| {
                    row.get(0)
                })
                .unwrap();
            initialize(&conn).unwrap();
            validate_core(&conn).unwrap();
            assert_eq!(
                admit(&conn).unwrap(),
                future_app_settings::APP_DB_SCHEMA_VERSION
            );
            let after: String = conn
                .query_row("SELECT database_id FROM app_database_identity", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(identity, after);
            let markers: i64 = conn
                .query_row("SELECT count(*) FROM app_schema_migrations", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(markers, future_app_settings::APP_DB_SCHEMA_VERSION);
        }
    }

    #[test]
    fn unsupported_databases_are_rejected_before_any_schema_write() {
        for sql in [
            "CREATE TABLE foreign_data(value TEXT); INSERT INTO foreign_data VALUES('keep');",
            "PRAGMA application_id=123;",
            "PRAGMA application_id=1179992400; PRAGMA user_version=99;",
            "CREATE TABLE workspaces(id TEXT);",
        ] {
            let conn = Connection::open_in_memory().unwrap();
            conn.execute_batch(sql).unwrap();
            let before = table_names(&conn).unwrap();
            assert!(initialize(&conn).is_err(), "{sql}");
            assert_eq!(table_names(&conn).unwrap(), before);
        }
    }

    #[test]
    fn cli_bootstrap_is_a_supported_legacy_layout() {
        let conn = Connection::open_in_memory().unwrap();
        future_app_settings::ensure_table(&conn).unwrap();
        future_app_workspaces::ensure_table(&conn).unwrap();
        initialize(&conn).unwrap();
        validate_core(&conn).unwrap();
    }

    #[test]
    fn wal_snapshot_contains_original_history_and_is_not_repeated_after_success() {
        let dir = tempfile::tempdir().unwrap();
        let conn = Connection::open(dir.path().join("app.db")).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        legacy(&conn);
        initialize(&conn).unwrap();
        initialize(&conn).unwrap();
        let files = fs::read_dir(dir.path().join("backups"))
            .unwrap()
            .map(|file| file.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(files.len(), 1);
        let backup =
            Connection::open_with_flags(&files[0], rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        let body: String = backup
            .query_row("SELECT content FROM messages WHERE id='u'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(body, "保留历史");
        let archived: String = conn
            .query_row(
                "SELECT content FROM legacy_messages WHERE id='u'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(archived, body);
        assert_eq!(
            backup
                .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn backup_failure_prevents_migration() {
        let dir = tempfile::tempdir().unwrap();
        let conn = Connection::open(dir.path().join("app.db")).unwrap();
        legacy(&conn);
        fs::write(dir.path().join("backups"), b"blocked").unwrap();
        assert!(initialize(&conn).is_err());
        assert!(table_names(&conn).unwrap().contains("messages"));
        assert!(!table_names(&conn).unwrap().contains("legacy_messages"));
        assert_eq!(
            conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn failed_contract_commit_is_retryable_without_losing_archives() {
        let conn = Connection::open_in_memory().unwrap();
        legacy(&conn);
        conn.execute_batch(CONTRACT_SQL).unwrap();
        conn.execute_batch("CREATE TRIGGER refuse_contract BEFORE INSERT ON app_schema_migrations BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
        assert!(initialize(&conn).is_err());
        assert_eq!(
            conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
                .unwrap(),
            0
        );
        let body: String = conn
            .query_row(
                "SELECT content FROM legacy_messages WHERE id='u'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(body, "保留历史");
        conn.execute_batch("DROP TRIGGER refuse_contract").unwrap();
        initialize(&conn).unwrap();
        assert_eq!(
            admit(&conn).unwrap(),
            future_app_settings::APP_DB_SCHEMA_VERSION
        );
    }

    #[test]
    fn contract_seven_upgrade_adds_archive_cleanup_columns_in_order() {
        let conn = Connection::open_in_memory().unwrap();
        legacy(&conn);
        initialize(&conn).unwrap();
        // A database written by the build that shipped only the run's choice
        // mark: version 7, with neither archive-cleanup column yet.
        conn.execute_batch(
            "DELETE FROM app_schema_migrations WHERE version>=8;
             PRAGMA user_version=7;
             ALTER TABLE runs DROP COLUMN logs_purged_at;
             ALTER TABLE threads DROP COLUMN restored_at;",
        )
        .unwrap();
        assert_eq!(admit(&conn).unwrap(), 7);

        initialize(&conn).unwrap();
        // A second open must not replay the additive steps or rewrite them.
        initialize(&conn).unwrap();
        validate_core(&conn).unwrap();
        for column in ["logs_purged_at", "offers_choice"] {
            assert!(
                column_names(&conn, "runs").unwrap().contains(column),
                "{column}"
            );
        }
        assert!(column_names(&conn, "threads")
            .unwrap()
            .contains("restored_at"));
        assert_eq!(
            admit(&conn).unwrap(),
            future_app_settings::APP_DB_SCHEMA_VERSION
        );
        // Both new columns start empty, so an existing archive never claims to
        // have been cleaned.
        let purged: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(logs_purged_at),0) FROM runs",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(purged, 0);
        let restored: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(restored_at),0) FROM threads",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(restored, 0);
    }

    /// Version 9 is the last contract without `threads.app_id`: developer
    /// databases written before the app-binding feature lack it, while fresh
    /// version-9 installs already carry the column from the base schema. Both
    /// must upgrade instead of failing core validation on startup.
    #[test]
    fn contract_nine_layouts_without_thread_app_id_upgrade() {
        for wrote_the_column_early in [false, true] {
            let conn = Connection::open_in_memory().unwrap();
            legacy(&conn);
            initialize(&conn).unwrap();
            conn.execute_batch(
                "DELETE FROM app_schema_migrations WHERE version>=10;
                 PRAGMA user_version=9;",
            )
            .unwrap();
            if wrote_the_column_early {
                conn.execute("UPDATE threads SET app_id='app-a' WHERE id='t'", [])
                    .unwrap();
                validate_core(&conn).unwrap();
            } else {
                conn.execute_batch("ALTER TABLE threads DROP COLUMN app_id;")
                    .unwrap();
                // The reported failure: startup validated against the base
                // schema before any migration could add the missing column.
                let error = validate_core(&conn).unwrap_err().to_string();
                assert!(error.contains("threads.app_id is missing"), "{error}");
            }
            initialize(&conn).unwrap();
            initialize(&conn).unwrap();
            validate_core(&conn).unwrap();
            assert_eq!(
                admit(&conn).unwrap(),
                future_app_settings::APP_DB_SCHEMA_VERSION
            );
            // Existing conversations stay unbound unless a build already
            // bound them, and history is preserved across the upgrade.
            assert_eq!(
                conn.query_row("SELECT app_id FROM threads WHERE id='t'", [], |row| {
                    row.get::<_, Option<String>>(0)
                })
                .unwrap(),
                wrote_the_column_early.then(|| "app-a".into())
            );
            assert_eq!(
                conn.query_row(
                    "SELECT content FROM legacy_messages WHERE id='u'",
                    [],
                    |row| { row.get::<_, String>(0) }
                )
                .unwrap(),
                "保留历史"
            );
        }
    }

    /// The shape a developer database got from the build that shipped the
    /// interim ordering: all three columns present, version 9, but the ledger
    /// labels 7/8/9 belong to that retired ordering. Opening it must adopt the
    /// numbering instead of refusing the database.
    fn write_interim_contract(conn: &Connection) {
        initialize(conn).unwrap();
        conn.execute(
            "UPDATE app_schema_migrations SET checksum=?2 WHERE version=7",
            params![7, INTERIM_CONTRACT_7],
        )
        .unwrap();
        conn.execute(
            "UPDATE app_schema_migrations SET checksum=?2 WHERE version=8",
            params![8, INTERIM_CONTRACT_8],
        )
        .unwrap();
        conn.execute(
            "UPDATE app_schema_migrations SET checksum=?2 WHERE version=9",
            params![9, INTERIM_CONTRACT_9],
        )
        .unwrap();
    }

    #[test]
    fn interim_migration_ordering_is_adopted_not_refused() {
        let conn = Connection::open_in_memory().unwrap();
        legacy(&conn);
        write_interim_contract(&conn);
        // The unmodified ledger still fails the documented check...
        assert!(validate_core(&conn).is_ok());

        // ...but admission adopts it, so the app opens normally afterwards.
        assert_eq!(
            admit(&conn).unwrap(),
            future_app_settings::APP_DB_SCHEMA_VERSION
        );
        initialize(&conn).unwrap();
        initialize(&conn).unwrap();
        validate_core(&conn).unwrap();
        // The three adopted steps now carry the current checksums.
        for step in 7..=9 {
            let stored: String = conn
                .query_row(
                    "SELECT checksum FROM app_schema_migrations WHERE version=?1",
                    [step],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(stored, checksum(step), "contract {step}");
        }
        // Adoption rewrites labels only: it must not replay a step's SQL.
        assert_eq!(
            admit(&conn).unwrap(),
            future_app_settings::APP_DB_SCHEMA_VERSION
        );
    }

    #[test]
    fn interim_ordering_without_its_columns_is_refused() {
        let conn = Connection::open_in_memory().unwrap();
        legacy(&conn);
        write_interim_contract(&conn);
        conn.execute_batch("ALTER TABLE threads DROP COLUMN restored_at;")
            .unwrap();

        // Without the column the interim steps claim to have added, guessing
        // would mark a database migrated that is not: refuse and keep it.
        let error = admit(&conn).unwrap_err().to_string();
        assert!(error.contains("retired migration ordering"), "{error}");
    }

    #[test]
    fn inconsistent_nonzero_headers_never_replay_contract_steps() {
        for extra_version in [0, future_app_settings::APP_DB_SCHEMA_VERSION + 1] {
            let conn = Connection::open_in_memory().unwrap();
            legacy(&conn);
            initialize(&conn).unwrap();
            conn.execute(
                "INSERT INTO app_schema_migrations VALUES(?1,'unknown',1)",
                [extra_version],
            )
            .unwrap();
            assert!(initialize(&conn).is_err());
            let body: String = conn
                .query_row(
                    "SELECT content FROM legacy_messages WHERE id='u'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(body, "保留历史");
        }
        let conn = Connection::open_in_memory().unwrap();
        initialize(&conn).unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
        assert!(admit(&conn).is_err());
        assert!(table_names(&conn).unwrap().contains("agent_delete_sources"));
    }

    #[test]
    fn damaged_current_contract_does_not_recreate_or_erase_authoritative_tables() {
        let conn = Connection::open_in_memory().unwrap();
        initialize(&conn).unwrap();
        conn.execute_batch("UPDATE app_schema_migrations SET checksum='changed' WHERE version=1")
            .unwrap();
        assert!(initialize(&conn).is_err());
        conn.execute(
            "UPDATE app_schema_migrations SET checksum=?1 WHERE version=1",
            [checksum(1)],
        )
        .unwrap();
        conn.execute_batch("DROP TABLE artifacts").unwrap();
        assert!(initialize(&conn).is_err());
        assert!(!table_names(&conn).unwrap().contains("artifacts"));
    }

    /// A database at the current version whose identity row is gone has no
    /// provenance to restore from: the run paths could never tell which Agent
    /// database it mirrors. It is refused before any write, not repaired with a
    /// fresh identity that would silently re-admit every historical row.
    #[test]
    fn a_current_database_without_its_identity_is_refused_not_repaired() {
        let conn = Connection::open_in_memory().unwrap();
        initialize(&conn).unwrap();
        let version = admit(&conn).unwrap();
        conn.execute_batch("DELETE FROM app_database_identity")
            .unwrap();
        let error = initialize(&conn).unwrap_err().to_string();
        assert!(error.contains("identity is missing"), "{error}");
        assert_eq!(
            conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
                .unwrap(),
            version,
            "the refusal writes nothing"
        );
        // An identity row with empty values is the same refusal: nothing to
        // compare an Agent database against.
        conn.execute_batch(
            "INSERT INTO app_database_identity(id,database_id,restore_generation) VALUES('main','','')",
        )
        .unwrap();
        assert!(admit(&conn).is_err());
    }

    /// The mirror image: a version header of zero beside a ledger that already
    /// has rows. Reading that as a fresh install would replay the contract over
    /// live data, so it is refused.
    #[test]
    fn a_ledger_with_rows_and_no_version_header_is_refused() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE app_schema_migrations(version INTEGER PRIMARY KEY, checksum TEXT, applied_at INTEGER);
            INSERT INTO app_schema_migrations VALUES(1,'x',1);",
        )
        .unwrap();
        let error = initialize(&conn).unwrap_err().to_string();
        assert!(
            error.contains("version header disagrees with its migration ledger"),
            "{error}"
        );
        assert_eq!(
            table_names(&conn).unwrap(),
            ["app_schema_migrations".to_string()].into_iter().collect(),
            "no schema write happened"
        );
    }

    /// An upgrade that fails leaves the pre-upgrade snapshot behind and says
    /// where it is, so the operator's next step is a path rather than a hunt.
    #[test]
    fn a_failed_upgrade_names_the_snapshot_it_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let conn = Connection::open(dir.path().join("app.db")).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        legacy(&conn);
        conn.execute_batch(CONTRACT_SQL).unwrap();
        conn.execute_batch("CREATE TRIGGER refuse_contract BEFORE INSERT ON app_schema_migrations BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();

        let error = initialize(&conn).unwrap_err().to_string();
        assert!(
            error.starts_with("Desktop database upgrade failed"),
            "{error}"
        );
        let marker = "Pre-upgrade snapshot: ";
        let start = error
            .find(marker)
            .unwrap_or_else(|| panic!("the failure must name its snapshot: {error}"))
            + marker.len();
        let end = error
            .find(". Keep both databases")
            .unwrap_or_else(|| panic!("the failure must say what to keep: {error}"));
        let snapshot = std::path::Path::new(&error[start..end]);
        assert!(snapshot.is_file(), "{snapshot:?} was named but not written");
        let backup =
            Connection::open_with_flags(snapshot, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        assert_eq!(
            backup
                .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
                .unwrap(),
            0,
            "the snapshot is the pre-upgrade state, not the half-migrated one"
        );
        let body: String = backup
            .query_row("SELECT content FROM messages WHERE id='u'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(body, "保留历史");
    }

    /// Optional run metadata is applied after the core contract and its failure
    /// is swallowed: the Desktop still opens, and because the recording INSERT is
    /// rolled back with the column change, the next open retries from the same
    /// place instead of believing itself migrated.
    #[test]
    fn optional_metadata_that_cannot_be_applied_does_not_block_the_open() {
        let conn = Connection::open_in_memory().unwrap();
        initialize(&conn).unwrap();
        conn.execute_batch(
            "DELETE FROM schema_migrations WHERE version='v1.1.9-thread-asset-root';
            CREATE TRIGGER refuse_metadata BEFORE INSERT ON schema_migrations BEGIN SELECT RAISE(ABORT,'injected'); END;",
        )
        .unwrap();

        initialize(&conn).expect("optional metadata must not block the open");
        assert_eq!(
            admit(&conn).unwrap(),
            future_app_settings::APP_DB_SCHEMA_VERSION
        );
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM schema_migrations WHERE version='v1.1.9-thread-asset-root'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            0,
            "a refused migration is not recorded as applied"
        );
        initialize(&conn).unwrap();
    }

    /// A table whose foreign key names a table that is no longer there (a
    /// restored or partially copied database) is refused: every join through it
    /// would fail at read time, and the missing target is the one fact the
    /// recovery copy needs.
    #[test]
    fn a_foreign_key_with_no_target_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.db");
        {
            let conn = Connection::open(&path).unwrap();
            initialize(&conn).unwrap();
        }
        {
            // The column set stays intact; only the reference dangles.
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "writable_schema", true).unwrap();
            conn.execute(
                "UPDATE sqlite_schema SET sql = replace(sql, 'REFERENCES threads(id)', 'REFERENCES threads_gone(id)') WHERE type='table' AND name='runs'",
                [],
            )
            .unwrap();
            conn.pragma_update(None, "writable_schema", false).unwrap();
        }
        let conn = Connection::open(&path).unwrap();
        let error = initialize(&conn).unwrap_err().to_string();
        assert!(error.contains("missing foreign-key target"), "{error}");
        assert!(error.contains("threads_gone"), "{error}");
    }

    /// The conversation binding must stay unique across the whole database: a
    /// missing index (or one of the same name that is not unique) lets two
    /// threads claim one Agent session, and every read that resolves a thread by
    /// session silently picks one of them.
    #[test]
    fn a_database_without_its_unique_conversation_index_is_refused() {
        let conn = Connection::open_in_memory().unwrap();
        initialize(&conn).unwrap();
        conn.execute_batch("DROP INDEX idx_threads_agent_session_unique")
            .unwrap();
        let error = initialize(&conn).unwrap_err().to_string();
        assert!(
            error.contains("unique conversation binding index"),
            "{error}"
        );

        conn.execute_batch(
            "CREATE INDEX idx_threads_agent_session_unique ON threads(agent_session_id)",
        )
        .unwrap();
        let error = initialize(&conn).unwrap_err().to_string();
        assert!(
            error.contains("unique conversation binding index"),
            "an index of the right name is not enough: {error}"
        );

        conn.execute_batch(&format!(
            "DROP INDEX idx_threads_agent_session_unique; {};",
            super::super::schema::UNIQUE_AGENT_SESSION_INDEX
        ))
        .unwrap();
        initialize(&conn).expect("the contract index lets the database open again");
    }

    #[test]
    fn restored_original_tables_are_retained_and_rejected() {
        let conn = Connection::open_in_memory().unwrap();
        initialize(&conn).unwrap();
        conn.execute_batch(
            "CREATE TABLE messages(content TEXT); INSERT INTO messages VALUES('restored');",
        )
        .unwrap();
        assert!(initialize(&conn).is_err());
        let body: String = conn
            .query_row("SELECT content FROM messages", [], |row| row.get(0))
            .unwrap();
        assert_eq!(body, "restored");
    }
}
