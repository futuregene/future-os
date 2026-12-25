//! Explicit project decisions, not a source of authority. The caller owns account
//! selection (one database per account/host), binding checks and request replay.
//! There is deliberately no copy in the workspace, model policy or an FTS cache.

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

mod candidates;
mod retrieval;
pub(super) use candidates::{capture_verdict, discard_suggestion};
pub(crate) use retrieval::resolve;

#[cfg(test)]
mod tests;

const INVALID: &str = "COUNCIL_INVALID";
const CONFLICT: &str = "COUNCIL_CONFLICT";
const STORAGE: &str = "COUNCIL_STORAGE";
const MAX_NUMBER: i64 = (1 << 53) - 1;

fn storage(_: rusqlite::Error) -> String {
    STORAGE.into()
}

pub(crate) fn init(db: &Connection) -> Result<(), String> {
    // Do not appropriate the ledger's user_version or commit its transaction.
    let tx = db
        .is_autocommit()
        .then(|| db.unchecked_transaction())
        .transpose()
        .map_err(storage)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS council_memory_schema (
            singleton INTEGER PRIMARY KEY CHECK (singleton = 1), version INTEGER NOT NULL
         );
         INSERT OR IGNORE INTO council_memory_schema VALUES (1, 1);",
    )
    .map_err(storage)?;
    let version: i64 = db
        .query_row(
            "SELECT version FROM council_memory_schema WHERE singleton=1",
            [],
            |row| row.get(0),
        )
        .map_err(storage)?;
    if version != 1 {
        return Err("COUNCIL_SCHEMA".into());
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS council_memory_projects (
            project_id TEXT PRIMARY KEY NOT NULL,
            revision INTEGER NOT NULL CHECK (revision BETWEEN 1 AND 9007199254740991),
            removed INTEGER NOT NULL DEFAULT 0
         );
         CREATE TABLE IF NOT EXISTS council_memory_versions (
            project_id TEXT NOT NULL REFERENCES council_memory_projects(project_id),
            item_id TEXT NOT NULL, revision INTEGER NOT NULL,
            recorded_at INTEGER NOT NULL, valid_from INTEGER NOT NULL, valid_until INTEGER,
            work_key BLOB, build_key BLOB, phases INTEGER NOT NULL,
            required INTEGER NOT NULL, local_only INTEGER NOT NULL,
            state TEXT NOT NULL, body TEXT,
            PRIMARY KEY(project_id, item_id, revision)
         ) WITHOUT ROWID;",
    )
    .map_err(storage)?;
    if let Some(tx) = tx {
        tx.commit().map_err(storage)?;
    }
    Ok(())
}

fn number(value: &Value) -> Result<i64, String> {
    value
        .as_i64()
        .filter(|t| (0..=MAX_NUMBER).contains(t))
        .ok_or_else(|| INVALID.into())
}

fn field(value: &Value, max: usize) -> Result<&str, String> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= max && !s.contains('\0'))
        .ok_or_else(|| INVALID.into())
}

fn key(value: &Value) -> Result<&str, String> {
    let s = field(value, 256)?;
    if s != s.trim() || s.chars().any(char::is_control) {
        return Err(INVALID.into());
    }
    Ok(s)
}

fn phase_bit(value: &Value) -> Result<i64, String> {
    match value.as_str() {
        Some("plan") => Ok(1),
        Some("implement") => Ok(2),
        Some("review") => Ok(4),
        _ => Err(INVALID.into()),
    }
}

fn phase_mask(memory: &Value) -> Result<i64, String> {
    let Some(value) = memory.get("phases") else {
        return Ok(7);
    };
    let phases = value
        .as_array()
        .filter(|p| (1..=3).contains(&p.len()))
        .ok_or(INVALID)?;
    let mut mask = 0;
    for phase in phases {
        let bit = phase_bit(phase)?;
        if mask & bit != 0 {
            return Err(INVALID.into());
        }
        mask |= bit;
    }
    Ok(mask)
}

// The only information needed after forgetting is whether a required gap
// applies. Do not retain the source, topic, user-supplied labels or claim.
fn scope_key(project: &str, dimension: &str, value: &str) -> Vec<u8> {
    Sha256::digest(format!("{project}\0{dimension}\0{value}")).to_vec()
}

