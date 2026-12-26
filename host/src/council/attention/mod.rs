//! Attention is a reminder overlay, never the source of pending questions.
//! The host checks the live, non-approval question before a snooze. Readers
//! must join on BOTH ids and keep unanswered questions in their totals.

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::{json, Value};

use super::{field, storage, Result, CONFLICT, INVALID, STORAGE};

#[cfg(test)]
mod tests;

// One account-wide bound, including retained deadline guards. On overflow,
// leave the new question visible instead of evicting another reminder.
const MAX_REMINDERS: i64 = 512;
const MAX_SNOOZE_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const MAX_DATE_MS: i64 = 8_640_000_000_000_000; // JS Date range

pub(super) fn init(db: &Connection) -> Result<()> {
    let tx = db.unchecked_transaction().map_err(storage)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS council_attention_meta (
            singleton INTEGER PRIMARY KEY CHECK (singleton = 1), version INTEGER NOT NULL
        );",
    )
    .map_err(storage)?;
    let version = tx
        .query_row(
            "SELECT version FROM council_attention_meta WHERE singleton=1",
            [],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .map_err(storage)?;
    match version {
        None => tx
            .execute_batch(include_str!("schema.sql"))
            .map_err(storage)?,
        Some(1) => (),
        _ => return Err("COUNCIL_SCHEMA".into()),
    }
    tx.commit().map_err(storage)
}

pub(super) fn snapshot(db: &Connection, now: i64) -> Result<Value> {
    // The host holds a read transaction. Expiry must not depend on a timer,
    // a successful Agent refresh, or upgrading that transaction to a writer.
    let mut stmt = db
        .prepare(
            "SELECT session_id,question_id,until_ms,kind,due_ms FROM council_attention_snoozes
             WHERE until_ms > ?1 AND (due_ms IS NULL OR due_ms > ?1)
             ORDER BY due_ms NULLS LAST,until_ms,session_id,question_id",
        )
        .map_err(storage)?;
    let attention = stmt
        .query_map([now], |r| {
            let mut row = json!({"sessionId":r.get::<_,String>(0)?,
                "questionId":r.get::<_,String>(1)?,"untilMs":r.get::<_,i64>(2)?});
            if let Some(kind) = r.get::<_, Option<String>>(3)? {
                row["kind"] = kind.into();
            }
            if let Some(due) = r.get::<_, Option<i64>>(4)? {
                row["dueMs"] = due.into();
            }
            Ok(row)
        })
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    let mut stmt = db
        .prepare(
            "SELECT project_id,phase,participation,revision FROM council_attention_phases
             ORDER BY project_id,phase",
        )
        .map_err(storage)?;
    let phases = stmt
        .query_map([], |r| {
            Ok(
                json!({"projectId":r.get::<_,String>(0)?,"phase":r.get::<_,String>(1)?,
                "participation":r.get::<_,String>(2)?,"revision":r.get::<_,i64>(3)?}),
            )
        })
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    Ok(json!({"attention":attention,"phasePreferences":phases}))
}

/// A snooze hides a question temporarily; waking it must not erase the
/// recorded deadline. Keep deadline-only rows out of the active snooze set.
/// Bind to the projected question ID, including the project epoch.
pub(super) fn for_reader(db: &Connection, sessions: &Value, at: i64) -> Result<Value> {
    let mut view = snapshot(db, at)?;
    let mut stmt = db
        .prepare_cached(
            "SELECT due_ms FROM council_attention_snoozes WHERE session_id=?1 AND question_id=?2
         AND until_ms<=?3 AND due_ms IS NOT NULL AND purge_ms>?3",
        )
        .map_err(storage)?;
    let rows = view["attention"].as_array_mut().ok_or(STORAGE)?;
    for item in sessions.as_array().ok_or(STORAGE)? {
        if item["status"] != "waiting" {
            continue;
        }
        let Some(question) = item["question"]["id"].as_str() else {
            continue;
        };
        let session = field(item, "id")?;
        let due = stmt
            .query_row(params![session, question, at], |row| row.get::<_, i64>(0))
            .optional()
            .map_err(storage)?;
        if let Some(due) = due {
            rows.push(json!({"sessionId":session,"questionId":question,"dueMs":due,"untilMs":0}));
        }
    }
    Ok(view)
}

fn id<'a>(req: &'a Value, key: &str) -> Result<&'a str> {
    let value = field(req, key)?;
    if value.trim() != value {
        return Err(INVALID.into());
    }
    Ok(value)
}

fn timestamp(req: &Value, key: &str) -> Result<i64> {
    req[key]
        .as_i64()
        .filter(|ms| (0..=MAX_DATE_MS).contains(ms))
        .ok_or_else(|| INVALID.into())
}

