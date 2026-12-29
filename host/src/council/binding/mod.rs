//! The Agent revision identifies a turn, not the Council scope in which it was
//! shown. Only the Agent gets the raw revision back. Reminders, claims and drafts
//! all use the same opaque, account-local version shown by the host.

use super::{field, now, storage, Result, SCOPE, STORAGE};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

#[cfg(test)]
mod tests;

const STALE: &str = "COUNCIL_STALE";
const BLOCKED: &str = "COUNCIL_MEMORY_BLOCKED";

pub(super) fn init(db: &Connection) -> Result<()> {
    let tx = db.unchecked_transaction().map_err(storage)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS council_binding_meta(
            singleton INTEGER PRIMARY KEY CHECK(singleton=1), salt BLOB NOT NULL);
         CREATE TABLE IF NOT EXISTS council_binding_epochs(
            session TEXT PRIMARY KEY NOT NULL, epoch INTEGER NOT NULL CHECK(typeof(epoch)='integer'));
         CREATE TABLE IF NOT EXISTS council_binding_context(
            session TEXT PRIMARY KEY NOT NULL, project TEXT, epoch INTEGER NOT NULL, memory BLOB);
         CREATE TRIGGER IF NOT EXISTS council_binding_insert AFTER INSERT ON council_memberships BEGIN
            INSERT INTO council_binding_epochs VALUES(NEW.session_id,1)
                ON CONFLICT(session) DO UPDATE SET epoch=epoch+1;
         END;
         CREATE TRIGGER IF NOT EXISTS council_binding_delete AFTER DELETE ON council_memberships BEGIN
            INSERT INTO council_binding_epochs VALUES(OLD.session_id,1)
                ON CONFLICT(session) DO UPDATE SET epoch=epoch+1;
         END;
         CREATE TRIGGER IF NOT EXISTS council_binding_update AFTER UPDATE ON council_memberships BEGIN
            INSERT INTO council_binding_epochs VALUES(NEW.session_id,1)
                ON CONFLICT(session) DO UPDATE SET epoch=epoch+1;
            INSERT INTO council_binding_epochs SELECT OLD.session_id,1 WHERE OLD.session_id<>NEW.session_id
                ON CONFLICT(session) DO UPDATE SET epoch=epoch+1;
         END;",
    )
    .map_err(storage)?;
    // Do not infer the context of an old send from today's membership. The
    // pre-migration ledger has no trustworthy epoch or memory-use watermark.
    let first = tx
        .execute(
            "INSERT OR IGNORE INTO council_binding_meta VALUES(1,randomblob(32))",
            [],
        )
        .map_err(storage)?;
    if first == 1 {
        tx.execute(
            "INSERT OR IGNORE INTO council_binding_context(session,epoch)
             SELECT session_id,-1 FROM council_receipts WHERE session_id IS NOT NULL
             AND operation IN ('submit','answer') AND status IN ('pending','unknown','accepted')",
            [],
        )
        .map_err(storage)?;
    }
    tx.commit().map_err(storage)
}

struct Binding {
    salt: Vec<u8>,
    project: Option<String>,
    epoch: i64,
    revision: i64,
}

fn current(db: &Connection, session: &str) -> Result<Binding> {
    // Never delete epoch tombstones: None -> A -> None must not revive a draft.
    db.query_row(
        "SELECT b.salt,m.project_id,coalesce(e.epoch,0),coalesce(p.revision,0)
         FROM council_binding_meta b
         LEFT JOIN council_memberships m ON m.session_id=?1
         LEFT JOIN council_binding_epochs e ON e.session=?1
         LEFT JOIN council_memory_projects p ON p.project_id=m.project_id
         WHERE b.singleton=1",
        [session],
        |r| {
            Ok(Binding {
                salt: r.get(0)?,
                project: r.get(1)?,
                epoch: r.get(2)?,
                revision: r.get(3)?,
            })
        },
    )
    .map_err(storage)
}

#[derive(Default)]
struct Memory {
    stamp: [u8; 32],
    blocked: bool,
}

/// No work/phase or item-use manifest is available on an answer. Conservatively
/// cover all effective required or potentially shared versions in the project.
/// No bodies are read. Auto-captured, local-only candidates never entered the
/// prompt and must not permanently quarantine a session on every verdict.
fn memory(db: &Connection, project: Option<&str>, at: i64) -> Result<Memory> {
    let Some(project) = project else {
        return Ok(Memory::default());
    };
    let mut stmt = db.prepare(
        "SELECT v.item_id,v.revision,v.required,v.state='active' AND v.local_only=0 AND v.body IS NOT NULL
         FROM council_memory_versions v
         WHERE v.project_id=?1 AND v.recorded_at<=?2 AND v.valid_from<=?2
           AND NOT EXISTS (SELECT 1 FROM council_memory_versions n
               WHERE n.project_id=v.project_id AND n.item_id=v.item_id AND n.revision>v.revision
                 AND n.recorded_at<=?2 AND n.valid_from<=?2)
           AND (v.valid_until IS NULL OR ?2<v.valid_until)
           AND (v.required OR (v.state='active' AND v.local_only=0))
         ORDER BY v.item_id",
    ).map_err(storage)?;
    let mut rows = stmt.query(params![project, at]).map_err(storage)?;
    let mut hash = Sha256::new();
    let mut blocked = false;
    while let Some(row) = rows.next().map_err(storage)? {
        let id: String = row.get(0).map_err(storage)?;
        let revision: i64 = row.get(1).map_err(storage)?;
        let required: bool = row.get(2).map_err(storage)?;
        let available: bool = row.get(3).map_err(storage)?;
        blocked |= required && !available;
        hash.update(json!([id, revision, required, available]).to_string());
    }
    Ok(Memory {
        stamp: hash.finalize().into(),
        blocked,
    })
}

