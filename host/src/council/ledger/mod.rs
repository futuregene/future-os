//! Account-scoped Council storage. The caller owns authorization and the write
//! transaction. A failed mutation must roll back its reservation too.

use std::{path::Path, time::Duration};

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::{json, Value};
use uuid::Uuid;

mod entries;
mod receipts;
#[cfg(test)]
mod tests;

pub(super) use entries::{read as read_entries, window};
pub(super) use receipts::{global_submit, initial_automation, list as recent_receipts};
pub(crate) use receipts::{lookup, reserve, settle};

const INVALID: &str = "COUNCIL_INVALID";
const CONFLICT: &str = "COUNCIL_CONFLICT";
const STORAGE: &str = "COUNCIL_STORAGE";
const NOT_FOUND: &str = "COUNCIL_NOT_FOUND";
const APPLICATION_ID: i64 = i32::from_be_bytes(*b"FOSC") as i64;
const TEXT_LIMIT: usize = 32 * 1024;

type Result<T> = std::result::Result<T, String>;

fn storage(_: rusqlite::Error) -> String {
    STORAGE.to_owned()
}

pub(crate) fn open(path: &Path) -> Result<Connection> {
    let mut db = Connection::open(path).map_err(storage)?;
    super::persist_wal(&db)?;
    db.busy_timeout(Duration::from_secs(5)).map_err(storage)?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON;")
        .map_err(storage)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage)?;
    let version: i64 = tx
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(storage)?;
    let app: i64 = tx
        .pragma_query_value(None, "application_id", |r| r.get(0))
        .map_err(storage)?;
    match (app, version) {
        (0, 0) => {
            let used: bool = tx
                .query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                    r.get(0)
                })
                .map_err(storage)?;
            if used {
                return Err(STORAGE.into());
            }
            tx.execute_batch(include_str!("schema.sql"))
                .map_err(storage)?;
            tx.pragma_update(None, "application_id", APPLICATION_ID)
                .map_err(storage)?;
            tx.pragma_update(None, "user_version", 2).map_err(storage)?;
        }
        (APPLICATION_ID, 1) => {
            // Preserve the review index (including its row order and cascade)
            // without carrying over computed labels. Very old or ledger-only
            // databases may never have initialized discovery.
            if tx
                .table_exists(None, "council_suggested_streams")
                .map_err(storage)?
            {
                tx.execute_batch(
                    "DROP INDEX IF EXISTS council_streams_by_position;
                    ALTER TABLE council_suggested_streams RENAME TO council_suggestion_members;
                    ALTER TABLE council_suggestion_members DROP COLUMN names;",
                )
                .map_err(storage)?;
            }
            // Leave user-created labels dormant on upgrade. No trigger should
            // update them, track revisions or refresh previously filed chats.
            tx.execute_batch(
                "DROP TRIGGER IF EXISTS council_page_stream_change;
                DROP TRIGGER IF EXISTS council_page_stream_first;
                DROP TRIGGER IF EXISTS council_direction_unlock;
                DROP TRIGGER IF EXISTS council_direction_move;
                DROP TRIGGER IF EXISTS council_directions_reset;
                DROP TRIGGER IF EXISTS council_workstream_move;
                DROP TRIGGER IF EXISTS council_workstream_leave;
                DROP TRIGGER IF EXISTS council_workstream_prune;
                DROP TABLE IF EXISTS council_direction_seen;
                DROP TABLE IF EXISTS council_workstream_revisions;",
            )
            .map_err(storage)?;
            if tx
                .table_exists(None, "council_page_epoch")
                .map_err(storage)?
            {
                tx.execute(
                    "UPDATE council_page_epoch SET token=hex(randomblob(16))",
                    [],
                )
                .map_err(storage)?;
            }
            tx.pragma_update(None, "user_version", 2).map_err(storage)?;
        }
        (APPLICATION_ID, 2) => {}
        _ => return Err(STORAGE.into()),
    }
    tx.commit().map_err(storage)?;
    let mode: String = db
        .query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))
        .map_err(storage)?;
    if mode != "wal" && mode != "memory" {
        return Err(STORAGE.into());
    }
    db.pragma_update(None, "synchronous", "FULL")
        .map_err(storage)?;
    Ok(db)
}