// Reject obvious credential pastes before persisting even local-only content.
// This is not a classifier or a grant to ingest arbitrary files/conversations.
fn looks_sensitive(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    (lower.contains("-----begin ") && lower.contains("private key-----"))
        || [
            "bearer ",
            "authorization:",
            "password=",
            "access_token=",
            "api_key=",
            "x-api-key:",
            "github_pat_",
            "sk-proj-",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
}

fn validate(memory: &Value) -> Result<(), String> {
    let object = memory.as_object().ok_or(INVALID)?;
    for (name, data) in object {
        match name.as_str() {
            "projectId" | "kind" | "access" | "required" | "text" | "source" | "id"
            | "revision" | "validFrom" | "validUntil" | "phases" => (),
            "workId" | "build" | "topic" => {
                key(data)?;
            }
            _ => return Err(INVALID.into()),
        }
        if data.as_str().is_some_and(looks_sensitive) {
            return Err(INVALID.into());
        }
    }
    key(&memory["projectId"])?;
    field(&memory["text"], 4096)?;
    field(&memory["source"], 512)?;
    if !matches!(
        memory["kind"].as_str(),
        Some("decision" | "fact" | "preference" | "experience")
    ) || !matches!(memory["access"].as_str(), Some("localOnly" | "shareable"))
        || !memory["required"].is_boolean()
    {
        return Err(INVALID.into());
    }
    Ok(())
}

fn check_head(tx: &Transaction<'_>, project: &str, input: &Value) -> Result<i64, String> {
    let item = key(&input["id"])?;
    let expected = number(&input["revision"])?;
    let head = tx
        .query_row(
            "SELECT revision, body IS NOT NULL FROM council_memory_versions
         WHERE project_id=? AND item_id=? ORDER BY revision DESC LIMIT 1",
            params![project, item],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?)),
        )
        .optional()
        .map_err(storage)?;
    if head != Some((expected, true)) || expected >= MAX_NUMBER {
        return Err(CONFLICT.into());
    }
    Ok(expected)
}

fn advance(tx: &Transaction<'_>, project: &str, remove: bool) -> Result<(), String> {
    let n = tx
        .execute(
            "INSERT INTO council_memory_projects(project_id, revision, removed) VALUES (?, 1, ?)
         ON CONFLICT(project_id) DO UPDATE SET revision=revision+1, removed=excluded.removed
         WHERE removed=0",
            params![project, remove],
        )
        .map_err(storage)?;
    if n == 0 {
        return Err(CONFLICT.into());
    }
    Ok(())
}

fn save(
    tx: &Transaction<'_>,
    memory: &Value,
    now: i64,
    candidate_id: Option<&str>,
) -> Result<String, String> {
    validate(memory)?;
    let project = key(&memory["projectId"])?;
    let start = memory
        .get("validFrom")
        .map(number)
        .transpose()?
        .unwrap_or(now);
    let end = memory.get("validUntil").map(number).transpose()?;
    if end.is_some_and(|end| end <= start) {
        return Err(INVALID.into());
    }
    let phases = phase_mask(memory)?;
    let work = memory["workId"]
        .as_str()
        .map(|v| scope_key(project, "work", v));
    let build = memory["build"]
        .as_str()
        .map(|v| scope_key(project, "build", v));
    let local = memory["access"] == "localOnly";
    let (item, revision) = match (memory.get("id"), memory.get("revision")) {
        (None, None) => (
            candidate_id
                .map(str::to_owned)
                .unwrap_or_else(|| Uuid::new_v4().to_string()),
            1,
        ),
        (Some(id), Some(_)) => (key(id)?.to_owned(), check_head(tx, project, memory)? + 1),
        _ => return Err(INVALID.into()),
    };
    let mut body = memory.as_object().ok_or(INVALID)?.clone();
    body.remove("id");
    body.remove("revision");
    let body = serde_json::to_string(&body).map_err(|_| INVALID)?;
    advance(tx, project, false)?;
    if local && revision > 1 {
        // Access reductions take effect immediately, even for historical reads.
        tx.execute(
            "UPDATE council_memory_versions SET local_only=1 WHERE project_id=? AND item_id=?",
            params![project, item],
        )
        .map_err(storage)?;
    }
    tx.execute(
        "INSERT INTO council_memory_versions
         (project_id, item_id, revision, recorded_at, valid_from, valid_until,
          work_key, build_key, phases, required, local_only, state, body)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            project,
            item,
            revision,
            now,
            start,
            end,
            work,
            build,
            phases,
            memory["required"] == true,
            local,
            if candidate_id.is_some() {
                "candidate"
            } else {
                "active"
            },
            body
        ],
    )
    .map_err(storage)?;
    Ok(item)
}