impl Binding {
    fn encode(&self, session: &str, raw: &str, memory: &Memory) -> String {
        let key = json!([
            "council-question-v1",
            session,
            raw,
            self.project,
            self.epoch,
            self.revision
        ]);
        let digest = Sha256::new()
            .chain_update(key.to_string())
            .chain_update(memory.stamp)
            .chain_update(&self.salt)
            .finalize();
        format!("{raw}.{digest:x}")
    }

    fn check_context(&self, db: &Connection, session: &str, context: &Memory) -> Result<()> {
        let prior = db
            .query_row(
                "SELECT project IS ?2 AND epoch=?3, memory IS ?4
                 FROM council_binding_context WHERE session=?1",
                params![session, self.project, self.epoch, context.stamp.as_slice()],
                |r| Ok((r.get::<_, bool>(0)?, r.get::<_, bool>(1)?)),
            )
            .optional()
            .map_err(storage)?;
        match prior {
            Some((false, _)) => Err(SCOPE.into()),
            Some((_, false)) => Err(BLOCKED.into()),
            _ => Ok(()),
        }
    }
}

/// Called inside the same read transaction as the project membership list.
pub(super) fn project(db: &Connection, sessions: &mut [Value]) -> Result<()> {
    let at = now();
    let mut cache = HashMap::new();
    for row in sessions {
        for key in ["submitStamp", "assignStamp"] {
            if let Some(raw) = row[key].as_str() {
                let session = field(row, "id")?;
                let scope = current(db, session)?;
                row[key] = scope.encode(session, raw, &Memory::default()).into();
            }
        }
        if row["question"].is_null() {
            continue;
        }
        let session = field(row, "id")?;
        let raw = field(&row["question"], "id")?;
        let scope = current(db, session)?;
        let context = match cache.entry(scope.project.clone()) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(memory(db, scope.project.as_deref(), at)?)
            }
        };
        let id = scope.encode(session, raw, context);
        if id.len() > 512 {
            return Err(STORAGE.into());
        }
        row["question"]["id"] = id.into();
    }
    Ok(())
}

/// A composer must name the binding the user actually saw. Never fill an
/// unassigned draft with instructions from a newly assigned project.
pub(super) fn submit_stamp(db: &Connection, req: &Value) -> Result<Option<String>> {
    if req["op"] != "submit" || req.get("sessionId").is_none() {
        return Ok(None);
    }
    let session = field(req, "sessionId")?;
    let stamp = req["sessionStamp"].as_str().ok_or(STALE)?;
    let (raw, _) = stamp.rsplit_once('.').ok_or(STALE)?;
    let scope = current(db, session)?;
    if raw.starts_with("file_")
        || scope.project.as_deref() != req["projectId"].as_str()
        || scope.encode(session, raw, &Memory::default()) != stamp
    {
        return Err(STALE.into());
    }
    Ok(Some(raw.to_owned()))
}

/// Validate against server state, never client-provided project/epoch values.
/// Keep the original for ledger replay and for the final transactional recheck.
pub(super) fn check(db: &Connection, req: &Value) -> Result<Value> {
    if !matches!(req["op"].as_str(), Some("answer" | "snooze")) {
        return Ok(req.clone());
    }
    let session = field(req, "sessionId")?;
    let id = field(req, "questionId")?;
    let (raw, _) = id.rsplit_once('.').ok_or(STALE)?;
    let scope = current(db, session)?;
    let context = memory(db, scope.project.as_deref(), now())?;
    if scope.encode(session, raw, &context) != id {
        return Err(STALE.into());
    }
    if req["op"] == "answer" {
        if context.blocked {
            return Err(BLOCKED.into());
        }
        // Refreshing the question cannot clean earlier Agent turns. Refuse a
        // known-contaminated continuation before making a new durable claim.
        scope.check_context(db, session, &context)?;
    }
    let mut decoded = req.clone();
    decoded["questionId"] = raw.into();
    Ok(decoded)
}

/// Final guard for BOTH answers and plain submissions. Pin the first possible
/// disclosure, not the most recent one. Even an ambiguous RPC can leave earlier
/// project context in Agent history; only a clean session can cross this fence.
pub(super) fn history(tx: &Transaction<'_>, session: &str, project: Option<&str>) -> Result<()> {
    let scope = current(tx, session)?;
    if project != scope.project.as_deref() {
        return Err(SCOPE.into());
    }
    let context = memory(tx, project, now())?;
    tx.execute(
        "INSERT INTO council_binding_context(session,project,epoch,memory) VALUES(?,?,?,?)
         ON CONFLICT(session) DO NOTHING",
        params![session, project, scope.epoch, context.stamp.as_slice()],
    )
    .map_err(storage)?;
    scope.check_context(tx, session, &context)
}