fn field<'a>(request: &'a Value, key: &str, limit: usize) -> Result<&'a str> {
    request[key]
        .as_str()
        .filter(|s| s.len() <= limit && !s.contains('\0'))
        .ok_or_else(|| INVALID.into())
}

fn id<'a>(request: &'a Value, key: &str) -> Result<&'a str> {
    field(request, key, 512).and_then(|s| {
        if s.is_empty() || s.trim() != s || s.chars().any(char::is_control) {
            Err(INVALID.into())
        } else {
            Ok(s)
        }
    })
}

fn optional_id<'a>(request: &'a Value, key: &str) -> Result<Option<&'a str>> {
    request.get(key).map(|_| id(request, key)).transpose()
}

fn nullable_id<'a>(request: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match request.get(key) {
        Some(Value::Null) => Ok(None),
        _ => id(request, key).map(Some),
    }
}

fn revision(request: &Value) -> Result<i64> {
    request["revision"]
        .as_i64()
        .filter(|&n| n > 0)
        .ok_or_else(|| INVALID.into())
}

fn changed(n: usize) -> Result<()> {
    if n == 1 {
        Ok(())
    } else {
        Err(CONFLICT.into())
    }
}

fn projects(db: &Connection) -> Result<Vec<Value>> {
    let mut stmt = db.prepare(
        "SELECT p.id,p.revision,p.name,p.description,p.goal,p.brief,p.participation,p.paused,m.session_id
         FROM council_projects p LEFT JOIN council_memberships m ON m.project_id=p.id
         ORDER BY p.rowid DESC,m.session_id"
    ).map_err(storage)?;
    let mut rows = stmt.query([]).map_err(storage)?;
    let mut projects: Vec<Value> = Vec::new();
    while let Some(r) = rows.next().map_err(storage)? {
        let project: String = r.get(0).map_err(storage)?;
        if projects.last().is_none_or(|p| p["id"] != project) {
            projects.push(json!({
                "id": project,
                "revision": r.get::<_, i64>(1).map_err(storage)?,
                "name": r.get::<_, String>(2).map_err(storage)?,
                "description": r.get::<_, String>(3).map_err(storage)?,
                "goal": r.get::<_, String>(4).map_err(storage)?,
                "brief": r.get::<_, String>(5).map_err(storage)?,
                "participation": r.get::<_, String>(6).map_err(storage)?,
                "paused": r.get::<_, bool>(7).map_err(storage)?,
                "sessionIds": []
            }));
        }
        if let Some(session) = r.get::<_, Option<String>>(8).map_err(storage)? {
            projects.last_mut().ok_or(STORAGE)?["sessionIds"]
                .as_array_mut()
                .ok_or(STORAGE)?
                .push(session.into());
        }
    }
    Ok(projects)
}

/// Admission and scope checks do not need to materialize every historic
/// brief, receipt and feedback body while holding the SQLite writer lock.
pub(super) fn membership(db: &Connection) -> Result<Value> {
    let mut state = json!({});
    state["projects"] = Value::Array(projects(db)?);
    Ok(state)
}

#[cfg(test)]
pub(crate) fn snapshot(db: &Connection) -> Result<Value> {
    // Pin a single read view unless the host already supplied a transaction.
    let guard = db
        .is_autocommit()
        .then(|| db.unchecked_transaction())
        .transpose()
        .map_err(storage)?;
    let enabled: bool = db
        .query_row(
            "SELECT enabled FROM council_settings WHERE singleton=1",
            [],
            |r| r.get(0),
        )
        .map_err(storage)?;
    let mut result = json!({"enabled": enabled});
    result["projects"] = Value::Array(projects(db)?);
    result["entries"] = Value::Array(entries::list(db)?);
    result["receipts"] = Value::Array(receipts::list(db)?);
    if let Some(tx) = guard {
        tx.commit().map_err(storage)?;
    }
    Ok(result)
}

