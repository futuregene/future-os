//! A result is not a session. Only an explicit edit of one exact result can
//! start a version edge. Keep bytes in the original proof store; never copy
//! answers, transfer a verdict, or join unrelated work by title or recency.
use super::*;
use rusqlite::{params, OptionalExtension};

pub(super) const PAGES: &str = "application/vnd.futureos.pages+json";

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS council_editions(
        work TEXT PRIMARY KEY REFERENCES council_entries(id) ON DELETE CASCADE,
        series TEXT NOT NULL, number INTEGER NOT NULL CHECK(number>0),
        run TEXT NOT NULL, artifact TEXT NOT NULL, digest TEXT NOT NULL,
        title TEXT NOT NULL, mime TEXT NOT NULL, at_ms INTEGER NOT NULL,
        UNIQUE(series,number));
        CREATE TABLE IF NOT EXISTS council_edits(
        work TEXT PRIMARY KEY REFERENCES council_entries(id) ON DELETE CASCADE,
        base TEXT NOT NULL REFERENCES council_editions(work) ON DELETE CASCADE,
        checked INTEGER NOT NULL DEFAULT 0);
        CREATE INDEX IF NOT EXISTS council_edits_due ON council_edits(checked) WHERE checked>=0;",
    )
    .map_err(storage)
}

/// A later mark/verification changes the row revision, not its artifact.
/// Resolve the live revision again before any read, including historical ones.
pub(super) fn position(
    db: &Connection,
    work: &str,
    artifact: &str,
    digest: &str,
) -> Result<(i64, i64)> {
    let row:Option<(String,String,i64,i64)>=db.prepare_cached(
        "SELECT artifact,digest,number,(SELECT max(number) FROM council_editions WHERE series=v.series)
         FROM council_editions v WHERE work=?"
    ).map_err(storage)?.query_row([work],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(storage)?;
    match row {
        Some((a, d, n, last)) if a == artifact && d == digest => Ok((n, last)),
        Some(_) => Err(CONFLICT.into()),
        None => Ok((1, 1)),
    }
}

fn exact(db: &Connection, work: &Value, selected: Option<&Value>) -> Result<Value> {
    let id = field(work, "id")?;
    let mut view = json!({"entries":ledger::read_entries(db,Some(id))?});
    artifacts::project(db, &mut view)?;
    let row = &view["entries"][0];
    if row["folded"] != false
        || ["revision", "runId", "projectId", "sessionId"]
            .iter()
            .any(|k| row[*k] != work[*k])
    {
        return Err(CONFLICT.into());
    }
    let mut candidates = row["artifacts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| {
            matches!(a["mime"].as_str(), Some("text/plain" | "text/html" | PAGES))
                && (row["artifactId"].is_null() || a["id"] == row["artifactId"])
                && selected.is_none_or(|r| r["artifactId"] == a["id"])
        });
    let artifact = candidates.next().ok_or(CONFLICT)?;
    if candidates.next().is_some() {
        return Err(CONFLICT.into());
    }
    let p = artifacts::preview(
        db,
        &json!({"op":"preview","id":id,"revision":row["revision"],"artifactId":artifact["id"]}),
    )?;
    if p["runId"] != work["runId"]
        || selected.is_some_and(|r| r["workId"] != id || r["digest"] != p["digest"])
    {
        return Err(CONFLICT.into());
    }
    Ok(p)
}

