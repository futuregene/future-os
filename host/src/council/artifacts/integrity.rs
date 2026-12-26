//! One closed, read-only predicate: does this delivered inline text have the
//! exact SHA-256 pinned by a duty *before dispatch*? This measures bytes only,
//! not fitness for use, deployment, installation or the quality of a model.
use super::{storage, Artifact, Connection, Result, Transaction, Work};
use crate::council::care;
use rusqlite::params;
use serde_json::json;

const CHECK: &str = "council:inline-sha256:v1";

// Recheck the mandate on drain as well: the same session and target can be
// reused after a pause, edit or replacement. A newer duty cannot inherit a pass.
fn committed(db: &Connection, id: &str, target: &str) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM council_bound_runs b
         JOIN council_care_duties d ON d.active_source=b.session AND d.active_target=?2
         WHERE b.work=?1 AND json_extract(d.record,'$.duty.projectId')=b.project
           AND json_extract(d.record,'$.duty.check')=?3 AND json_extract(d.record,'$.since_ms')<b.created_ms)",
        params![id,target,CHECK], |r| r.get(0),
    ).map_err(storage)
}

pub(super) fn measure(
    tx: &Transaction<'_>,
    work: &Work,
    build: &str,
    artifact: &Artifact,
) -> Result<()> {
    let Some(expected) = build.strip_prefix("sha256:") else {
        return Ok(());
    };
    if artifact.kind != "inline" || !super::is_digest(expected) || !committed(tx, &work.id, build)?
    {
        return Ok(());
    }
    // The outbox contains only the host hash of the actual inline bytes, not
    // the client's digest, verdict, evidence, a filename or a command to run.
    // The binding's deferred FK commits this together with the delivery.
    tx.execute(
        "INSERT INTO council_inline_checks(work,build,measured) VALUES(?,?,?)",
        params![work.id, build, artifact.digest],
    )
    .map_err(storage)?;
    Ok(())
}

fn still_bound(work: &Work, target: &str, measured: &str) -> bool {
    let Some((id, digest)) = &work.binding else {
        return false;
    };
    work.build.as_deref() == Some(target)
        && digest == measured
        && super::Sources::open().output(work).is_some_and(|output| {
            super::current(output, work, id)
                .is_ok_and(|a| a.kind == "inline" && a.digest == measured)
        })
}

pub(in crate::council) fn observe_inline(db: &mut Connection) -> Result<()> {
    // A delayed wake never extends freshness: use the measurement at delivery.
    // The duty observer checks activation time and deduplicates by run, even
    // across a crash between observation and outbox acknowledgement.
    let checks = {
        let mut stmt = db.prepare(
            "SELECT c.work,c.build,c.measured,o.at_ms,e.revision,a.revision,e.status IN ('delivered','verified')
             FROM council_inline_checks c JOIN council_artifact_bindings a ON a.work=c.work AND a.build=c.build
             JOIN council_outcomes o ON o.work_id=a.work AND o.revision=a.revision AND o.build_id=a.build AND o.outcome='delivered'
             JOIN council_entries e ON e.id=c.work ORDER BY c.rowid LIMIT 8",
        ).map_err(storage)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, bool>(6)?,
                ))
            })
            .map_err(storage)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage)?
    };
    for (id, target, measured, at, revision, delivery, delivered) in checks {
        if let Some(work) = super::work(db, &json!({"id":id,"revision":revision}))? {
            let actual = format!("sha256:{measured}");
            let matches = actual == target;
            // Never upgrade a stale or no longer readable proof. The original
            // mismatch, by contrast, remains a real negative measurement.
            if committed(db, &id, &target)?
                && (!matches || (delivered && still_bound(&work, &target, &measured)))
            {
                care::observe(
                    db,
                    &json!({"sourceId":work.session,"target":target,"atMs":at,
                    "eventId":format!("inline/{id}/{delivery}"),"windowId":work.run,
                    "outcome":if matches {"pass"} else {"hardFail"},
                    "evidence":format!("Inline text only / 仅内联文本 · {actual}")}),
                )?;
            }
        }
        db.execute(
            "DELETE FROM council_inline_checks WHERE work=? AND build=?",
            params![id, target],
        )
        .map_err(storage)?;
    }
    Ok(())
}
