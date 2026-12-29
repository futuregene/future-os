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
async fn reconcile(who: &Account) -> Result<bool> {
    let pending = database(who, |db| {
        if !enabled(db)? {
            return Ok(None);
        }
        refresh(db)?;
        mutate(db, |tx| claim_checks(tx, now())).map(Some)
    })
    .await?;
    let Some(pending) = pending else {
        return Ok(false);
    };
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
                    ledger::settle(tx, &accepted)?;
                    reviewer::settle(tx,&accepted)
                })
            }).await?;
        }
    }
    Box::pin(control::tick(who)).await?;
    Ok(true)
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
    let at = now();
    policy::tick(db, at)?;
    policy::refresh_profiles(db, at)?;
    care::tick(db, at)?;
    learning::refresh(db, at)
}

/// A dormant installation must neither contact the platform nor create a DB.
/// One bounded pass per wake, no automatic model call without a separate opt-in.
pub(crate) fn start() {
    crate::runtime::spawn(monitor());
}

// The observer never waits for Council, never passes text and never touches
// a user database. A single permit coalesces terminal bursts. The periodic
// pass remains mandatory: not all Agent sessions have a live GUI observer.
static CHANGED: tokio::sync::Notify = tokio::sync::Notify::const_new();

pub(crate) fn terminal_event() {
    CHANGED.notify_one();
}

async fn next_pass(changed: &tokio::sync::Notify) {
    tokio::select! {
        () = tokio::time::sleep(Duration::from_secs(45)) => (),
        () = changed.notified() => tokio::time::sleep(Duration::from_secs(2)).await,
    }
}

async fn monitor() {
    let mut index = gateway::badge::Index::default();
    while !crate::request_scope::is_stopping() {
        next_pass(&CHANGED).await;
        if crate::request_scope::is_stopping() {
            break;
        }
        wake(&mut index).await;
    }
}

pub(super) async fn wake(index: &mut gateway::badge::Index) {
    if !crate::future_home_root().join("council").is_dir() {
        return;
    }
    if let Ok(Some(who)) = account::verified().await {
        if !who.path.is_file() {
            return;
        }
        match reconcile(&who).await {
            Ok(false) => return,
            Err(_) => {
                tracing::warn!(event = "council", "Council reconciliation deferred");
                return;
            }
            Ok(true) => {}
        }
        // The badge is advisory; a slow Agent must not hold the scheduler.
        if let Ok(Ok(cards)) =
            tokio::time::timeout(Duration::from_secs(12), index.refresh(&who)).await
        {
            if Box::pin(reviewer::tick(&who, cards)).await.is_err() {
                tracing::warn!(event = "council", "Brief review deferred");
            }
        }
        if discovery::organize::tick(&who).await.is_err() {
            tracing::warn!(event = "council", "Council organization deferred");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn live_completion_coalesces_without_losing_the_periodic_sweep() {
        let signal = tokio::sync::Notify::new();
        for _ in 0..50 {
            signal.notify_one();
        }
        let start = tokio::time::Instant::now();
        next_pass(&signal).await;
        assert_eq!(start.elapsed(), Duration::from_secs(2));
        next_pass(&signal).await;
        assert_eq!(start.elapsed(), Duration::from_secs(47));
        terminal_event();
    }

    #[tokio::test(start_paused = true)]
    async fn dormant_monitor_sleeps_and_shutdown_prevents_another_wake() {
        // Admission is process-global. Never close it in another fixture's runtime.
        if crate::test_support::reexec_test() {
            return;
        }
        let _home = crate::test_support::agent::TestHome::new("council-sleep");
        let root = crate::future_home_root().join("council");
        let task = tokio::spawn(monitor());
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(45)).await;
        tokio::task::yield_now().await;
        assert!(!root.exists());
        assert!(!task.is_finished());
        let _stop = crate::request_scope::close_admission_guard_for_test();
        start();
        tokio::time::advance(Duration::from_secs(45)).await;
        task.await.unwrap();
        assert!(!root.exists());
    }

    #[tokio::test]
    async fn wake_matches_only_the_exact_lost_receipt_and_never_submits_work() {
        use crate::test_support::agent::{get_state_payload, mock_agent, TestHome};
        let _home = TestHome::new("council-watch");
        let server = crate::remote::test_support::MockPlatform::start().await;
        crate::auth_store::set_future_login("watch", &format!("{}/api", server.url())).unwrap();
        server.push(
            "/client/v1/account/profile",
            200,
            json!({"user_id":"watch","email":""}),
        );
        let who = account::verified().await.unwrap().unwrap();
        let mock = mock_agent();
        mock.default_data("get_state", get_state_payload("s", false));
        mock.default_data("get_session_presence",json!({"databaseId":"test-agent-database","restoreGeneration":"test-generation","sessions":[{"sessionId":"s","status":"present","revision":7}]}));
        who.prepare_directory().unwrap();
        let mut index = gateway::badge::Index::default();
        wake(&mut index).await;
        assert!(!who.path.exists());
        let mut db = open(&who.path).unwrap();
        for id in ["seen", "absent"] {
            mutate(&mut db, |tx| {
                ledger::reserve(tx, &json!({"op":"submit","requestId":id,"sessionId":"s"}))?;
                ledger::settle(tx, &json!({"requestId":id,"status":"unknown"}))
            })
            .unwrap();
        }
        wake(&mut index).await;
        assert!(mock.requests_of("get_state").is_empty());
        db.execute("UPDATE council_settings SET enabled=1", [])
            .unwrap();
        // Read the real lookup key rather than copy the host's identity algorithm.
        assert!(gateway::lookup("s", "seen").await.unwrap().is_none());
        let run = mock.requests_of("get_state").pop().unwrap().run_id;
        let mut response = get_state_payload("s", false);
        response["requestedRun"] = json!({"runId":run,"status":"completed"});
        mock.push_run_state(&run, response);
        wake(&mut index).await;
        let seen = ledger::lookup(&db, "seen").unwrap().unwrap();
        assert_eq!(seen["status"], "accepted");
        assert_eq!(seen["runId"], run);
        assert_eq!(
            ledger::lookup(&db, "absent").unwrap().unwrap()["status"],
            "unknown"
        );
        let probes = mock.requests_of("get_state").len();
        wake(&mut index).await;
        assert_eq!(mock.requests_of("get_state").len(), probes);
        db.execute(
            "ALTER TABLE council_reconciliations RENAME COLUMN checked_ms TO missing",
            [],
        )
        .unwrap();
        assert_eq!(reconcile(&who).await.unwrap_err(), STORAGE);
        wake(&mut index).await;
        assert_eq!(
            ledger::lookup(&db, "absent").unwrap().unwrap()["status"],
            "unknown"
        );
        assert!(mock.requests_of("prompt").is_empty());
        sign_out().await;
        crate::auth_store::clear_future_key().unwrap();
        wake(&mut index).await;
        assert_eq!(mock.requests_of("get_state").len(), probes);
    }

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
