//! get_state intentionally omits the run's model and per-request billing.
//! Like the host's token-usage app, read only the Agent's committed accounting
//! projection. Never open a writer, hydrate history or derive a price from SSE,
//! the session total, a model picker, or a catalogue estimate.
use super::{enabled, storage, Connection, Result};
use rusqlite::{params, OpenFlags, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::Duration;

pub(super) fn lookup(db: &Connection, run: &str) -> Result<Option<(String, Option<i64>)>> {
    if !enabled(db)? || !run.starts_with("council_") {
        return Ok(None);
    }
    let binding = db
        .query_row(
            "SELECT session,request FROM council_bound_runs WHERE run=?",
            [run],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(storage)?;
    let Some((session, request)) = binding else {
        return Ok(None);
    };
    let dir = crate::future_home_root().join("agent");
    let path = dir.join("agent.db");
    if dir.is_symlink() || path.is_symlink() || !path.is_file() {
        return Ok(None);
    }
    let Ok(agent) = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY) else {
        return Ok(None);
    };
    // A busy, remote or incompatible Agent is missing evidence, not an error
    // in the Council ledger and never grounds to block a user's decision.
    Ok(read(&agent, &session, &request, run))
}

// Mirror gateway::run_key to fence local billing against a different Agent
// data root. A different derivation must fail closed, not fall back by title.
pub(super) fn identity(database: &str, session: &str, request: &str) -> String {
    let mut hash = Sha256::new();
    for field in [database, session, request] {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field.as_bytes());
    }
    format!("council_{:x}", hash.finalize())
}

fn read(db: &Connection, session: &str, request: &str, run: &str) -> Option<(String, Option<i64>)> {
    db.busy_timeout(Duration::ZERO).ok()?;
    let tx = db.unchecked_transaction().ok()?;
    let source: String = tx
        .query_row(
            "SELECT value FROM storage_meta WHERE key='database_id'",
            [],
            |r| r.get(0),
        )
        .ok()?;
    if source.is_empty() || identity(&source, session, request) != run {
        return None;
    }
    // Native session IDs are 16-byte UUIDs. Older sessions can have the same
    // wire syntax stored as TEXT. Council run keys themselves are opaque TEXT.
    let native = uuid::Uuid::parse_str(session)
        .ok()
        .filter(|id| id.to_string() == session);
    let (header, overflow) = tx
        .query_row(
            "SELECT CASE WHEN length(CAST(e.content_json AS BLOB))<=1048576 THEN e.content_json END,
                CASE WHEN length(CAST(r.request_usage_json AS BLOB))<=1048576 THEN r.request_usage_json END
         FROM runs r JOIN entries e ON e.session_id=r.session_id AND e.run_id=r.run_id
         WHERE r.session_id IN (?1,?2) AND r.run_id=?3 AND e.entry_type='run_terminal'
           AND (SELECT count(*) FROM runs WHERE session_id IN (?1,?2) AND run_id=?3)=1
         ORDER BY e.position DESC LIMIT 1",
            params![
                session,
                native.as_ref().map(|id| id.as_bytes().as_slice()),
                run
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
        )
        .ok()?;
    drop(tx);
    let terminal: Value = serde_json::from_str(&header).ok()?;
    if terminal["run_id"] != run
        || !matches!(
            terminal["state"].as_str(),
            Some(
                "completed"
                    | "error"
                    | "failed"
                    | "incomplete"
                    | "interrupted_by_restart"
                    | "cancelled"
            )
        )
    {
        return None;
    }
    let model = terminal["model"].as_str()?;
    if model.len() > 512
        || !model.contains('/')
        || model.split('/').any(|p| matches!(p, "" | "." | ".."))
        || model.contains(char::is_control)
        || model.contains(char::is_whitespace)
    {
        return None;
    }
    let overflow: Option<Value> = overflow.and_then(|s| serde_json::from_str(&s).ok());
    let items = match (terminal["request_usage"].as_array(), overflow.as_ref()) {
        (Some(inline), None) => Some(inline),
        (Some(inline), Some(extra)) if inline.is_empty() => extra.as_array(),
        _ => None,
    };
    Some((
        model.to_owned(),
        items.and_then(|rows| credits(&terminal, rows)),
    ))
}

/// The Agent records one merged, final `credit_cost` as `creditCost` per
/// provider request. Require complete coverage and round once, after summing.
fn credits(terminal: &Value, rows: &[Value]) -> Option<i64> {
    let mut total = 0.0;
    let mut seen = HashMap::new();
    let mut counts = [0_u64; 4];
    for row in rows {
        let id = row["requestId"].as_str().filter(|s| !s.trim().is_empty())?;
        if let Some(prior) = seen.insert(id, row) {
            if prior != row {
                return None;
            }
            continue;
        }
        let cost = row["creditCost"].as_f64()?;
        if row["source"] != "provider" || cost < 0.0 || row["model"] != terminal["model"] {
            return None;
        }
        total += cost;
        for (sum, key) in counts.iter_mut().zip([
            "inputTokens",
            "outputTokens",
            "cacheReadTokens",
            "cacheWriteTokens",
        ]) {
            *sum = sum.checked_add(row[key].as_u64()?)?;
        }
    }
    for (sum, key) in counts.into_iter().zip([
        "input_tokens",
        "run_tokens",
        "cache_read_tokens",
        "cache_write_tokens",
    ]) {
        if sum != terminal[key].as_u64()? {
            return None;
        }
    }
    let micros = (total * 1_000_000.0).round();
    (!seen.is_empty() && micros <= 9_007_199_254_740_991.0).then_some(micros as i64)
}