/// Run within the same transaction as the dispatch reservation. A pending or
/// rejected attempt cannot become a version simply by having a receipt.
pub(super) fn reserve(
    tx: &Transaction<'_>,
    request: &str,
    work: &Value,
    review: Option<&Value>,
) -> Result<()> {
    let p = exact(tx, work, review)?;
    let base = field(work, "id")?;
    let (version, latest) = position(tx, base, field(&p, "id")?, field(&p, "digest")?)?;
    if version != latest {
        return Err(CONFLICT.into());
    }
    tx.execute(
        "INSERT INTO council_editions(work,series,number,run,artifact,digest,title,mime,at_ms)
         SELECT ?1,?1,1,run,?2,?3,?4,?5,created_ms FROM council_bound_runs WHERE work=?1 AND run=?6
         ON CONFLICT(work) DO NOTHING",
        params![
            base,
            field(&p, "id")?,
            field(&p, "digest")?,
            field(&p, "title")?,
            field(&p, "mime")?,
            field(&p, "runId")?
        ],
    )
    .map_err(storage)?;
    if tx.execute("INSERT INTO council_edits(work,base) SELECT e.id,?1 FROM council_entries e
         JOIN council_bound_runs b ON b.work=?1 AND b.session=e.session_id AND b.project IS e.project_id
         WHERE e.request_id=?2 AND e.kind='work' AND e.status='pending' AND e.id<>b.work",
         params![base,request]).map_err(storage)?!=1 { return Err(CONFLICT.into()); }
    // Keep the card's identity legible. The full edit request remains in its
    // own message and work body, not in place of the document title.
    tx.execute("UPDATE council_entries SET title=(SELECT title FROM council_entries WHERE id=?1) WHERE request_id=?2 AND kind='work'", params![base,request]).map_err(storage)?;
    Ok(())
}

pub(super) fn inherit(tx: &Transaction<'_>, child: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO council_edits(work,base) SELECT e.id,d.base FROM council_entries e
        JOIN council_edits d ON d.work=e.source_id WHERE e.id=?",
        [child],
    )
    .map_err(storage)?;
    Ok(())
}

