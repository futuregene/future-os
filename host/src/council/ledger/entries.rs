use super::*;

#[cfg(test)]
pub(super) fn list(db: &Connection) -> Result<Vec<Value>> {
    read(db, None)
}

const BASE:&str="SELECT id,revision,kind,title,body,updated_at_ms,status,pinned,seen,folded,
                project_id,session_id,run_id,acceptance,evidence,build_id,source_id FROM council_entries";
pub(in crate::council) fn window(
    db: &Connection,
    project: &str,
    page: usize,
    sessions: &[Value],
) -> Result<(Vec<Value>, bool)> {
    // Preserve exact parent context and unsettled writes, even if the corresponding
    // entry has fallen off the requested history page. Never page the authority.
    const SIZE: usize = 40;
    let offset = page * SIZE;
    let mut rows = if project.is_empty() {
        run(
            db,
            " ORDER BY updated_at_ms DESC,rowid DESC LIMIT ? OFFSET ?",
            params![(SIZE + 1) as i64, offset as i64],
        )?
    } else {
        run(
            db,
            " WHERE project_id=? ORDER BY updated_at_ms DESC,rowid DESC LIMIT ? OFFSET ?",
            params![project, (SIZE + 1) as i64, offset as i64],
        )?
    };
    let more = rows.len() > SIZE;
    rows.truncate(SIZE);
    let runs = Value::Array(
        sessions
            .iter()
            .filter(|s| {
                matches!(
                    s["status"].as_str(),
                    Some("waiting" | "running" | "approval")
                ) && s["runId"].is_string()
            })
            .map(|s| s["runId"].clone())
            .collect(),
    );
    let extra = run(db," WHERE rowid IN (
          SELECT rowid FROM council_entries WHERE kind='work' AND run_id IN (SELECT value FROM json_each(?1))
          UNION SELECT rowid FROM council_entries WHERE status IN ('pending','unknown')
          UNION SELECT rowid FROM (SELECT rowid FROM council_entries WHERE pinned=1 AND folded=0 AND (?2='' OR project_id=?2) ORDER BY updated_at_ms DESC,rowid DESC LIMIT 16)
          UNION SELECT rowid FROM (SELECT rowid FROM council_entries WHERE ?3=0 AND status IN ('delivered','verified') AND seen=0 AND folded=0 AND (?2='' OR project_id=?2) ORDER BY updated_at_ms DESC,rowid DESC LIMIT 4)
          UNION SELECT rowid FROM (SELECT rowid FROM council_entries WHERE ?3=0 AND status IN ('delivered','verified') AND seen=1 AND folded=0 AND (?2='' OR project_id=?2) ORDER BY updated_at_ms DESC,rowid DESC LIMIT 4)
          UNION SELECT rowid FROM (SELECT rowid FROM council_entries WHERE ?3=0 AND kind='result' AND status='saved' AND folded=0 AND (?2='' OR project_id=?2) ORDER BY updated_at_ms DESC,rowid DESC LIMIT 4)
          ) ORDER BY updated_at_ms DESC,rowid DESC",params![runs.to_string(),project,page as i64])?;
    let mut ids = rows
        .iter()
        .map(|r| r["id"].to_string())
        .collect::<std::collections::HashSet<_>>();
    rows.extend(
        extra
            .into_iter()
            .filter(|r| ids.insert(r["id"].to_string())),
    );
    // A saved excerpt never loses its exact work just because the page cut
    // through the pair. Do not substitute a nearby job from the same thread.
    let parents: Vec<_> = rows
        .iter()
        .filter(|r| r["kind"] == "result")
        .filter_map(|r| r["sourceId"].as_str())
        .collect();
    if !parents.is_empty() {
        let related=run(db," WHERE kind='work' AND (id IN (SELECT value FROM json_each(?1)) OR source_id IN (SELECT value FROM json_each(?1))) ORDER BY updated_at_ms DESC,rowid DESC", params![json!(parents).to_string()])?;
        rows.extend(
            related
                .into_iter()
                .filter(|r| ids.insert(r["id"].to_string())),
        );
    }
    Ok((rows, more))
}

pub(in crate::council) fn read(db: &Connection, only: Option<&str>) -> Result<Vec<Value>> {
    let (clause, args) = match only {
        Some(id) => (" WHERE id=?1", Some(id)),
        None => (" ORDER BY updated_at_ms DESC,rowid DESC", None),
    };
    run(db, clause, rusqlite::params_from_iter(args))
}

fn run(db: &Connection, clause: &str, args: impl rusqlite::Params) -> Result<Vec<Value>> {
    let mut stmt = db
        .prepare_cached(&format!("{BASE}{clause}"))
        .map_err(storage)?;
    let rows = stmt
        .query_map(args, |r| {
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
    // An empty project ID only matches a genuinely unscoped entry. Generated
    // reply excerpts belong to their work; feedback is a user report and must
    // still block removal instead of disappearing silently.
    let rev = revision(request)?;
    tx.execute(
        "DELETE FROM council_entries WHERE source_id=?1 AND kind='result' AND status='saved'
         AND EXISTS (SELECT 1 FROM council_entries WHERE id=?1 AND revision=?2
             AND coalesce(project_id,'')=?3 AND status NOT IN ('pending','unknown'))",
        params![entry, rev, project],
    )
    .map_err(storage)?;
    changed(
        tx.execute(
            "DELETE FROM council_entries WHERE id=?1 AND revision=?2 AND coalesce(project_id,'')=?3
         AND status NOT IN ('pending','unknown')
         AND NOT EXISTS (SELECT 1 FROM council_entries WHERE source_id=?1)",
            params![entry, rev, project],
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
