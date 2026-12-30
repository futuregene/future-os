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
            WHERE operation IN ('saveProject','createFromSessions');",
    )
    .map_err(storage)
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

pub(super) fn project(_db: &Connection, view: &mut Value) -> Result<()> {
    let duties = items(view, "duties")?;
    let mut permitted = Vec::new();
    for (index, p) in items(view, "projects")?.iter().enumerate() {
        let id = field(p, "id")?;
        if !duty_blocked(duties, id, items(p, "sessionIds")?) {
            permitted.push(index);
        }
    }
    for index in permitted {
        view["projects"][index]["detachable"] = true.into();
    }
    view["canDismissSuggestions"] = true.into();
    view["canDismissMultipleSuggestions"] = true.into();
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
        // DELETE fires the normal binding epoch, page and learning
        // triggers. Keep the revision intact until the ledger's final CAS.
        if tx
            .execute("DELETE FROM council_memberships WHERE project_id=?", [pid])
            .map_err(storage)?
            != members.len()
        {
            return Err(CONFLICT.into());
        }
        // Deleting a project keeps its conversations, results and project chat.
        // Entries and chat messages become global records instead of being
        // cascaded away with the project grouping.
        tx.execute(
            "UPDATE council_entries SET project_id=NULL WHERE project_id=?",
            [pid],
        )
        .map_err(storage)?;
        tx.execute(
            "UPDATE council_chat_messages SET project_id=NULL WHERE project_id=?",
            [pid],
        )
        .map_err(storage)?;
        tx.execute("DELETE FROM council_binding_context WHERE project=?", [pid])
            .map_err(storage)?;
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
    let names = if req["op"] == "dismissSuggestions" {
        validate(req, &["generation", "names"])?;
        req["names"]
            .as_array()
            .filter(|a| !a.is_empty())
            .ok_or(INVALID)?
            .as_slice()
    } else {
        validate(req, &["generation", "name"])?;
        std::slice::from_ref(&req["name"])
    };
    let mut subjects = HashSet::new();
    for name in names {
        if !subjects.insert(field_text(name)?.trim().to_lowercase()) {
            return Err(INVALID.into());
        }
    }
    suggestions::dismiss(tx, field(req, "generation")?, &subjects)?;
    Ok(json!({"requestId":req["requestId"],"status":"saved"}))
}