fn snooze(tx: &Transaction<'_>, req: &Value) -> Result<()> {
    let session = id(req, "sessionId")?;
    let question = id(req, "questionId")?;
    let now = timestamp(req, "nowMs")?;
    let until = timestamp(req, "untilMs")?;
    let kind = req.get("kind").map(|_| field(req, "kind")).transpose()?;
    if !matches!(kind, None | Some("decision" | "invitation")) {
        return Err(INVALID.into());
    }
    let due = req
        .get("dueMs")
        .map(|_| timestamp(req, "dueMs"))
        .transpose()?;
    if until == 0 {
        tx.execute(
            "UPDATE council_attention_snoozes SET until_ms=0,
             purge_ms=CASE WHEN due_ms IS NULL THEN 0 ELSE purge_ms END
             WHERE session_id=? AND question_id=?",
            [session, question],
        )
        .map_err(storage)?;
        return Ok(());
    }
    if until <= now || until - now > MAX_SNOOZE_MS {
        return Err(INVALID.into());
    }

    // Keep a known deadline for one snooze horizon after wake-up, so that
    // a different client cannot immediately reschedule past it by omission.
    // This is bounded retry protection, not a source of authoritative dates.
    // Reclamation also takes the writer lock before testing capacity.
    tx.execute(
        "DELETE FROM council_attention_snoozes WHERE purge_ms<=?",
        [now],
    )
    .map_err(storage)?;
    let prior = tx
        .query_row(
            "SELECT kind,due_ms FROM council_attention_snoozes WHERE session_id=? AND question_id=?",
            [session, question],
            |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<i64>>(1)?)),
        )
        .optional()
        .map_err(storage)?;
    if prior.is_none() {
        let count: i64 = tx
            .query_row("SELECT count(*) FROM council_attention_snoozes", [], |r| {
                r.get(0)
            })
            .map_err(storage)?;
        if count >= MAX_REMINDERS {
            return Err("COUNCIL_LIMIT".into());
        }
    }
    // An older client may omit metadata. Rescheduling the same version must
    // not remove or push back a known deadline, or silently accept a late wake.
    let (old_kind, old_due) = prior.unwrap_or_default();
    let kind = kind.or(old_kind.as_deref());
    let due = due.into_iter().chain(old_due).min();
    if due.is_some_and(|ms| until >= ms) {
        return Err(CONFLICT.into());
    }
    let purge = if due.is_some() {
        until + MAX_SNOOZE_MS
    } else {
        until
    };
    tx.execute(
        "INSERT INTO council_attention_snoozes(session_id,question_id,until_ms,kind,due_ms,purge_ms)
         VALUES (?,?,?,?,?,?) ON CONFLICT(session_id,question_id) DO UPDATE SET
         until_ms=excluded.until_ms,kind=excluded.kind,due_ms=excluded.due_ms,purge_ms=excluded.purge_ms",
        params![session, question, until, kind, due, purge],
    )
    .map_err(storage)?;
    Ok(())
}

fn phase_participation(tx: &Transaction<'_>, req: &Value) -> Result<()> {
    let project = id(req, "projectId")?;
    let phase = field(req, "phase")?;
    let mode = field(req, "participation")?;
    let revision = req["revision"].as_i64().ok_or(INVALID)?;
    if !matches!(phase, "plan" | "implement" | "review")
        || !matches!(mode, "delegate" | "decisions" | "explore" | "lead")
        || !(0..9_007_199_254_740_991).contains(&revision)
    {
        return Err(INVALID.into());
    }
    if !tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM council_projects WHERE id=?)",
            [project],
            |r| r.get::<_, bool>(0),
        )
        .map_err(storage)?
    {
        return Err("COUNCIL_NOT_FOUND".into());
    }
    // A stale update must not recreate a missing override, and a stale create
    // must not overwrite the other device's already confirmed preference.
    let changed = if revision == 0 {
        tx.execute(
            "INSERT INTO council_attention_phases(project_id,phase,participation,revision)
             VALUES (?,?,?,1) ON CONFLICT(project_id,phase) DO NOTHING",
            [project, phase, mode],
        )
    } else {
        tx.execute(
            "UPDATE council_attention_phases SET participation=?,revision=revision+1
             WHERE project_id=? AND phase=? AND revision=?",
            params![mode, project, phase, revision],
        )
    }
    .map_err(storage)?;
    if changed != 1 {
        return Err(CONFLICT.into());
    }
    Ok(())
}

pub(super) fn apply(tx: &Transaction<'_>, req: &Value) -> Result<Value> {
    let request = id(req, "requestId")?;
    let mut receipt = json!({"requestId":request,"status":"saved"});
    match field(req, "op")? {
        "snooze" => {
            snooze(tx, req)?;
            receipt["sessionId"] = req["sessionId"].clone();
        }
        "phaseParticipation" => {
            phase_participation(tx, req)?;
            receipt["entryId"] = req["projectId"].clone();
        }
        _ => return Err(INVALID.into()),
    }
    Ok(receipt)
}

/// Only the scoped override. The caller resolves explicit intent first and
/// falls back to the project default on None; neither grants execution rights.
pub(super) fn preference(db: &Connection, project: &str, phase: &str) -> Result<Option<String>> {
    db.query_row(
        "SELECT participation FROM council_attention_phases WHERE project_id=? AND phase=?",
        [project, phase],
        |r| r.get(0),
    )
    .optional()
    .map_err(storage)
}
