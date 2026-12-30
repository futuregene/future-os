use super::*;
use sha2::{Digest, Sha256};

fn receipt(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let mut item = json!({"requestId":row.get::<_,String>(0)?,"status":row.get::<_,String>(1)?});
    for (i, key) in ["sessionId", "runId", "entryId", "detail"]
        .iter()
        .enumerate()
    {
        if let Some(value) = row.get::<_, Option<String>>(i + 2)? {
            item[key] = value.into();
        }
    }
    Ok(item)
}

pub(in crate::council) fn list(db: &Connection) -> Result<Vec<Value>> {
    // Keep unresolved sends visible even after many unrelated local edits.
    // Older settled receipts remain addressable by request ID.
    let mut stmt = db
        .prepare(
            "WITH recent AS (SELECT rowid AS seq FROM council_requests ORDER BY rowid DESC LIMIT 200),
                  unresolved AS (SELECT r.rowid AS seq FROM council_receipts
                                 JOIN council_requests r ON r.receipt_id=request_id
                                 WHERE status IN ('pending','unknown'))
             SELECT id,status,session_id,run_id,entry_id,detail FROM council_requests r
             JOIN council_receipts ON r.receipt_id=request_id
             WHERE r.rowid IN (SELECT seq FROM recent UNION SELECT seq FROM unresolved)
             ORDER BY r.rowid DESC",
        )
        .map_err(storage)?;
    let rows = stmt.query_map([], receipt).map_err(storage)?;
    rows.collect::<rusqlite::Result<_>>().map_err(storage)
}

/// Internal reconciliation always uses the original agent-facing request ID.
pub(crate) fn lookup(db: &Connection, request_id: &str) -> Result<Option<Value>> {
    db.query_row(
        "SELECT request_id,status,session_id,run_id,entry_id,detail FROM council_receipts
         JOIN council_requests ON receipt_id=request_id WHERE id=?",
        [request_id],
        receipt,
    )
    .optional()
    .map_err(storage)
}

// The agent sees only the canonical request ID. The client must instead see
// its own ID, even if another device won the race with the same answer.
fn replay(db: &Connection, key: &str) -> Result<Option<Value>> {
    let mut projection = lookup(db, key)?.ok_or(STORAGE)?;
    projection["requestId"] = key.into();
    Ok(Some(projection))
}

/// Pre-marker clients sent these standard standalone work forms. Only recognize
/// an exact receipt for the visible body, never infer origin from a project name
/// or a similar chat. Other historical forms still need explicit scope.
pub(in crate::council) fn global_submit(text: &str, stored: &[u8]) -> Result<bool> {
    let mut request =
        json!({"op":"submit", "intent":"delegate", "phase":"implement", "accept":"", "text":text});
    if fingerprint(&request)? == stored {
        return Ok(true);
    }
    request["involvement"] = "delegate".into();
    Ok(fingerprint(&request)? == stored)
}

// Pre-marker bundles did not let the user choose the reviewer. A model name
// or a matching limit alone is not proof: explicit model grants stay pinned.
pub(in crate::council) fn initial_automation(db: &Connection) -> Result<bool> {
    let digest = fingerprint(&json!({"op":"enable","enabled":true,"automationDefaults":true}))?;
    // If that first activation had no catalogue, a manual grant could
    // still have been the first revision. It is not ours to reassign.
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM council_requests q JOIN council_receipts r ON r.request_id=q.receipt_id
          WHERE q.rowid=(SELECT min(rowid) FROM council_requests) AND q.fingerprint=? AND r.status='saved')
          AND NOT EXISTS(SELECT 1 FROM council_receipts WHERE operation='setReviewPolicy' AND status='saved')",
        [digest],
        |r| r.get(0),
    ).map_err(storage)
}

fn fingerprint(request: &Value) -> Result<Vec<u8>> {
    let mut payload = request.clone();
    let fields = payload.as_object_mut().ok_or(INVALID)?;
    // The ID is independently unique. Compare answer content across devices
    // even when they generated different IDs and arrived at different times.
    fields.remove("requestId");
    fields.remove("nowMs");
    // The host checks the current login handle before opening this account's
    // database. Rotating that handle on restart must not orphan a receipt.
    fields.remove("scopeId");
    payload.sort_all_objects();
    Ok(Sha256::digest(payload.to_string().as_bytes()).to_vec())
}