fn save_project(tx: &Transaction<'_>, request: &Value) -> Result<String> {
    let name = field(request, "name", 512)?.trim();
    let description = field(request, "description", TEXT_LIMIT)?;
    let goal = field(request, "goal", TEXT_LIMIT)?;
    let brief = field(request, "brief", TEXT_LIMIT)?;
    let paused = request["paused"].as_bool().ok_or(INVALID)?;
    if name.is_empty() {
        return Err(INVALID.into());
    }
    if let Some(project) = optional_id(request, "id")? {
        changed(tx.execute(
            "UPDATE council_projects SET name=?1,description=?2,goal=?3,brief=?4,paused=?5,revision=revision+1
             WHERE id=?6 AND revision=?7",
            params![name,description,goal,brief,paused,project,revision(request)?],
        ).map_err(storage)?)?;
        Ok(project.into())
    } else {
        if request.get("revision").is_some() {
            return Err(INVALID.into());
        }
        let project = Uuid::new_v4().to_string();
        tx.execute("INSERT INTO council_projects (id,name,description,goal,brief,paused) VALUES (?,?,?,?,?,?)",
            params![project,name,description,goal,brief,paused]).map_err(storage)?;
        Ok(project)
    }
}

fn assign(tx: &Transaction<'_>, request: &Value) -> Result<()> {
    let session = id(request, "sessionId")?;
    let target = nullable_id(request, "projectId")?;
    let expected = nullable_id(request, "previousProjectId")?;
    let current: Option<String> = tx
        .query_row(
            "SELECT project_id FROM council_memberships WHERE session_id=?",
            [session],
            |r| r.get(0),
        )
        .optional()
        .map_err(storage)?;
    if current.as_deref() != expected {
        return Err(CONFLICT.into());
    }
    if expected == target {
        return Ok(());
    }
    if let Some(project) = target {
        if !tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM council_projects WHERE id=?)",
                [project],
                |r| r.get::<_, bool>(0),
            )
            .map_err(storage)?
        {
            return Err(NOT_FOUND.into());
        }
        tx.execute(
            "INSERT INTO council_memberships(session_id,project_id) VALUES (?,?)
            ON CONFLICT(session_id) DO UPDATE SET project_id=excluded.project_id",
            [session, project],
        )
        .map_err(storage)?;
    } else {
        tx.execute(
            "DELETE FROM council_memberships WHERE session_id=?",
            [session],
        )
        .map_err(storage)?;
    }
    tx.execute(
        "UPDATE council_projects SET revision=revision+1 WHERE id IN (?,?)",
        [expected, target],
    )
    .map_err(storage)?;
    Ok(())
}

pub(crate) fn apply(tx: &Transaction<'_>, request: &Value) -> Result<Value> {
    let mut receipt = json!({"requestId": id(request, "requestId")?, "status": "saved"});
    match id(request, "op")? {
        "enable" => {
            let enabled = request["enabled"].as_bool().ok_or(INVALID)?;
            changed(
                tx.execute(
                    "UPDATE council_settings SET enabled=? WHERE singleton=1",
                    [enabled],
                )
                .map_err(storage)?,
            )?;
        }
        "saveProject" => receipt["entryId"] = save_project(tx, request)?.into(),
        "assign" => {
            assign(tx, request)?;
            receipt["sessionId"] = request["sessionId"].clone();
        }
        "participation" => {
            let project = id(request, "id")?;
            let mode = id(request, "participation")?;
            if !matches!(mode, "delegate" | "decisions" | "explore" | "lead") {
                return Err(INVALID.into());
            }
            changed(tx.execute("UPDATE council_projects SET participation=?,revision=revision+1 WHERE id=? AND revision=?",
                params![mode,project,revision(request)?]).map_err(storage)?)?;
            receipt["entryId"] = project.into();
        }
        "removeProject" => {
            let project = id(request, "id")?;
            if id(request, "projectId")? != project {
                return Err(CONFLICT.into());
            }
            // The host also checks other modules' project references in this transaction.
            changed(
                tx.execute(
                    "DELETE FROM council_projects WHERE id=?1 AND revision=?2
                AND NOT EXISTS (SELECT 1 FROM council_memberships WHERE project_id=?1)
                AND NOT EXISTS (SELECT 1 FROM council_entries WHERE project_id=?1)",
                    params![project, revision(request)?],
                )
                .map_err(storage)?,
            )?;
            receipt["entryId"] = project.into();
        }
        op => receipt["entryId"] = entries::apply(tx, op, request)?.into(),
    }
    Ok(receipt)
}
