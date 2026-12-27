use super::*;

fn withdraw(db: &mut Connection, item: &Value, at: i64) {
    mutate(db, |tx| apply(tx, &request(item, "withdraw", at))).unwrap();
}

fn fail(db: &mut Connection, key: &str, at: i64) {
    let work = submit(db, key, "implement", at);
    verdict(db, &work, "failed", at);
    refresh(db, at).unwrap();
}

#[test]
fn two_new_failures_after_a_different_withdrawal_get_a_new_version_not_a_replay() {
    let mut db = setup();
    let at = now() - 100;
    let late = submit(&mut db, "late", "implement", at - 2);
    let first = propose(&mut db, at, "rework");
    assert_eq!(first["kind"], "verification");
    let during = submit(&mut db, "during", "implement", at);
    withdraw(&mut db, &first, at);
    for work in [&late, &during] {
        verdict(&mut db, work, "failed", at);
    }
    refresh(&mut db, at).unwrap();
    assert_eq!(change(&db)["result"], "withdrawn");
    // An identical clock tick must not prevent a genuinely new submission.
    fail(&mut db, "third", at);
    assert_eq!(change(&db)["id"], first["id"]);
    fail(&mut db, "fourth", at);
    let view = snapshot(&db).unwrap();
    let second = &view["improvements"][0];
    assert_eq!(view["improvements"][1]["id"], first["id"]);
    assert_ne!(second["id"], first["id"]);
    assert_eq!(
        second,
        &json!({"id":second["id"],"projectId":"p","phase":"implement",
        "kind":"handoff","version":2,"revision":1,"state":"suggested","sampleCount":2,"problemCount":2})
    );
    assert_eq!(
        mutate(&mut db, |tx| apply(tx, &request(&first, "adopt", at))).unwrap_err(),
        CONFLICT
    );
    assert!(db
        .execute(
            "INSERT INTO council_learning_changes(id,project,phase,kind,proposed_ms,version)
        VALUES('duplicate','p','implement','verification',1,3)",
            []
        )
        .is_err());
    withdraw(&mut db, second, at);
    for key in ["five", "six"] {
        fail(&mut db, key, at);
    }
    let after = snapshot(&db).unwrap();
    assert_eq!(after["improvements"].as_array().unwrap().len(), 2);
    assert!(after["improvements"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i["result"] == "withdrawn"));
    init(&db).unwrap();
    refresh(&mut db, at + 1).unwrap();
    assert_eq!(snapshot(&db).unwrap(), after);
}

