//! Drain evidence recorded by the authoritative work transition, never a
//! model's prose, untrusted feedback, or the mere end of an Agent run.
use super::*;
use rusqlite::{params, OptionalExtension};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS council_handoffs(
        work TEXT PRIMARY KEY REFERENCES council_entries(id) ON DELETE CASCADE,
        phase TEXT NOT NULL, created_ms INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS council_verifications(
        seq INTEGER PRIMARY KEY, work TEXT NOT NULL REFERENCES council_entries(id) ON DELETE CASCADE,
        revision INTEGER NOT NULL, at_ms INTEGER NOT NULL, outcome TEXT NOT NULL,
        build TEXT NOT NULL, UNIQUE(work,revision));").map_err(storage)
}

pub(super) fn handoff(tx: &Transaction<'_>, work: &str, phase: &str, at: i64) -> Result<()> {
    tx.execute(
        "INSERT INTO council_handoffs(work,phase,created_ms) VALUES(?,?,?)",
        params![work, phase, at],
    )
    .map_err(storage)?;
    Ok(())
}

/// Enqueue alongside the versioned human decision. A later edit must never
/// substitute the evidence of a different build in an earlier decision.
pub(super) fn outcome(tx: &Transaction<'_>, req: &Value) -> Result<()> {
    let outcome = field(req, "outcome")?;
    if outcome == "delivered" {
        return Ok(());
    }
    tx.execute(
        "INSERT INTO council_verifications(work,revision,at_ms,outcome,build)
                SELECT o.work_id,o.revision,o.at_ms,o.outcome,o.build_id FROM council_outcomes o
                JOIN council_entries e ON e.id=o.work_id
                WHERE o.work_id=?1 AND o.revision=?2+1 AND e.project_id IS NOT NULL",
        params![field(req, "id")?, req["revision"].as_i64().ok_or(INVALID)?],
    )
    .map_err(storage)?;
    Ok(())
}

fn process_outcomes(db: &mut Connection) -> Result<()> {
    let rows = {
        let mut stmt=db.prepare("SELECT v.revision,v.work,v.at_ms,v.outcome,v.build,e.session_id,e.run_id,e.project_id,h.phase,o.evidence
            FROM council_verifications v JOIN council_entries e ON e.id=v.work
            JOIN council_handoffs h ON h.work=e.id JOIN council_outcomes o ON o.work_id=v.work AND o.revision=v.revision
            ORDER BY v.seq LIMIT 32").map_err(storage)?;
        let list = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?,
                ))
            })
            .map_err(storage)?;
        list.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage)?
    };
    for (revision, work, at, outcome, build, source, run, project, phase, evidence) in rows {
        let bound:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM council_memberships WHERE session_id=? AND project_id=?)",params![source,project],|r|r.get(0)).map_err(storage)?;
        if bound {
            // An explicit verdict applies only to its matching source and target.
            // More clicks on the same run are not independent passing windows.
            let evidence = evidence.chars().take(1024).collect::<String>();
            care::observe(
                db,
                &json!({"sourceId":source,"target":build,"atMs":at,
                "eventId":format!("{work}/{revision}"),"windowId":run,
                "outcome":if outcome=="verified" {"pass"} else {"hardFail"},"evidence":evidence}),
            )?;
        }
        // Run identity comes from the actual execution, never from the picker.
        // Missing telemetry is not a zero-cost, independently judged trial.
        if let Ok(Some(record)) = crate::store::get_run(&run) {
            if let (Some(provider), Some(id)) = (record.model_provider, record.model_id) {
                let model = format!("{provider}/{id}");
                policy::reflect(
                    db,
                    &json!({"runId":run,"projectId":project,"phase":phase,"atMs":at,"model":model,"outcome":outcome}),
                )?;
            }
        }
        db.execute(
            "DELETE FROM council_verifications WHERE revision=?1 AND work=?2",
            params![revision, work],
        )
        .map_err(storage)?;
    }
    Ok(())
}

/// An interrupted submission can only be reconciled by an exact Agent receipt.
/// Unknown results stay visible. No retry here can issue another prompt.
async fn reconcile(who: &Account) -> Result<()> {
    let pending = database(who, |db| {
        if !enabled(db)? {
            return Ok(Vec::new());
        }
        refresh(db)?;
        let mut stmt = db
            .prepare(
                "SELECT r.request_id,r.session_id FROM council_receipts r
            WHERE r.status IN ('pending','unknown') AND r.session_id IS NOT NULL
            ORDER BY r.rowid DESC LIMIT 8",
            )
            .map_err(storage)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(storage)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(storage)
    })
    .await?;
    for (request, session) in pending {
        who.check()?;
        if let Ok(Ok(Some(run))) =
            tokio::time::timeout(Duration::from_secs(4), gateway::lookup(&session, &request)).await
        {
            database(who,move|db|mutate(db,|tx|{
                require_enabled(tx)?;
                ledger::settle(tx,&json!({"requestId":request,"sessionId":session,"runId":run,"status":"accepted"}))
            })).await?;
        }
    }
    Ok(())
}

pub(super) fn has_pending(db: &Connection) -> Result<bool> {
    db.query_row("SELECT 1 FROM council_verifications LIMIT 1", [], |r| {
        r.get::<_, i32>(0)
    })
    .optional()
    .map(|row| row.is_some())
    .map_err(storage)
}

pub(super) fn refresh(db: &mut Connection) -> Result<()> {
    require_enabled(db)?;
    if has_pending(db)? {
        process_outcomes(db)?;
    }
    policy::tick(db, now())?;
    care::tick(db, now())
}

/// A dormant installation must neither contact the platform nor create a DB.
/// One bounded pass per wake, never a catch-up storm or an automatic model call.
pub(crate) fn start() {
    crate::runtime::spawn(async {
        while !crate::request_scope::is_stopping() {
            tokio::time::sleep(Duration::from_secs(45)).await;
            if crate::request_scope::is_stopping() {
                break;
            }
            if !crate::future_home_root().join("council").is_dir() {
                continue;
            }
            if let Ok(Some(who)) = account::verified().await {
                if who.path.is_file() && reconcile(&who).await.is_err() {
                    tracing::warn!(event = "council", "Council reconciliation deferred");
                }
            }
        }
    });
}