/// Only None grants permission to proceed. The first statement claims the
/// writer before reading, including in a deferred transaction. Neither a
/// process restart nor an inconclusive dispatch releases an answer claim.
pub(crate) fn reserve(tx: &Transaction<'_>, request: &Value) -> Result<Option<Value>> {
    let key = id(request, "requestId")?;
    let op = id(request, "op")?;
    let digest = fingerprint(request)?;
    let fresh = tx
        .execute(
            "INSERT INTO council_requests(id,fingerprint,receipt_id) VALUES (?1,?2,?1)
         ON CONFLICT(id) DO NOTHING",
            params![key, digest],
        )
        .map_err(storage)?;
    if fresh == 0 {
        let matches: bool = tx
            .query_row(
                "SELECT fingerprint=? FROM council_requests WHERE id=?",
                params![digest, key],
                |r| r.get(0),
            )
            .map_err(storage)?;
        if !matches {
            return Err(CONFLICT.into());
        }
        return replay(tx, key);
    }
    let (session, question) = match op {
        "answer" => (
            Some(id(request, "sessionId")?),
            Some(id(request, "questionId")?),
        ),
        "submit" => (optional_id(request, "sessionId")?, None),
        _ => (None, None),
    };
    let inserted = tx.execute(
        "INSERT INTO council_receipts(request_id,operation,session_id,question_id) VALUES (?,?,?,?)
         ON CONFLICT(session_id,question_id) DO NOTHING",
        params![key, op, session, question],
    ).map_err(storage)?;
    if inserted == 1 {
        return Ok(None);
    }
    // Alias a duplicate answer to its original request, not a stale copy of
    // the status. A later reconciliation is visible through either ID.
    let original: String = tx
        .query_row(
            "SELECT request_id FROM council_receipts JOIN council_requests ON id=request_id
         WHERE session_id=? AND question_id=? AND fingerprint=?",
            params![session, question, digest],
            |r| r.get(0),
        )
        .optional()
        .map_err(storage)?
        .ok_or(CONFLICT)?;
    tx.execute(
        "UPDATE council_requests SET receipt_id=? WHERE id=?",
        [&original, key],
    )
    .map_err(storage)?;
    replay(tx, key)
}

fn binding<'a>(prior: &'a Value, incoming: &'a Value, field: &str) -> Result<Option<&'a str>> {
    let old = optional_id(prior, field)?;
    let new = optional_id(incoming, field)?;
    if old.is_some() && new.is_some() && old != new {
        return Err(CONFLICT.into());
    }
    Ok(old.or(new))
}

pub(crate) fn settle(tx: &Transaction<'_>, incoming: &Value) -> Result<()> {
    let key = id(incoming, "requestId")?;
    let status = id(incoming, "status")?;
    let prior = lookup(tx, key)?.ok_or(NOT_FOUND)?;
    if prior["requestId"] != key {
        return Err(CONFLICT.into());
    }
    let from = id(&prior, "status")?;
    if from != status
        && !matches!(
            (from, status),
            ("saved", "pending" | "accepted" | "unknown" | "rejected")
                | ("pending", "accepted" | "unknown" | "rejected")
                | ("unknown", "accepted" | "rejected")
        )
    {
        return Err(CONFLICT.into());
    }
    let session = binding(&prior, incoming, "sessionId")?;
    let run = binding(&prior, incoming, "runId")?;
    let entry = binding(&prior, incoming, "entryId")?;
    let detail = incoming
        .get("detail")
        .map(|_| field(incoming, "detail", 512))
        .transpose()?;
    if status == "accepted" && (session.is_none() || run.is_none()) {
        return Err(INVALID.into());
    }
    if from == status && matches!(status, "accepted" | "rejected") {
        return Ok(());
    }
    let detail = if from == status {
        detail.or_else(|| prior["detail"].as_str())
    } else {
        detail
    };
    changed(tx.execute(
        "UPDATE council_receipts SET status=?,session_id=?,run_id=?,entry_id=?,detail=? WHERE request_id=? AND status=?",
        params![status,session,run,entry,detail,key,from]
    ).map_err(storage)?)?;
    // A proven pre-admission rejection did not consume the question. Preserve
    // its request/receipt for replay, but allow an explicit corrected answer
    // under a fresh id. Never release an uncertain or accepted claim.
    if status == "rejected" && from != "unknown" {
        tx.execute("UPDATE council_receipts SET question_id=NULL WHERE request_id=? AND operation='answer'", [key]).map_err(storage)?;
    }
    // Do not translate 'accepted' into delivered, or an uncertain result into a
    // failure. Only the original submission can update this work's dispatch.
    if status != "saved" {
        let next = if status == "rejected" {
            "failed"
        } else {
            status
        };
        tx.execute(
            "UPDATE council_entries SET status=?1,session_id=?2,run_id=?3,revision=revision+1,
             updated_at_ms=max(updated_at_ms,CAST(unixepoch('subsec')*1000 AS INTEGER)),seen=0
             WHERE request_id=?4 AND status IN ('saved','pending','unknown')
             AND (status<>?1 OR session_id IS NOT ?2 OR run_id IS NOT ?3)",
            params![next, session, run, key],
        )
        .map_err(storage)?;
    }
    Ok(())
}