#[test]
fn migration_preserves_decisions_foreign_keys_and_candidate_only_admissions() {
    let mut db = database();
    mode(&mut db, "propose", false);
    let at = now() - 100;
    let root = pending(&mut db, "legacy", "implement", at);
    accept(&mut db, "legacy");
    // v1's inline UNIQUE cannot be dropped via DROP INDEX. Include a child
    // and the cross-table consent trigger to detect destructive rebuilds.
    db.execute_batch("CREATE TABLE council_learning_meta(id INTEGER PRIMARY KEY,version INTEGER);
        INSERT INTO council_learning_meta VALUES(1,1);
        CREATE TABLE council_learning_roots(root TEXT PRIMARY KEY REFERENCES council_handoffs(work) ON DELETE CASCADE);
        CREATE TABLE council_learning_changes(id TEXT PRIMARY KEY, project TEXT, phase TEXT,kind TEXT,
            state TEXT,revision INTEGER,proposed_ms INTEGER,adopted_ms INTEGER,UNIQUE(project,phase));
        CREATE TABLE council_learning_cases(root TEXT PRIMARY KEY REFERENCES council_learning_roots(root) ON DELETE CASCADE,
            change_id TEXT REFERENCES council_learning_changes(id) ON DELETE CASCADE,trial INTEGER, work TEXT,signal TEXT,observed_ms INTEGER);
        CREATE INDEX council_learning_cohort ON council_learning_cases(change_id,trial);
        CREATE TRIGGER council_learning_consent AFTER INSERT ON council_handoffs BEGIN
            SELECT count(*) FROM council_learning_cases; END;
        INSERT INTO council_learning_changes VALUES('old','q','plan','verification','withdrawn',3,1,2);").unwrap();
    db.execute("INSERT INTO council_learning_changes VALUES('live','p','implement','verification','active',2,?1,?1)",[at]).unwrap();
    db.execute("INSERT INTO council_learning_roots VALUES(?)", [&root])
        .unwrap();
    db.execute(
        "INSERT INTO council_learning_cases VALUES(?,'live',1,NULL,NULL,NULL)",
        [&root],
    )
    .unwrap();
    init(&db).unwrap();
    init(&db).unwrap();
    let view = snapshot(&db).unwrap();
    let live = &view["improvements"][0];
    assert_eq!(live["id"], "live");
    assert_eq!(live["revision"], 2);
    assert_eq!(live["candidate"]["count"], 1);
    assert_eq!(view["improvements"][1]["result"], "withdrawn");
    assert_eq!(
        guidance(&db, "p", "implement").unwrap(),
        instruction("verification").unwrap()
    );
    withdraw(&mut db, live, at);
    fail(&mut db, "fresh1", at);
    fail(&mut db, "fresh2", at);
    assert_eq!(snapshot(&db).unwrap()["improvements"][0]["version"], 2);
    let violations: i64 = db
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(violations, 0);
    db.execute("DELETE FROM council_entries WHERE id=?", [root])
        .unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM council_learning_cases WHERE change_id='live'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn repeated_continuations_can_suggest_subtracting_only_redundant_planning() {
    let mut db = setup();
    let at = now() - 100;
    for (key, child) in [("a", "aa"), ("b", "bb")] {
        let root = submit(&mut db, key, "implement", at);
        answer(&mut db, child, &root, "implement", at + 1);
        check(&db, child, at + 2);
    }
    refresh(&mut db, at + 2).unwrap();
    let item = change(&db);
    assert_eq!(item["kind"], "simplify");
    assert_eq!(item["problemCount"], 0);
    assert_eq!(guidance(&db, "p", "implement").unwrap(), "");
    adopt(&mut db, &item, at + 2);
    let message = guidance(&db, "p", "implement").unwrap();
    assert!(message.contains("existing agreed plan") && message.contains("Keep every approval"));
    let work = submit(&mut db, "trial", "implement", at + 3);
    verdict(&mut db, &work, "rework", at + 4);
    refresh(&mut db, at + 4).unwrap();
    let result = change(&db);
    assert_eq!(result["result"], "failed");
    assert_eq!(result["candidate"]["problems"], 1);
    assert_eq!(guidance(&db, "p", "implement").unwrap(), "");
}

fn holdout(db: &mut Connection, at: i64) -> Vec<String> {
    let item = propose(db, at, "failed");
    adopt(db, &item, at);
    (0..MAX_EXPOSURES)
        .map(|n| {
            let key = format!("trial-{n}");
            let expected = if n % 2 == 0 {
                instruction("handoff").unwrap()
            } else {
                ""
            };
            assert_eq!(guidance(db, "p", "implement").unwrap(), expected);
            let work = submit(db, &key, "implement", at + 1);
            db.execute(
                "INSERT INTO council_turn_limits VALUES(?,'implement',0)",
                [key],
            )
            .unwrap();
            check(db, &work, at + 2);
            work
        })
        .collect()
}

fn independent(db: &Connection, at: i64) {
    db.execute("INSERT INTO council_policy_samples(run,project,phase,model,policy_revision,outcome,cost,observed,root,watermark)
        SELECT e.run_id,'p','implement','provider/test',1,'verified',CASE c.control WHEN 1 THEN 100 ELSE 80 END,?1,c.root,?1
        FROM council_learning_cases c JOIN council_entries e ON e.id=c.root WHERE c.trial=1",[at]).unwrap();
}

#[test]
fn replay_uses_complete_held_out_observations_and_retracts_stale_credit() {
    let mut db = setup();
    let at = now() - 100;
    let works = holdout(&mut db, at);
    for work in &works {
        verdict(&mut db, work, "delivered", at + 3);
        verdict(&mut db, work, "verified", at + 4);
    }
    refresh(&mut db, at + 4).unwrap();
    let ended = change(&db);
    assert_eq!(ended["result"], "inconclusive");
    assert_eq!(
        ended["candidate"]["verified"], 0,
        "human approval is not independent"
    );
    assert_eq!(ended["control"]["costMicros"], Value::Null);
    independent(&db, at + 5);
    refresh(&mut db, at + 5).unwrap();
    let healthy = change(&db);
    assert_eq!(healthy["state"], "withdrawn");
    assert_eq!(healthy["result"], "healthy");
    assert_eq!(
        healthy["candidate"],
        json!({"count":3,"verified":3,"problems":0,"costMicros":240})
    );
    assert_eq!(
        healthy["control"],
        json!({"count":3,"verified":3,"problems":0,"costMicros":300})
    );
    assert_eq!(healthy["sampleCount"], 2);
    assert_eq!(guidance(&db, "p", "implement").unwrap(), "");
    let before = db.total_changes();
    refresh(&mut db, at + 6).unwrap();
    assert_eq!(db.total_changes(), before);
    for (sql,restore) in [
        ("UPDATE council_policy_samples SET cost=NULL WHERE run='run-trial-1'","UPDATE council_policy_samples SET cost=100 WHERE run='run-trial-1'"),
        ("UPDATE council_policy_samples SET model='provider/other' WHERE run='run-trial-1'","UPDATE council_policy_samples SET model='provider/test'"),
        ("UPDATE council_turn_limits SET read_only=1 WHERE request='trial-0'","UPDATE council_turn_limits SET read_only=0"),
        ("UPDATE council_entries SET acceptance='other' WHERE request_id='trial-0'","UPDATE council_entries SET acceptance='private criterion' WHERE request_id='trial-0'"),
        ("UPDATE council_policy_samples SET root='different' WHERE run='run-trial-0'","UPDATE council_policy_samples SET root=(SELECT id FROM council_entries WHERE request_id='trial-0') WHERE run='run-trial-0'"),
        ("UPDATE council_receipts SET status='unknown' WHERE request_id='trial-0'","UPDATE council_receipts SET status='accepted' WHERE request_id='trial-0'"),
    ] {
        db.execute(sql,[]).unwrap();
        refresh(&mut db,at+7).unwrap();
        assert_eq!(change(&db)["result"],"inconclusive","{sql}");
        db.execute(restore,[]).unwrap();
        refresh(&mut db,at+8).unwrap();
        assert_eq!(change(&db)["result"],"healthy","{restore}");
    }
    db.execute(
        "UPDATE council_policy_samples SET cost=200 WHERE run='run-trial-0'",
        [],
    )
    .unwrap();
    refresh(&mut db, at + 9).unwrap();
    assert_eq!(change(&db)["result"], "failed");
    assert_eq!(change(&db)["candidate"]["costMicros"], 360);
    db.execute("DELETE FROM council_entries WHERE id=?", [&works[0]])
        .unwrap();
    assert_eq!(change(&db)["result"], "invalidated");
}

#[test]
fn inline_predicate_and_billing_must_match_the_same_assignment_and_build() {
    let mut db = setup();
    let at = now() - 100;
    let works = holdout(&mut db, at);
    let digest = "a".repeat(64);
    let build = format!("sha256:{digest}");
    let mandate =
        json!({"projectId":"p","sourceId":"s","target":build,"check":"council:inline-sha256:v1"});
    db.execute(
        "INSERT INTO council_care_duties(id,record) VALUES('duty','{}')",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO council_care_versions(duty_id,generation,since_ms,definition) VALUES('duty',1,?,?)",params![at,mandate.to_string()]).unwrap();
    for work in &works {
        let rev: i64 = db
            .query_row(
                "SELECT revision FROM council_entries WHERE id=?",
                [work],
                |r| r.get(0),
            )
            .unwrap();
        mutate(&mut db, |tx| {
            ledger::apply(
                tx,
                &json!({"op":"resolveWork","id":work,"revision":rev,"requestId":"see",
            "outcome":"delivered","buildId":build,"evidence":"private finding","nowMs":at+3}),
            )
        })
        .unwrap();
        db.execute("INSERT INTO council_artifact_bindings(work,build,revision,artifact,digest) VALUES(?,?,?,'artifact',?)",params![work,build,rev+1,digest]).unwrap();
    }
    db.execute("INSERT INTO council_care_reports(source_id,event_id,duty_id,generation,target,window_id,measured_ms,outcome,evidence,disposition)
        SELECT 's','inline/'||id||'/'||revision,'duty',1,build_id,run_id,?,'pass','private','current'
        FROM council_entries WHERE status='delivered'",[at+3]).unwrap();
    db.execute(
        "INSERT INTO council_model_usage(work,run,model,cost,checked_ms)
        SELECT id,run_id,'provider/test',100,? FROM council_entries WHERE status='delivered'",
        [at + 4],
    )
    .unwrap();
    refresh(&mut db, at + 4).unwrap();
    assert_eq!(change(&db)["result"], "healthy");
    db.execute(
        "UPDATE council_model_usage SET run='not-the-run' WHERE work=?",
        [&works[0]],
    )
    .unwrap();
    refresh(&mut db, at + 5).unwrap();
    assert_eq!(change(&db)["result"], "inconclusive");
    assert_eq!(change(&db)["candidate"]["costMicros"], Value::Null);
    db.execute("UPDATE council_care_versions SET since_ms=?", [at + 1])
        .unwrap();
    refresh(&mut db, at + 6).unwrap();
    assert_eq!(change(&db)["candidate"]["verified"], 0);
    db.execute("UPDATE council_care_versions SET since_ms=?", [at])
        .unwrap();
    db.execute(
        "UPDATE council_care_reports SET outcome='hardFail' WHERE window_id='run-trial-0'",
        [],
    )
    .unwrap();
    refresh(&mut db, at + 7).unwrap();
    assert_eq!(change(&db)["result"], "failed");
}

#[test]
fn pre_adoption_work_cannot_claim_the_next_slot_even_at_the_same_timestamp() {
    let mut db = setup();
    let at = now() - 100;
    let item = propose(&mut db, at, "failed");
    let work = pending(&mut db, "prepared", "implement", at);
    adopt(&mut db, &item, at);
    assert_eq!(
        mutate(&mut db, |tx| link(tx, &work, "p", "implement")).unwrap_err(),
        CONFLICT
    );
    assert_eq!(
        guidance(&db, "p", "implement").unwrap(),
        instruction("handoff").unwrap()
    );
    refresh(&mut db, at + MONTH).unwrap();
    assert_eq!(change(&db)["result"], "inconclusive");
}

#[test]
fn adverse_control_or_interruption_stops_without_blame() {
    for signal in ["failed", "interrupted"] {
        let mut db = setup();
        let at = now() - 100;
        let item = propose(&mut db, at, "rework");
        adopt(&mut db, &item, at);
        let candidate = submit(&mut db, "candidate", "implement", at + 1);
        check(&db, &candidate, at + 2);
        let control = submit(&mut db, "control", "implement", at + 3);
        if signal == "failed" {
            verdict(&mut db, &control, signal, at + 4);
        } else {
            db.execute(
                "UPDATE council_entries SET status='failed' WHERE id=?",
                [candidate],
            )
            .unwrap();
        }
        assert_eq!(guidance(&db, "p", "implement").unwrap(), "");
        refresh(&mut db, at + 5).unwrap();
        assert_eq!(change(&db)["result"], "inconclusive");
    }
}

#[test]
fn a_clock_rollback_does_not_grade_future_work() {
    let mut db = setup();
    let at = now() - 100;
    let item = propose(&mut db, at, "rework");
    adopt(&mut db, &item, at + 1);
    let active = change(&db);
    refresh(&mut db, at).unwrap();
    assert_eq!(change(&db), active);
}
