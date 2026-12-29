//! One explicit project creation, one reservation. Agent rows come from the
//! host probe, never the request; project bindings are read under the write lock.
use super::*;

// The confirmed set is probed from the first catalogue page. Untracked
// sessions share its one presence batch, so keep the whole selection in it.
pub(super) const MAX_MEMBERS: usize = future_rpc::session_deletion::MAX_DELETE_SESSIONS;

pub(super) fn selection(req: &Value) -> Result<Vec<(&str, &str)>> {
    field(req, "name")?;
    let rows = req["sessions"]
        .as_array()
        .filter(|rows| (1..=MAX_MEMBERS).contains(&rows.len()))
        .ok_or(INVALID)?;
    let mut seen = std::collections::HashSet::new();
    let mut selected = Vec::with_capacity(rows.len());
    for row in rows {
        let id = field(row, "id")?;
        if !gateway::key_ok(id) || !seen.insert(id) {
            return Err(INVALID.into());
        }
        selected.push((id, field(row, "stamp")?));
    }
    Ok(selected)
}

// Only the explicit, generation-bound review path can use a file-only
// version. Do not publish it in the live session list: that would make an
// unrestricted conversation look resumable to older clients.
pub(super) async fn probe(ids: &[String], req: &Value) -> Result<Vec<Value>> {
    let mut rows = gateway::sessions_for(ids).await?;
    if req["op"] == "createFromSessions" && req["generation"].is_string() {
        for (id, expected) in selection(req)? {
            if !expected.starts_with("file_") {
                continue;
            }
            let Some(row) = rows
                .iter_mut()
                .find(|s| s["id"] == id && s["submitStamp"].is_null())
            else {
                continue;
            };
            if let Some((_, Some(stamp), _)) = gateway::history::verify(id).await? {
                row["submitStamp"] = stamp.into();
            }
        }
    }
    Ok(rows)
}

pub(super) fn apply(tx: &Transaction<'_>, req: &Value, probed: &[Value]) -> Result<Value> {
    let selected = selection(req)?;
    let name = field(req, "name")?.trim();
    let key = name.to_lowercase();
    let request = field(req, "requestId")?;
    let duties = care::snapshot(tx)?;
    let projects = ledger::membership(tx)?;
    let matching = items(&projects, "projects")?
        .iter()
        .filter(|p| {
            p["name"]
                .as_str()
                .is_some_and(|s| s.trim().to_lowercase() == key)
        })
        .collect::<Vec<_>>();
    let generation = req
        .get("generation")
        .map(|_| field(req, "generation"))
        .transpose()?;
    if generation.is_some()
        && discovery::matching::target(tx)?.is_some_and(|id| req["projectId"] != id)
    {
        return Err(CONFLICT.into());
    }
    let receipt = if req.get("projectId").is_some() {
        let id = field(req, "projectId")?;
        let [project] = matching.as_slice() else {
            return Err(CONFLICT.into());
        };
        if generation.is_none()
            || project["id"] != id
            || project["revision"] != req["projectRevision"]
            || project["paused"] != false
        {
            return Err(CONFLICT.into());
        }
        json!({"status":"saved","requestId":request,"entryId":id})
    } else {
        if !matching.is_empty() || req.get("projectRevision").is_some() {
            return Err(CONFLICT.into());
        }
        // The review generation belongs to the host. Renaming a suggested
        // project must not allow padding it with unrelated conversations.
        if let Some(generation) = generation {
            if selected.len() < discovery::minimum(tx, generation)? {
                return Err(INVALID.into());
            }
            let ids = selected.iter().map(|(id, _)| *id).collect::<Vec<_>>();
            let same_batch: bool = tx.query_row(
                "SELECT count(*)=?1 AND count(DISTINCT position)=1 FROM council_suggested_streams
                   WHERE session IN (SELECT value FROM json_each(?2))",
                rusqlite::params![ids.len() as i64,json!(ids).to_string()],|r| r.get(0)).map_err(storage)?;
            if !same_batch {
                return Err("COUNCIL_STALE".into());
            }
        }
        ledger::apply(
            tx,
            &json!({"op":"saveProject", "requestId":request,"name":name,"description":"","goal":"","brief":"","paused":false}),
        )?
    };
    for (id, stamp) in selected {
        let mut row = by_id(probed, id)?.clone();
        if !matches!(
            row["status"].as_str(),
            Some("idle" | "completed" | "failed")
        ) || !row["question"].is_null()
        {
            return Err("COUNCIL_STALE".into());
        }
        // Recompute the exact snapshot stamp, including the membership epoch.
        // A move away and back must invalidate even an otherwise idle session.
        binding::project(tx, std::slice::from_mut(&mut row))?;
        if row["submitStamp"] != stamp {
            return Err("COUNCIL_STALE".into());
        }
        check_duty(&duties, id)?;
        dispatch::check_confirmed(tx, id, request)?;
        // The ledger compares against actual membership before writing, even
        // if the caller supplied a valid stamp from an already-owned session.
        ledger::apply(
            tx,
            &json!({"op":"assign","requestId":request,"sessionId":id,
            "projectId":receipt["entryId"],"previousProjectId":null}),
        )?;
        if let Some(generation) = generation {
            let tags =
                discovery::suggested(tx, generation, id, req.get("projectId").map(|_| name))?;
            workstreams::suggest(tx, field(&receipt, "entryId")?, id, &tags)?;
        }
    }
    Ok(receipt)
}
