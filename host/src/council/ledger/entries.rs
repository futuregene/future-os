use super::*;

pub(super) fn list(db: &Connection) -> Result<Vec<Value>> {
    read(db, None)
}

pub(in crate::council) fn read(db: &Connection, only: Option<&str>) -> Result<Vec<Value>> {
    const BASE:&str="SELECT id,revision,kind,title,body,updated_at_ms,status,pinned,seen,folded,
                project_id,session_id,run_id,acceptance,evidence,build_id,source_id FROM council_entries";
    let (clause, args) = match only {
        Some(id) => (" WHERE id=?1", Some(id)),
        None => (" ORDER BY updated_at_ms DESC,rowid DESC", None),
    };
    let mut stmt = db
        .prepare_cached(&format!("{BASE}{clause}"))
        .map_err(storage)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(args), |r| {
            let mut item = json!({
                "id": r.get::<_, String>(0)?,
                "revision": r.get::<_, i64>(1)?,
                "kind": r.get::<_, String>(2)?,
                "title": r.get::<_, String>(3)?,
                "text": r.get::<_, String>(4)?,
                "updatedAtMs": r.get::<_, i64>(5)?,
                "status": r.get::<_, String>(6)?,
                "pinned": r.get::<_, bool>(7)?,
                "seen": r.get::<_, bool>(8)?,
                "folded": r.get::<_, bool>(9)?
            });
            let optional = [
                "projectId",
                "sessionId",
                "runId",
                "accept",
                "evidence",
                "buildId",
                "sourceId",
            ];
            for (i, key) in optional.iter().enumerate() {
                if let Some(value) = r.get::<_, Option<String>>(10 + i)? {
                    item[key] = value.into();
                }
            }
            Ok(item)
        })
        .map_err(storage)?;
    rows.collect::<rusqlite::Result<_>>().map_err(storage)
}

fn text<'a>(request: &'a Value, key: &str) -> Result<&'a str> {
    let value = field(request, key, TEXT_LIMIT)?;
    if value.trim().is_empty() {
        return Err(INVALID.into());
    }
    Ok(value)
}

fn title(body: &str) -> String {
    body.trim()
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(80)
        .collect()
}

fn create(tx: &Transaction<'_>, request: &Value, now: i64, work: bool) -> Result<String> {
    let project = optional_id(request, "projectId")?;
    let body = text(request, "text")?;
    let entry = Uuid::new_v4().to_string();
    if let Some(project) = project {
        let paused: bool = tx
            .query_row(
                "SELECT paused FROM council_projects WHERE id=?",
                [project],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage)?
            .ok_or(NOT_FOUND)?;
        if work && paused {
            return Err("COUNCIL_PAUSED".into());
        }
    }
    if work {
        // The host can fill in the resolved project after reserving the
        // original input. Bind the work before making an external call.
        let key = id(request, "requestId")?;
        let session = optional_id(request, "sessionId")?;
        let acceptance = text(request, "accept")?;
        if !matches!(id(request, "intent")?, "explore" | "delegate")
            || !matches!(id(request, "phase")?, "plan" | "implement" | "review")
        {
            return Err(INVALID.into());
        }
        changed(
            tx.execute(
                "UPDATE council_receipts SET entry_id=?1,session_id=coalesce(session_id,?2)
             WHERE request_id=?3 AND operation='submit' AND status IN ('saved','pending')
             AND entry_id IS NULL AND (session_id IS NULL OR session_id=?2)",
                params![entry, session, key],
            )
            .map_err(storage)?,
        )?;
        tx.execute(
            "INSERT INTO council_entries(id,project_id,session_id,request_id,kind,title,body,updated_at_ms,status,acceptance)
             SELECT ?1,?2,session_id,request_id,'work',?3,?4,?5,status,?6 FROM council_receipts WHERE request_id=?7",
            params![entry,project,title(body),body,now,acceptance,key]
        ).map_err(storage)?;
    } else {
        if id(request, "kind")? != "idea" {
            return Err(INVALID.into());
        }
        tx.execute("INSERT INTO council_entries(id,project_id,kind,title,body,updated_at_ms) VALUES (?,?,'idea',?,?,?)",
            params![entry,project,title(body),body,now]).map_err(storage)?;
    }
    Ok(entry)
}