// A completed run is not necessarily a deliverable (choice, error explanation,
// or cancelled edit). Only an available, changed artifact can advance the head.
fn publish(tx: &Transaction<'_>, id: &str, at: i64) -> Result<()> {
    let base:Option<(String,i64,String,String)>=tx.prepare_cached(
        "SELECT v.series,v.number,v.mime,v.digest FROM council_edits d JOIN council_editions v ON v.work=d.base
         JOIN council_bound_runs b ON b.work=d.base AND b.run=v.run
         JOIN council_bound_runs c ON c.work=d.work AND c.session=b.session AND c.project IS b.project
         JOIN council_run_checks k ON k.work=c.work AND k.run=c.run AND k.done=1
         WHERE d.work=? AND d.checked>=0 AND c.status IN ('accepted','delivered','verified')
           AND v.number=(SELECT max(number) FROM council_editions WHERE series=v.series)"
    ).map_err(storage)?.query_row([id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(storage)?;
    let Some((series, number, mime, previous)) = base else {
        return Ok(());
    };
    let row = ledger::read_entries(tx, Some(id))?.pop().ok_or(CONFLICT)?;
    let p = match exact(tx, &row, None) {
        Ok(p) => p,
        Err(e) if e == CONFLICT => {
            // A mirror may still be catching up. Retry only this work, with
            // backoff. Answered questions transfer their edge to the new run.
            tx.execute(
                "UPDATE council_edits SET checked=? WHERE work=?",
                params![at, id],
            )
            .map_err(storage)?;
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    // A byte-identical revision has its own real message/run but must not
    // take up a second result card or consume another edition number.
    let unchanged = p["digest"] == previous && p["mime"] == mime;
    tx.execute(
        "UPDATE council_edits SET checked=? WHERE work=?",
        params![if unchanged { -2 } else { -1 }, id],
    )
    .map_err(storage)?;
    if unchanged || (mime != "text/plain" && p["mime"] == "text/plain") {
        return Ok(());
    }
    tx.execute(
        "INSERT INTO council_editions(work,series,number,run,artifact,digest,title,mime,at_ms)
        VALUES(?,?,?,?,?,?,?,?,?)",
        params![
            id,
            series,
            number + 1,
            field(&p, "runId")?,
            field(&p, "id")?,
            field(&p, "digest")?,
            field(&p, "title")?,
            field(&p, "mime")?,
            at
        ],
    )
    .map_err(storage)?;
    Ok(())
}

pub(super) fn reconcile(tx: &Transaction<'_>, at: i64) -> Result<()> {
    let mut stmt=tx.prepare_cached("SELECT d.work FROM council_edits d
        JOIN council_run_checks c ON c.work=d.work AND c.done=1
        JOIN council_entries e ON e.id=c.work AND e.run_id=c.run AND e.status IN ('accepted','delivered','verified')
        WHERE d.checked>=0 AND d.checked<?1 AND (d.checked=0 OR e.updated_at_ms>?2)
        AND NOT EXISTS(SELECT 1 FROM council_entries WHERE source_id=e.id AND kind='work')
        ORDER BY d.checked LIMIT 4").map_err(storage)?;
    let work = stmt
        .query_map(params![at - 15000, at - 180000], |r| r.get::<_, String>(0))
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    for id in work {
        publish(tx, &id, at)?;
    }
    Ok(())
}

pub(super) fn project(db: &Connection, view: &mut Value) -> Result<()> {
    let mut stmt=db.prepare_cached("SELECT v.series,v.number,v.artifact,v.digest,prior.number,prior.work,b.revision,b.run,prior.artifact,prior.title,prior.digest,prior.at_ms
        FROM council_editions v JOIN council_bound_runs current ON current.work=v.work AND current.run=v.run
        JOIN council_editions prior ON prior.series=v.series
        JOIN council_bound_runs b ON b.work=prior.work AND b.run=prior.run AND b.session=current.session AND b.project IS current.project
        JOIN council_entries e ON e.id=b.work AND NOT e.folded
        WHERE v.work=?1 AND v.run=?2 AND b.status IN ('accepted','delivered','verified','rework')
        ORDER BY prior.number DESC LIMIT 64").map_err(storage)?;
    let mut duplicate = db.prepare_cached("SELECT v.work FROM council_edits d JOIN council_editions v ON v.work=d.base
        JOIN council_bound_runs b ON b.work=v.work AND b.run=v.run
        JOIN council_bound_runs c ON c.work=d.work AND c.session=b.session AND c.project IS b.project
        WHERE d.checked=-2 AND d.work=?1 AND c.run=?2 AND c.status='accepted'").map_err(storage)?;
    for entry in view["entries"].as_array_mut().ok_or(STORAGE)? {
        if entry["kind"] != "work" || entry["folded"] == true || !entry["artifacts"].is_array() {
            continue;
        }
        let mut records = stmt
            .query(params![field(entry, "id")?, field(entry, "runId")?])
            .map_err(storage)?;
        let mut versions = Vec::new();
        let mut series = Value::Null;
        while let Some(row) = records.next().map_err(storage)? {
            let str_at = |i: usize| row.get::<_, String>(i).map_err(storage);
            let int_at = |i: usize| row.get::<_, i64>(i).map_err(storage);
            if versions.is_empty() {
                let artifact = str_at(2)?;
                if !items(entry, "artifacts")?
                    .iter()
                    .any(|a| a["id"] == artifact)
                    || (entry["artifactId"].is_string()
                        && (entry["artifactId"] != artifact
                            || entry["artifactDigest"] != str_at(3)?))
                {
                    break;
                }
                series = json!({"id":str_at(0)?,"number":int_at(1)?,"latest":int_at(4)?});
            }
            versions.push(json!({"number":int_at(4)?,"workId":str_at(5)?,"revision":int_at(6)?,"runId":str_at(7)?,"artifactId":str_at(8)?,"title":str_at(9)?,"digest":str_at(10)?,"atMs":int_at(11)?}));
        }
        if !versions.is_empty() {
            series["versions"] = versions.into();
            entry["series"] = series;
        } else if let Some(id) = duplicate
            .query_row(params![field(entry, "id")?, field(entry, "runId")?], |r| {
                r.get::<_, String>(0)
            })
            .optional()
            .map_err(storage)?
        {
            entry["unchangedFrom"] = id.into();
        }
    }
    Ok(())
}
