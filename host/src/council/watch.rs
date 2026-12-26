//! Human acceptance is a ledger decision, not a technical observation. Only
//! adverse verdicts propagate from the ledger to duty and policy observers.
use super::*;
use rusqlite::{params, OptionalExtension};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS council_handoffs(
        work TEXT PRIMARY KEY REFERENCES council_entries(id) ON DELETE CASCADE,
        phase TEXT NOT NULL, created_ms INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS council_verifications(
        seq INTEGER PRIMARY KEY, work TEXT NOT NULL REFERENCES council_entries(id) ON DELETE CASCADE,
        revision INTEGER NOT NULL, at_ms INTEGER NOT NULL, outcome TEXT NOT NULL,
        build TEXT NOT NULL, UNIQUE(work,revision));
        CREATE TABLE IF NOT EXISTS council_reconciliations(
        request TEXT PRIMARY KEY REFERENCES council_receipts(request_id) ON DELETE CASCADE,
        checked_ms INTEGER NOT NULL);").map_err(storage)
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
    if !matches!(outcome, "failed" | "rework") {
        return Ok(());
    }
    tx.execute(
        "INSERT INTO council_verifications(work,revision,at_ms,outcome,build)
                SELECT o.work_id,o.revision,o.at_ms,o.outcome,o.build_id FROM council_outcomes o
                JOIN council_entries e ON e.id=o.work_id
                WHERE o.work_id=?1 AND o.revision=?2+1 AND o.outcome IN ('failed','rework')
                  AND e.project_id IS NOT NULL",
        params![field(req, "id")?, req["revision"].as_i64().ok_or(INVALID)?],
    )
    .map_err(storage)?;
    Ok(())
}

fn process_outcomes(db: &mut Connection) -> Result<()> {
    // Older hosts queued approvals too. Drain these without issuing a pass,
    // crediting a model, or overwriting an earlier negative observation.
    db.execute(
        "DELETE FROM council_verifications WHERE outcome NOT IN ('failed','rework')",
        [],
    )
    .map_err(storage)?;
    let rows = {
        let mut stmt=db.prepare("SELECT v.revision,v.work,o.at_ms,o.outcome,o.build_id,e.session_id,e.run_id,e.project_id,h.phase,o.evidence
            FROM council_verifications v JOIN council_entries e ON e.id=v.work
            JOIN council_handoffs h ON h.work=e.id JOIN council_outcomes o ON o.work_id=v.work AND o.revision=v.revision
            WHERE o.outcome=v.outcome AND o.outcome IN ('failed','rework') ORDER BY v.seq LIMIT 32").map_err(storage)?;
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
            // An explicit failure applies only to its matching source and target.
            let evidence = evidence.trim().chars().take(1024).collect::<String>();
            care::observe(
                db,
                &json!({"sourceId":source,"target":build,"atMs":at,
                "eventId":format!("{work}/{revision}"),"windowId":run,
                "outcome":"hardFail","evidence":evidence}),
            )?;
        }
        // Run identity comes from the actual execution, never from the picker.
        // Missing telemetry is not a zero-cost, independently judged trial.
        if let Some((model, cost)) = results::telemetry(db, &run)? {
            let mut sample = json!({"runId":run,"projectId":project,"phase":phase,"atMs":at,"model":model,"outcome":outcome});
            if let Some(cost) = cost {
                sample["costMicros"] = cost.into();
            }
            policy::reflect(db, &sample)?;
        }
        db.execute(
            "DELETE FROM council_verifications WHERE revision=?1 AND work=?2",
            params![revision, work],
        )
        .map_err(storage)?;
    }
    Ok(())
}

// Do not let the newest eight unknown requests starve older lost receipts.
fn claim_checks(tx: &Transaction<'_>, at: i64) -> Result<Vec<(String, String)>> {
    require_enabled(tx)?;
    let mut stmt = tx
        .prepare(
            "SELECT r.request_id,r.session_id FROM council_receipts r
         LEFT JOIN council_reconciliations c ON c.request=r.request_id
         WHERE r.status IN ('pending','unknown') AND r.session_id IS NOT NULL
          AND (c.checked_ms IS NULL OR c.checked_ms<=?1)
         ORDER BY c.checked_ms, r.rowid LIMIT 8",
        )
        .map_err(storage)?;
    let rows = stmt
        .query_map([at - 30000], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    for (id, _) in &rows {
        tx.execute(
            "INSERT INTO council_reconciliations(request,checked_ms) VALUES(?,?)
            ON CONFLICT(request) DO UPDATE SET checked_ms=excluded.checked_ms",
            params![id, at],
        )
        .map_err(storage)?;
    }
    Ok(rows)
}

/// An interrupted submission can only be reconciled by an exact Agent receipt.
/// Unknown results stay visible. No retry here can issue another prompt.
async fn reconcile(who: &Account) -> Result<()> {
    let pending = database(who, |db| {
        if !enabled(db)? {
            return Ok(Vec::new());
        }
        refresh(db)?;
        mutate(db, |tx| claim_checks(tx, now()))
    })
    .await?;
    results::refresh(who).await?;
    for (request, session) in pending {
        who.check()?;
        if let Ok(Ok(Some(run))) =
            tokio::time::timeout(Duration::from_secs(4), gateway::lookup(&session, &request)).await
        {
            database(who, move |db| {
                mutate(db, |tx| {
                    require_enabled(tx)?;
                    let accepted = json!({"requestId":request,"sessionId":session,"runId":run,"status":"accepted"});
                    ledger::settle(tx, &accepted)
                })
            }).await?;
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
    artifacts::observe_inline(db)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checking_unknown_submissions_rotates_and_does_not_issue_a_new_request() {
        let mut db = open(Path::new(":memory:")).unwrap();
        db.execute("UPDATE council_settings SET enabled=1", [])
            .unwrap();
        for n in 0..10 {
            let id = format!("request-{n}");
            mutate(&mut db, |tx| {
                ledger::reserve(tx, &json!({"op":"submit","requestId":id,"sessionId":"s"}))?;
                ledger::settle(tx, &json!({"requestId":id,"status":"unknown"}))
            })
            .unwrap();
        }
        let first = mutate(&mut db, |tx| claim_checks(tx, 100_000)).unwrap();
        let rest = mutate(&mut db, |tx| claim_checks(tx, 101_000)).unwrap();
        assert_eq!(first.len(), 8);
        assert_eq!(rest.len(), 2);
        assert!(rest.iter().all(|item| !first.contains(item)));
        assert!(mutate(&mut db, |tx| claim_checks(tx, 102_000))
            .unwrap()
            .is_empty());
        assert_eq!(
            mutate(&mut db, |tx| claim_checks(tx, 130_000)).unwrap(),
            first
        );
        let state = ledger::snapshot(&db).unwrap();
        let receipts = items(&state, "receipts").unwrap();
        assert_eq!(receipts.len(), 10);
        assert!(receipts.iter().all(|r| r["status"] == "unknown"));
    }
}