fn mark(tx: &Transaction<'_>, request: &Value) -> Result<String> {
    let entry = id(request, "id")?;
    let flag = |key| {
        request
            .get(key)
            .map(|v| v.as_bool().ok_or(INVALID))
            .transpose()
    };
    let (seen, pinned, folded) = (flag("seen")?, flag("pinned")?, flag("folded")?);
    if seen.is_none() && pinned.is_none() && folded.is_none() {
        return Err(INVALID.into());
    }
    // Attention state changes neither the delivery state nor the time of
    // the last substantive update (which would move the card under the user).
    changed(tx.execute(
        "UPDATE council_entries SET seen=coalesce(?,seen),pinned=coalesce(?,pinned),folded=coalesce(?,folded),revision=revision+1
         WHERE id=? AND revision=?", params![seen,pinned,folded,entry,revision(request)?]
    ).map_err(storage)?)?;
    Ok(entry.into())
}

fn resolve(tx: &Transaction<'_>, request: &Value, now: i64) -> Result<String> {
    let entry = id(request, "id")?;
    let rev = revision(request)?;
    let build = id(request, "buildId")?;
    let evidence = text(request, "evidence")?;
    let outcome = id(request, "outcome")?;
    if !matches!(outcome, "delivered" | "verified" | "rework" | "failed") {
        return Err(INVALID.into());
    }
    // Only a confirmed dispatch can have an outcome. Rework may lead to a
    // new candidate, never transfer verification from one build to another.
    changed(tx.execute(
        "UPDATE council_entries SET status=?1,build_id=?2,evidence=?3,updated_at_ms=max(updated_at_ms,?4),
                revision=revision+1,seen=0
         WHERE id=?5 AND revision=?6 AND kind='work' AND run_id IS NOT NULL
           AND status IN ('accepted','delivered','verified','rework','failed')
           AND EXISTS (SELECT 1 FROM council_receipts r WHERE r.request_id=council_entries.request_id
                       AND r.status='accepted' AND r.run_id=council_entries.run_id)
           AND (?1<>'verified' OR (status='delivered' AND build_id=?2))
           AND (?1<>'rework' OR build_id IS NULL OR build_id=?2)",
        params![outcome,build,evidence,now,entry,rev]
    ).map_err(storage)?)?;
    tx.execute("INSERT INTO council_outcomes(work_id,revision,outcome,build_id,evidence,at_ms) VALUES (?,?,?,?,?,?)",
        params![entry,rev+1,outcome,build,evidence,now]).map_err(storage)?;
    Ok(entry.into())
}

fn feedback(tx: &Transaction<'_>, request: &Value, now: i64) -> Result<String> {
    let entry = Uuid::new_v4().to_string();
    let source = id(request, "sourceId")?;
    let build = id(request, "buildId")?;
    let body = text(request, "text")?;
    // Copy provenance from the exact visible result, never from the client
    // or the session's current membership. Reports do not authorize work.
    changed(tx.execute(
        "INSERT INTO council_entries(id,project_id,session_id,run_id,kind,title,body,updated_at_ms,source_id,build_id)
         SELECT ?1,project_id,session_id,run_id,'feedback',?2,?3,?4,id,build_id FROM council_entries
         WHERE id=?5 AND revision=?6 AND build_id=?7 AND kind IN ('work','result')
           AND status IN ('delivered','verified','rework')",
        params![entry,title(body),body,now,source,revision(request)?,build]
    ).map_err(storage)?)?;
    Ok(entry)
}

fn forget(tx: &Transaction<'_>, request: &Value) -> Result<String> {
    let entry = id(request, "id")?;
    let project = field(request, "projectId", 512)?;
    // An empty project ID only matches a genuinely unscoped entry. Retain
    // live dispatch facts and never silently erase dependent user reports.
    changed(
        tx.execute(
            "DELETE FROM council_entries WHERE id=?1 AND revision=?2 AND coalesce(project_id,'')=?3
         AND status NOT IN ('pending','unknown')
         AND NOT EXISTS (SELECT 1 FROM council_entries WHERE source_id=?1)",
            params![entry, revision(request)?, project],
        )
        .map_err(storage)?,
    )?;
    Ok(entry.into())
}

pub(super) fn apply(tx: &Transaction<'_>, op: &str, request: &Value) -> Result<String> {
    let now = request["nowMs"]
        .as_i64()
        .filter(|ms| (0..=9_007_199_254_740_991).contains(ms))
        .ok_or(INVALID)?;
    match op {
        "saveEntry" => create(tx, request, now, false),
        "submit" => create(tx, request, now, true),
        "mark" => mark(tx, request),
        "resolveWork" => resolve(tx, request, now),
        "feedback" => feedback(tx, request, now),
        "forgetEntry" => forget(tx, request),
        _ => Err(INVALID.into()),
    }
}
