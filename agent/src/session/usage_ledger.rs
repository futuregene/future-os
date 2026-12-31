//! Durable cumulative usage ledger.
//!
//! `sessions.current_metadata_json` is the live session's metadata, so deleting
//! a session removed its `total_cost` from every sum over `sessions`. This
//! table keeps one row per session with the latest reported `total_cost`,
//! updated in the same write transaction as the session metadata and never
//! touched by deletion. The cumulative usage is `SUM(total_cost)` over all rows,
//! live or deleted.

use anyhow::Result;
use rusqlite::{params, Connection};

/// External readers can use the same expression against `agent.db`.
pub(crate) const CUMULATIVE_COST_SQL: &str =
    "SELECT COALESCE(SUM(total_cost),0.0) FROM session_usage_ledger";

/// Record the session's latest cumulative cost. Upserting the absolute value
/// makes repeated metadata snapshots idempotent (no delta to double-count).
pub(crate) fn record_session_cost(
    db: &Connection,
    session: &impl rusqlite::ToSql,
    total_cost: f64,
) -> Result<()> {
    db.execute(
        "INSERT INTO session_usage_ledger(session_id,total_cost,updated_at_ms) VALUES (?1,?2,?3)
         ON CONFLICT(session_id) DO UPDATE SET total_cost=excluded.total_cost,updated_at_ms=excluded.updated_at_ms",
        params![session, total_cost, chrono::Utc::now().timestamp_millis()],
    )?;
    Ok(())
}

/// Sum of all recorded session costs, including deleted sessions.
pub(crate) fn cumulative_cost(db: &Connection) -> Result<f64> {
    Ok(db.query_row(CUMULATIVE_COST_SQL, [], |row| row.get(0))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::sqlite_store::SqliteStore;
    use serde_json::json;

    #[test]
    fn ledger_tracks_latest_cost_idempotently_and_survives_delete() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.db");
        let store = SqliteStore::open(&path).unwrap();
        let info = |cost: f64| {
            json!({
                "id": "info", "type": "session_info",
                "timestamp": "2026-12-29T00:00:00Z",
                "content": {"cwd": "/tmp", "model": "mock", "total_cost": cost}
            })
        };
        store.replace("s", vec![info(0.25)]).unwrap();
        let stored = store.db.read(|db| cumulative_cost(db)).unwrap();
        assert!((stored - 0.25).abs() < 1e-9);
        // A later snapshot replaces the session's value instead of adding it twice.
        store.replace("s", vec![info(0.4)]).unwrap();
        let updated = store.db.read(|db| cumulative_cost(db)).unwrap();
        assert!((updated - 0.4).abs() < 1e-9);
        store.delete("s").unwrap();
        let after_delete = store.db.read(|db| cumulative_cost(db)).unwrap();
        assert!((after_delete - 0.4).abs() < 1e-9);
        drop(store);
        // Reopening re-seeds old sessions with ON CONFLICT DO NOTHING: no double count.
        let reopened = SqliteStore::open(&path).unwrap();
        let after_reopen = reopened.db.read(|db| cumulative_cost(db)).unwrap();
        assert!((after_reopen - 0.4).abs() < 1e-9);
    }

    #[test]
    fn upgrading_an_older_database_seeds_live_session_usage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.db");
        {
            let connection = rusqlite::Connection::open(&path).unwrap();
            connection
                .execute_batch(include_str!("../../tests/fixtures/database/v7.sql"))
                .unwrap();
            connection
                .execute(
                    "INSERT INTO sessions(id,revision,current_metadata_json) VALUES ('legacy',1,?1)",
                    [r#"{"cwd":"/tmp","model":"mock","total_cost":0.75}"#],
                )
                .unwrap();
        }
        let store = SqliteStore::open(&path).unwrap();
        let seeded = store.db.read(|db| cumulative_cost(db)).unwrap();
        assert!((seeded - 0.75).abs() < 1e-9);
        store.delete("legacy").unwrap();
        let after_delete = store.db.read(|db| cumulative_cost(db)).unwrap();
        assert!((after_delete - 0.75).abs() < 1e-9);
    }
}
