//! Removal is a Council-only operation. A filed project is never permission to
//! delete a conversation, resolve a dispatch, or discard a chat transcript.
use super::*;
use rusqlite::{params, OptionalExtension};
use std::collections::HashSet;

mod suggestions;
#[cfg(test)]
mod tests;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE INDEX IF NOT EXISTS council_entries_by_session ON council_entries(session_id);
         CREATE INDEX IF NOT EXISTS council_review_by_session ON council_review_enrolled(session);
         CREATE INDEX IF NOT EXISTS council_review_by_project ON council_review_enrolled(project);
         CREATE INDEX IF NOT EXISTS council_project_origins ON council_receipts(entry_id)
            WHERE operation IN ('saveProject','createFromSessions');
         CREATE INDEX IF NOT EXISTS council_streams_by_position ON council_suggested_streams(position);",
    ).map_err(storage)
}

fn duty_blocked(duties: &[Value], pid: &str, members: &[Value]) -> bool {
    duties.iter().any(|d| {
        d["state"] != "ended" && (d["projectId"] == pid || members.contains(&d["sourceId"]))
    })
}

fn has_chat(db: &Connection, pid: &str) -> Result<bool> {
    db.prepare_cached("SELECT EXISTS(SELECT 1 FROM council_chat_messages WHERE project_id=?)")
        .map_err(storage)?
        .query_row([pid], |r| r.get(0))
        .map_err(storage)
}

// Never rely on a page of entries or the latest 200 receipts. Work and its
// controls can follow a session's old scope, including unscoped work. A send
// with no remaining entry may still be in flight (notably a standalone answer).
// Automatic and bulk filing do not issue per-project creation receipts. A
// first explicit save, unlike a confirmed creation from sessions, is not proof
// of filing; leave such projects on the ordinary manual unlink path.
fn filed_only(db: &Connection, pid: &str) -> Result<bool> {
    db.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM council_memberships WHERE project_id=?1)
         AND (SELECT operation FROM council_receipts WHERE entry_id=?1
              AND operation IN ('saveProject','createFromSessions') ORDER BY rowid LIMIT 1) IS NOT 'saveProject'
         AND NOT EXISTS(SELECT 1 FROM council_entries WHERE project_id=?1)
         AND NOT EXISTS(SELECT 1 FROM council_memory_projects WHERE project_id=?1 AND removed<>0)
         AND NOT EXISTS(SELECT 1 FROM council_review_policy WHERE project=?1 AND mode<>'off')
         AND NOT EXISTS(SELECT 1 FROM council_review_enrolled WHERE project=?1)
         AND NOT EXISTS(SELECT 1 FROM council_memberships m WHERE m.project_id=?1 AND (
             EXISTS(SELECT 1 FROM council_entries WHERE session_id=m.session_id)
             OR EXISTS(SELECT 1 FROM council_binding_context WHERE session=m.session_id AND project=?1)
             OR EXISTS(SELECT 1 FROM council_receipts WHERE session_id=m.session_id
                 AND operation IN ('submit','answer') AND status IN ('pending','unknown','accepted'))
             OR EXISTS(SELECT 1 FROM council_review_enrolled WHERE session=m.session_id)))",
    ).map_err(storage)?.query_row([pid], |r| r.get(0)).map_err(storage)
}

pub(super) fn project(db: &Connection, view: &mut Value) -> Result<()> {
    let duties = items(view, "duties")?;
    let mut permitted = Vec::new();
    for (index, p) in items(view, "projects")?.iter().enumerate() {
        let id = field(p, "id")?;
        if !duty_blocked(duties, id, items(p, "sessionIds")?)
            && !has_chat(db, id)?
            && filed_only(db, id)?
        {
            permitted.push(index);
        }
    }
    for index in permitted {
        view["projects"][index]["detachable"] = true.into();
    }
    view["canDismissSuggestions"] = true.into();
    Ok(())
}

fn validate(req: &Value, fields: &[&str]) -> Result<()> {
    for key in req.as_object().ok_or(INVALID)?.keys() {
        if !matches!(key.as_str(), "op" | "scopeId" | "requestId" | "nowMs")
            && !fields.contains(&key.as_str())
        {
            return Err(INVALID.into());
        }
    }
    Ok(())
}

pub(super) fn remove(tx: &Transaction<'_>, req: &Value) -> Result<Value> {
    let pid = field(req, "projectId")?;
    let duties = care::snapshot(tx)?;
    let duties = items(&duties, "duties")?;
    let mut deletion = req.clone();
    if req["op"] == "removeFiledProject" {
        validate(req, &["projectId", "revision"])?;
        let revision = req["revision"].as_i64().filter(|r| *r > 0).ok_or(INVALID)?;
        let state = ledger::membership(tx)?;
        let p = check_project(&state, pid)?;
        if p["revision"] != revision {
            return Err(CONFLICT.into());
        }
        let members = items(p, "sessionIds")?;
        if duty_blocked(duties, pid, members) {
            return Err("COUNCIL_DUTY_BLOCKED".into());
        }
        if has_chat(tx, pid)? || !filed_only(tx, pid)? {
            return Err(CONFLICT.into());
        }
        let members = members
            .iter()
            .map(|v| v.as_str().ok_or_else(|| STORAGE.to_owned()))
            .collect::<Result<HashSet<_>>>()?;
        let name = field(p, "name")?;
        let key = name.trim().to_lowercase();
        let unique = !items(&state, "projects")?.iter().any(|other| {
            other["id"] != pid
                && other["name"]
                    .as_str()
                    .is_some_and(|n| n.trim().to_lowercase() == key)
        });
        suggestions::unlink(tx, pid, unique.then_some(name), &members)?;
        // DELETE fires the normal binding epoch, page, workstream and learning
        // triggers. Keep the revision intact until the ledger's final CAS.
        if tx
            .execute("DELETE FROM council_memberships WHERE project_id=?", [pid])
            .map_err(storage)?
            != members.len()
        {
            return Err(CONFLICT.into());
        }
        deletion["op"] = "removeProject".into();
        deletion["id"] = pid.into();
    } else {
        if duty_blocked(duties, pid, &[]) {
            return Err("COUNCIL_DUTY_BLOCKED".into());
        }
        // Project chat has a cascading FK, so an apparent empty project with
        // a transcript is not empty, even when its ledger has no entries.
        if has_chat(tx, pid)? {
            return Err(CONFLICT.into());
        }
    }
    learning::apply(tx, &deletion)?;
    let receipt = ledger::apply(tx, &deletion)?;
    memory::apply(tx, &deletion)?;
    policy::apply(tx, &deletion)?;
    Ok(receipt)
}

pub(super) fn dismiss(tx: &Transaction<'_>, req: &Value) -> Result<Value> {
    validate(req, &["generation", "name"])?;
    suggestions::dismiss(tx, field(req, "generation")?, field(req, "name")?)?;
    Ok(json!({"requestId":req["requestId"],"status":"saved"}))
}