/// Call inside the ledger reservation transaction. Only an explicit user save
/// creates an active item. Never infer an instruction or permission from text.
pub(crate) fn apply(tx: &Transaction<'_>, request: &Value) -> Result<Value, String> {
    let request_id = key(&request["requestId"])?;
    let now = number(&request["nowMs"])?;
    let item = match request["op"].as_str() {
        Some("saveMemory") => save(tx, &request["memory"], now, None)?,
        Some("forgetMemory") => {
            let project = key(&request["projectId"])?;
            let item = key(&request["id"])?;
            check_head(tx, project, request)?;
            advance(tx, project, false)?;
            tx.execute(
                "UPDATE council_memory_versions SET body=NULL, state='revoked'
                 WHERE project_id=? AND item_id=?",
                params![project, item],
            )
            .map_err(storage)?;
            item.to_owned()
        }
        // Companion cleanup only, after the ledger has admitted project deletion.
        Some("removeProject") => {
            let project = key(&request["projectId"])?;
            if key(&request["id"])? != project {
                return Err(INVALID.into());
            }
            advance(tx, project, true)?;
            tx.execute(
                "DELETE FROM council_memory_versions WHERE project_id=?",
                [project],
            )
            .map_err(storage)?;
            project.to_owned()
        }
        _ => return Err(INVALID.into()),
    };
    Ok(json!({"requestId":request_id,"status":"saved","entryId":item}))
}

fn project_item(row: &rusqlite::Row<'_>) -> Result<Value, String> {
    let mut item: Value = serde_json::from_str(&row.get::<_, String>("body").map_err(storage)?)
        .map_err(|_| STORAGE)?;
    if !item.is_object() {
        return Err(STORAGE.into());
    }
    item["id"] = row.get::<_, String>("item_id").map_err(storage)?.into();
    item["revision"] = row.get::<_, i64>("revision").map_err(storage)?.into();
    item["state"] = row.get::<_, String>("state").map_err(storage)?.into();
    if row.get::<_, bool>("local_only").map_err(storage)? {
        item["access"] = "localOnly".into();
    }
    Ok(item)
}

/// The shared snapshot has no trusted transport parameter: never expose local
/// items by default. A trusted on-host UI may opt into the local projection.
pub(crate) fn snapshot(db: &Connection, project_id: &str) -> Result<Value, String> {
    snapshot_for_ui(db, project_id, false)
}

pub(crate) fn snapshot_for_ui(
    db: &Connection,
    project_id: &str,
    include_local: bool,
) -> Result<Value, String> {
    if project_id.is_empty() {
        return Ok(json!({"memories":[]}));
    }
    // Show the editable head, including scheduled revisions. The effective
    // revision for handoff is selected separately with two time boundaries.
    let mut statement = db
        .prepare(
            "SELECT item_id, revision, local_only, body,
            CASE WHEN state='active' AND valid_until<=unixepoch('subsec')*1000
                 THEN 'stale' ELSE state END AS state
         FROM council_memory_versions v
         WHERE project_id=? AND body IS NOT NULL AND (? OR local_only=0)
           AND NOT EXISTS (SELECT 1 FROM council_memory_versions n
               WHERE n.project_id=v.project_id AND n.item_id=v.item_id AND n.revision>v.revision)
         ORDER BY recorded_at DESC, item_id",
        )
        .map_err(storage)?;
    let mut rows = statement
        .query(params![project_id, include_local])
        .map_err(storage)?;
    let mut memories = Vec::new();
    while let Some(row) = rows.next().map_err(storage)? {
        memories.push(project_item(row)?);
    }
    Ok(json!({"memories":memories}))
}
