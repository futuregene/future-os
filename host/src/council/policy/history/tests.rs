use super::*;
use crate::council::{ledger, open, policy};
use crate::test_support::agent::TestHome;
use sha2::{Digest, Sha256};
use std::path::Path;

const A: &str = "host/one";
const B: &str = "host/two";

fn setup() -> Connection {
    let db = open(Path::new(":memory:")).unwrap();
    db.execute_batch(
        "UPDATE council_settings SET enabled=1;
        INSERT INTO council_projects(id,name,description,goal,brief,paused) VALUES
            ('p','private project','','','',0),('q','another','','','',0);",
    )
    .unwrap();
    db
}

fn configure(db: &mut Connection, mode: &str, learning: &str, frozen: bool, local: bool) {
    let revision = policy::revision(db).unwrap();
    mutate(db, |tx| policy::apply(tx, &json!({"op":"savePolicy","requestId":"settings","nowMs":now(),
        "policy":{"revision":revision,"mode":mode,"learning":learning,"frozen":frozen,"coordinatorModel":A,
          "profiles":[{"model":A,"phases":["implement","plan"],"localOnly":false},
                      {"model":B,"phases":["implement","plan"],"localOnly":local}]}}))).unwrap();
}

// The receipt, handoff and terminal check are separate authorities. Populate
// them independently, using the real consent and invalidation triggers.
fn work(db: &Connection, id: &str, at: i64) -> String {
    let mut digest = Sha256::new();
    for s in ["fixture-db", id, id] {
        digest.update((s.len() as u64).to_be_bytes());
        digest.update(s.as_bytes());
    }
    let run = format!("council_{:x}", digest.finalize());
    db.execute("INSERT INTO council_memberships VALUES(?,'p')", [id])
        .unwrap();
    db.execute(
        "INSERT INTO council_receipts(request_id,operation,session_id,run_id,entry_id,status)
        VALUES(?1,'submit',?1,?2,?1,'accepted')",
        params![id, run],
    )
    .unwrap();
    db.execute("INSERT INTO council_entries(id,project_id,session_id,run_id,request_id,kind,title,body,updated_at_ms,status,acceptance)
        VALUES(?1,'p',?1,?2,?1,'work','private title','private text',?3,'accepted','private terms')",params![id,run,at]).unwrap();
    db.execute(
        "INSERT INTO council_handoffs VALUES(?,'implement',?)",
        params![id, at],
    )
    .unwrap();
    db.execute(
        "INSERT INTO council_turn_limits VALUES(?,'implement',0)",
        [id],
    )
    .unwrap();
    db.execute(
        "INSERT INTO council_run_checks(work,run,checked_ms,done) VALUES(?,?,?,1)",
        params![id, run, at],
    )
    .unwrap();
    run
}

fn verdict(db: &mut Connection, id: &str, outcome: &str, at: i64) {
    let revision: i64 = db
        .query_row(
            "SELECT revision FROM council_entries WHERE id=?",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    mutate(db, |tx| {
        ledger::apply(
            tx,
            &json!({"op":"resolveWork","requestId":"judge","id":id,"revision":revision,
        "outcome":outcome,"buildId":"v1","evidence":"private evidence","nowMs":at}),
        )
    })
    .unwrap();
}

fn cache(db: &Connection, id: &str, at: i64, model: &str, cost: Option<i64>) {
    let run = work(db, id, at);
    db.execute(
        "INSERT INTO council_model_usage VALUES(?,?,?,?,?)",
        params![id, run, model, cost, at],
    )
    .unwrap();
}

#[test]
fn only_a_bound_committed_executor_is_profiled_and_missing_is_not_free() {
    let _home = TestHome::new("council-profile-source");
    let mut db = setup();
    let at = now() - 1000;
    let dir = crate::future_home_root().join("agent");
    std::fs::create_dir_all(&dir).unwrap();
    let agent = Connection::open(dir.join("agent.db")).unwrap();
    agent.execute_batch("CREATE TABLE storage_meta(key TEXT PRIMARY KEY,value TEXT);
        INSERT INTO storage_meta VALUES('database_id','wrong-db');
        CREATE TABLE runs(session_id TEXT,run_id TEXT,request_usage_json TEXT);
        CREATE TABLE entries(session_id TEXT,run_id TEXT,position INTEGER,entry_type TEXT,content_json TEXT);").unwrap();
    for (id, source) in [("paid", "provider"), ("estimated", "estimate")] {
        let run = work(&db, id, at);
        agent
            .execute("INSERT INTO runs VALUES(?,?,NULL)", params![id, run])
            .unwrap();
        let header = json!({"run_id":run,"model":"vendor/executed","state":"completed","input_tokens":2,"run_tokens":1,
            "cache_read_tokens":0,"cache_write_tokens":0,"request_usage":[{"source":source,"model":"vendor/executed",
            "requestId":"charge","creditCost":0.125,"inputTokens":2,"outputTokens":1,"cacheReadTokens":0,"cacheWriteTokens":0}]});
        agent
            .execute(
                "INSERT INTO entries VALUES (?,?,1,'run_terminal',?)",
                params![id, run, header.to_string()],
            )
            .unwrap();
    }
    policy::refresh_profiles(&mut db, at).unwrap();
    assert!(policy::profiles(&db).unwrap().is_empty());
    agent
        .execute("UPDATE storage_meta SET value='fixture-db'", [])
        .unwrap();
    refresh(&mut db, at + RETRY_MS - 1).unwrap();
    assert!(profiles(&db, at + RETRY_MS).unwrap().is_empty());
    refresh(&mut db, at + RETRY_MS).unwrap();
    refresh(&mut db, at + RETRY_MS).unwrap();
    assert_eq!(
        profiles(&db, at + RETRY_MS).unwrap(),
        vec![json!({"model":"vendor/executed","phase":"implement",
        "attempts":2,"knownCosts":1,"totalCostMicros":125000,"failed":0,"rework":0,"verified":0})]
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM council_policy_samples", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn refresh_rechecks_consent_and_each_binding_at_the_writer_boundary() {
    let _home = TestHome::new("council-profile-race");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let mut db = open(&path).unwrap();
    db.execute_batch("UPDATE council_settings SET enabled=1;
        INSERT INTO council_projects(id,name,description,goal,brief,paused) VALUES('p','P','','','',0);").unwrap();
    let at = now();
    work(&db, "moved", at);
    work(&db, "kept", at);

    // WAL readers see the old scope until refresh tries BEGIN IMMEDIATE.
    // Commit a second connection's pending change at exactly that point,
    // without sleeps, a background thread or a production test hook.
    thread_local! {
        static WRITER: std::cell::Cell<Option<Connection>> = const { std::cell::Cell::new(None) };
    }
    db.busy_handler(Some(|_| {
        WRITER
            .take()
            .is_some_and(|writer| writer.execute_batch("COMMIT").is_ok())
    }))
    .unwrap();
    let race = |db: &mut Connection, sql: &str| {
        let writer = ledger::open(&path).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert_eq!(writer.execute(sql, []).unwrap(), 1);
        WRITER.set(Some(writer));
        refresh(db, at).unwrap();
        assert!(
            WRITER.take().is_none(),
            "refresh never reached the writer fence"
        );
    };
    let revision = policy::revision(&db).unwrap();
    race(&mut db, "UPDATE council_policy_config SET payload=json_set(payload,'$.revision',json_extract(payload,'$.revision')+1)");
    assert_eq!(policy::revision(&db).unwrap(), revision + 1);
    // Even missing-telemetry retry markers must not survive a stale refresh.
    assert_eq!(
        db.query_row("SELECT count(*) FROM council_model_usage", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    race(
        &mut db,
        "DELETE FROM council_memberships WHERE session_id='moved'",
    );
    let remaining = attempts(&db, at, None).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].work, "kept");
    assert_eq!(remaining[0].checked, Some(at));
    assert!(remaining[0].model.is_none());
    assert!(profiles(&db, at).unwrap().is_empty());
}

#[test]
fn counts_are_build_scoped_adverse_first_and_never_technical_votes() {
    let mut db = setup();
    let at = now() - 1000;
    for id in ["a", "b", "c", "d", "e"] {
        cache(&db, id, at, A, Some(0));
    }
    for id in ["a", "b", "c"] {
        verdict(&mut db, id, "delivered", at);
        verdict(&mut db, id, "verified", at);
    }
    verdict(&mut db, "b", "rework", at);
    verdict(&mut db, "b", "delivered", at);
    verdict(&mut db, "b", "verified", at);
    verdict(&mut db, "d", "failed", at);
    db.execute(
        "UPDATE council_outcomes SET build_id='other' WHERE work_id='c' AND outcome='delivered'",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE council_entries SET status='failed' WHERE id='e'",
        [],
    )
    .unwrap(); // Interrupted, no verdict.
    db.execute("DELETE FROM council_run_checks WHERE work IN ('a','d')", [])
        .unwrap();
    assert_eq!(
        policy::profiles(&db).unwrap(),
        vec![json!({"model":A,"phase":"implement","attempts":5,
        "knownCosts":5,"totalCostMicros":0,"failed":1,"rework":1,"verified":1})]
    );
    assert!(profiles(&db, at + MONTH + 1).unwrap().is_empty());
    db.execute("UPDATE council_model_usage SET cost=?", [MAX_SAFE])
        .unwrap();
    let row = &policy::profiles(&db).unwrap()[0];
    assert_eq!(row["knownCosts"], 0);
    assert_eq!(row["totalCostMicros"], 0);
    assert_eq!(policy::snapshot(&db).unwrap()["trials"], json!([]));
}

#[test]
fn no_retroactive_consent_no_replay_and_no_stale_membership() {
    let mut db = setup();
    let at = now() - 1000;
    configure(&mut db, "auto", "off", false, false);
    work(&db, "before", at);
    refresh(&mut db, at).unwrap();
    configure(&mut db, "auto", "observe", false, false);
    for id in [
        "duplicate",
        "moved",
        "wrong-phase",
        "live",
        "wrong-run",
        "source",
        "child",
    ] {
        cache(&db, id, at, A, None);
    }
    db.execute_batch("INSERT INTO council_receipts(request_id,operation,session_id,run_id,status)
            SELECT 'reused','submit',session_id,run_id,'accepted' FROM council_receipts WHERE request_id='duplicate';
        UPDATE council_memberships SET project_id='q' WHERE session_id='moved';
        UPDATE council_memberships SET project_id='p' WHERE session_id='moved';
        UPDATE council_turn_limits SET phase='plan' WHERE request='wrong-phase';
        UPDATE council_run_checks SET done=0 WHERE work='live';
        UPDATE council_model_usage SET run='another' WHERE work='wrong-run';
        UPDATE council_entries SET source_id='source' WHERE id='child';").unwrap();
    assert!(attempts(&db, at, None)
        .unwrap()
        .iter()
        .all(|a| a.work == "wrong-run" && a.model.is_none()));
    assert!(policy::profiles(&db).unwrap().is_empty());
    cache(&db, "fresh", at, B, None);
    assert_eq!(policy::profiles(&db).unwrap()[0]["model"], B);
    for (learning, frozen) in [("off", false), ("observe", true)] {
        configure(&mut db, "auto", learning, frozen, false);
        assert!(policy::profiles(&db).unwrap().is_empty());
    }
    configure(&mut db, "auto", "observe", false, false);
    db.execute("UPDATE council_projects SET paused=1", [])
        .unwrap();
    assert!(policy::profiles(&db).unwrap().is_empty());
    db.execute("UPDATE council_projects SET paused=0", [])
        .unwrap();
    db.execute("DELETE FROM council_entries WHERE id='fresh'", [])
        .unwrap();
    assert!(policy::profiles(&db).unwrap().is_empty());
}

fn cohort() -> Connection {
    let mut db = setup();
    configure(&mut db, "auto", "managed", false, false);
    let at = now() - 2 * DAY;
    for i in 0..8 {
        let a = format!("a{i}");
        let b = format!("b{i}");
        cache(&db, &a, at, A, Some(100));
        cache(&db, &b, at, B, Some(90));
        if i < 6 {
            verdict(
                &mut db,
                &a,
                if i % 2 == 0 { "failed" } else { "rework" },
                at,
            );
        }
        verdict(&mut db, &b, "delivered", at);
        verdict(&mut db, &b, "verified", at);
    }
    db
}

fn request() -> Value {
    json!({"op":"submit","phase":"implement","projectId":"p","intent":"delegate","accept":"check"})
}

fn pick(db: &Connection, req: &Value) -> Option<String> {
    policy::select(db, req, &[A.into(), B.into()]).unwrap()
}

#[test]
fn actual_local_selection_changes_but_never_permissions_pool_order_or_experiments() {
    let mut db = cohort();
    let req = request();
    for _ in 0..3 {
        assert_eq!(pick(&db, &req).as_deref(), Some(B));
    }
    assert_eq!(
        policy::automatic(&db, "implement", &[B.into(), A.into()], false).unwrap(),
        [A, B]
    );
    assert_eq!(
        policy::select(&db, &req, &[A.into()]).unwrap().as_deref(),
        Some(A)
    );
    for (key, value) in [
        ("projectId", "q"),
        ("phase", "plan"),
        ("intent", "explore"),
        ("model", A),
    ] {
        let mut changed = req.clone();
        changed[key] = value.into();
        assert_eq!(pick(&db, &changed).as_deref(), Some(A), "{key}");
    }
    let mut continuation = req.clone();
    continuation["sessionId"] = "prior".into();
    assert_eq!(pick(&db, &continuation), None);
    for (mode, learning, frozen, local) in [
        ("fixed", "managed", false, false),
        ("suggest", "managed", false, false),
        ("auto", "observe", false, false),
        ("auto", "propose", false, false),
        ("auto", "off", false, false),
        ("auto", "managed", true, false),
        ("auto", "managed", false, true),
    ] {
        configure(&mut db, mode, learning, frozen, local);
        assert_eq!(
            pick(&db, &req).as_deref(),
            Some(A),
            "{mode}/{learning}/{frozen}/{local}"
        );
    }
    configure(&mut db, "auto", "managed", false, false);
    assert_eq!(pick(&db, &req).as_deref(), Some(B));
    db.execute("INSERT INTO council_policy_trials(id,policy_revision,project,phase,base,challenger,status,reason,created,expires,comparison)
        VALUES('refused',?,'p','implement',?,?,'rejected','',0,1,'')",params![policy::revision(&db).unwrap(),A,B]).unwrap();
    assert_eq!(pick(&db, &req).as_deref(), Some(A));
    configure(&mut db, "auto", "managed", true, false);
    configure(&mut db, "auto", "managed", false, false);
    assert_eq!(pick(&db, &req).as_deref(), Some(A));
    configure(&mut db, "auto", "managed", false, false);
    assert_eq!(pick(&db, &req).as_deref(), Some(A));
    let mut explicit = req.clone();
    explicit["model"] = B.into();
    assert_eq!(pick(&db, &explicit).as_deref(), Some(B));
    assert_eq!(pick(&db, &req).as_deref(), Some(A));
}

#[test]
fn unscoped_or_inactive_projects_and_active_workflow_trials_keep_the_baseline() {
    let db = cohort();
    let req = request();
    assert_eq!(pick(&db, &req).as_deref(), Some(B));
    let mut unscoped = req.clone();
    unscoped.as_object_mut().unwrap().remove("projectId");
    assert_eq!(pick(&db, &unscoped).as_deref(), Some(A));
    unscoped["projectId"] = "missing".into();
    assert_eq!(pick(&db, &unscoped).as_deref(), Some(A));
    db.execute("UPDATE council_projects SET paused=1 WHERE id='p'", [])
        .unwrap();
    assert_eq!(pick(&db, &req).as_deref(), Some(A));
    db.execute("UPDATE council_projects SET paused=0 WHERE id='p'", [])
        .unwrap();
    assert_eq!(pick(&db, &req).as_deref(), Some(B));
    db.execute("INSERT INTO council_learning_changes(id,project,phase,kind,state,proposed_ms,adopted_ms,version)
        VALUES('workflow','p','implement','handoff','active',?1,?1,1)", [now()]).unwrap();
    assert_eq!(pick(&db, &req).as_deref(), Some(A));
    db.execute("UPDATE council_learning_changes SET state='withdrawn',result='withdrawn' WHERE id='workflow'", []).unwrap();
    assert_eq!(pick(&db, &req).as_deref(), Some(B));
}

#[test]
fn revocation_survives_policy_edits_without_blocking_unrelated_switches() {
    let mut db = cohort();
    let req = request();
    db.execute("INSERT INTO council_policy_trials(id,policy_revision,project,phase,base,challenger,status,reason,created,expires,comparison)
        VALUES('candidate',?,'p','implement',?,?,'candidate','',0,1,'')",params![policy::revision(&db).unwrap(),A,B]).unwrap();
    // Saving even an unrelated coordinator edit revokes the candidate. It
    // must not reappear as a history-driven pick under the new revision.
    let mut settings = policy::snapshot(&db).unwrap()["policy"].clone();
    settings["coordinatorModel"] = "host/unrelated".into();
    mutate(&mut db, |tx| {
        policy::apply(
            tx,
            &json!({"op":"savePolicy","requestId":"coordinator","nowMs":now(),"policy":settings}),
        )
    })
    .unwrap();
    assert_eq!(
        policy::snapshot(&db).unwrap()["trials"][0]["status"],
        "revoked"
    );
    assert_eq!(pick(&db, &req).as_deref(), Some(A));
    for sql in [
        "UPDATE council_policy_trials SET project='q'",
        "UPDATE council_policy_trials SET phase='plan'",
        "UPDATE council_policy_trials SET base='host/other'",
        "UPDATE council_policy_trials SET challenger='host/other'",
    ] {
        let tx = db.transaction().unwrap();
        tx.execute(sql, []).unwrap();
        assert_eq!(pick(&tx, &req).as_deref(), Some(B), "{sql}");
        tx.rollback().unwrap();
    }
    assert_eq!(pick(&db, &req).as_deref(), Some(A));
    assert_eq!(
        db.query_row("SELECT count(*) FROM council_policy_assignments", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn incomplete_biased_expensive_or_reopened_history_keeps_the_configured_order() {
    let mut db = cohort();
    let req = request();
    for sql in [
        "UPDATE council_model_usage SET cost=NULL WHERE work='a0'",
        "UPDATE council_model_usage SET cost=NULL WHERE work='b0'",
        "UPDATE council_model_usage SET cost=101 WHERE model='host/two'",
        "UPDATE council_model_usage SET model=NULL WHERE work='a7'",
        "UPDATE council_model_usage SET model='different/two' WHERE work='b2'",
        "UPDATE council_turn_limits SET read_only=1 WHERE request='b2'",
        "UPDATE council_projects SET participation='lead'",
        "DELETE FROM council_outcomes WHERE work_id='a1'",
        "DELETE FROM council_outcomes WHERE work_id='b1'",
        "DELETE FROM council_entries WHERE id='a7'",
        "UPDATE council_entries SET session_id='b3' WHERE id='b4'; UPDATE council_receipts SET session_id='b3' WHERE entry_id='b4'",
    ] {
        let tx = db.transaction().unwrap();
        tx.execute_batch(sql).unwrap();
        assert_eq!(pick(&tx, &req).as_deref(), Some(A), "{sql}");
        tx.rollback().unwrap();
    }
    assert_eq!(pick(&db, &req).as_deref(), Some(B));
    // A stream of just-finished, still unreviewed attempts must not flip the
    // selection back and forth while the user is reviewing them.
    for i in 0..5 {
        cache(&db, &format!("new{i}"), now(), B, None);
        assert_eq!(pick(&db, &req).as_deref(), Some(B));
    }
    verdict(&mut db, "b1", "rework", now());
    assert_eq!(pick(&db, &req).as_deref(), Some(A));
}
