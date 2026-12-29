use super::*;

mod admission;

fn write(db: &mut Connection, mut req: Value) -> Value {
    req["requestId"] = uuid::Uuid::new_v4().to_string().into();
    req["nowMs"] = now().into();
    store(db, &req, true).unwrap()
}

fn setup(db: &mut Connection) -> Value {
    write(db, json!({"op":"enable","enabled":true}));
    let p = write(
        db,
        json!({"op":"saveProject","name":"Alpha","description":"Orders","goal":"fast","brief":"Test on a phone","paused":false}),
    );
    write(
        db,
        json!({"op":"assign","sessionId":"s1","projectId":p["entryId"],"previousProjectId":null}),
    );
    json!({"op":"submit","sessionId":"s1","projectId":p["entryId"],"text":"measure switching", "intent":"explore","phase":"plan","accept":"100 identical queries", "requestId":"r1","nowMs":now()})
}

fn scoped(db: &Connection) -> Value {
    let mut sessions = [json!({"id":"s1","question":{"id":"q_example"}})];
    binding::project(db, &mut sessions).unwrap();
    sessions[0]["question"]["id"].clone()
}

fn admit(db: &mut Connection, input: &Value) -> Plan {
    let Admission::New(plan) = mutate(db, |tx| begin(tx, input, &[])).unwrap() else {
        panic!("unexpected replay")
    };
    plan
}

#[test]
fn workflow_adoption_affects_only_new_assignments_and_withdrawal_invalidates_prepared_text() {
    let mut db = open(Path::new(":memory:")).unwrap();
    let mut input = setup(&mut db);
    let mut policy = policy::snapshot(&db).unwrap()["policy"].clone();
    policy["learning"] = "propose".into();
    policy["frozen"] = false.into();
    write(&mut db, json!({"op":"savePolicy","policy":policy}));
    let project = input["projectId"].as_str().unwrap().to_owned();
    for id in ["first", "second"] {
        input["requestId"] = id.into();
        let plan = admit(&mut db, &input);
        let work = field(&plan.receipt, "entryId").unwrap();
        mutate(&mut db, |tx| {
            let original = prepare(tx, &plan, "s1", &input)?;
            assert!(!original.contains("evidence for this version"));
            ledger::settle(tx, &json!({"requestId":id,"status":"accepted","runId":format!("run-{id}")}))?;
            let entry = ledger::read_entries(tx, Some(work))?.remove(0);
            ledger::apply(tx, &json!({"op":"resolveWork","id":work,"revision":entry["revision"],"requestId":format!("verdict-{id}"),"outcome":"rework","buildId":id,"evidence":"wrong order","nowMs":now()}))
        }).unwrap();
    }
    watch::refresh(&mut db).unwrap();
    let change = learning::snapshot(&db).unwrap()["improvements"][0].clone();
    assert_eq!(change["problemCount"], 2);
    write(
        &mut db,
        json!({"op":"improvement","action":"adopt","id":change["id"],"revision":change["revision"]}),
    );
    input["requestId"] = "third".into();
    let plan = admit(&mut db, &input);
    let prepared = mutate(&mut db, |tx| prepare(tx, &plan, "s1", &input)).unwrap();
    assert!(prepared.contains("evidence for this version"));
    assert!(learning::guidance(&db, &project, "review")
        .unwrap()
        .is_empty());
    let active = learning::snapshot(&db).unwrap()["improvements"][0].clone();
    write(
        &mut db,
        json!({"op":"improvement","action":"withdraw","id":active["id"],"revision":active["revision"]}),
    );
    let checked = mutate(&mut db, |tx| prepare(tx, &plan, "s1", &input)).unwrap();
    assert_ne!(
        prepared, checked,
        "the final dispatch fence must see a mismatch"
    );
    assert!(!checked.contains("evidence for this version"));
    assert!(checked.contains("100 identical queries"));
}

#[test]
fn handoff_rechecks_private_and_forgotten_constraints_without_sending() {
    let tmp = tempfile::tempdir().unwrap();
    let mut db = open(&tmp.path().join("db")).unwrap();
    let request = setup(&mut db);
    let pid = &request["projectId"];
    let share = write(
        &mut db,
        json!({"op":"saveMemory","memory":{"projectId":pid,"kind":"decision","access":"shareable","required":true,"text":"never publish","source":"decision1"}}),
    );
    write(
        &mut db,
        json!({"op":"saveMemory","memory":{"projectId":pid,"kind":"experience","access":"localOnly","required":false,"topic":"switching","text":"private hypothesis","source":"note1"}}),
    );
    let plan = admit(&mut db, &request);
    let rendered = mutate(&mut db, |tx| prepare(tx, &plan, "s1", &request)).unwrap();
    assert!(
        rendered.contains("Test on a phone")
            && rendered.contains("never publish")
            && rendered.contains("100 identical queries")
    );
    assert!(!rendered.contains("private hypothesis"));
    let mut second = request.clone();
    second["requestId"] = "r2".into();
    let next = admit(&mut db, &second);
    write(
        &mut db,
        json!({"op":"forgetMemory","projectId":pid,"id":share["entryId"],"revision":1}),
    );
    assert_eq!(
        mutate(&mut db, |tx| prepare(tx, &next, "s1", &second)).unwrap_err(),
        "COUNCIL_MEMORY_BLOCKED"
    );
}

#[test]
fn same_question_has_one_winner_even_after_reopening_and_empty_supplement() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("db");
    let mut db = open(&path).unwrap();
    setup(&mut db);
    let mut q = json!({"op":"answer","sessionId":"s1","questionId":scoped(&db),"selectedIds":["second"],"text":"","requestId":"phone","nowMs":now()});
    let p = admit(&mut db, &q);
    assert_eq!(p.receipt["status"], "pending");
    drop(db);
    let mut db = open(&path).unwrap();
    q["requestId"] = "desktop".into();
    let Admission::Existing(alias) = mutate(&mut db, |tx| begin(tx, &q, &[])).unwrap() else {
        panic!("two sends")
    };
    assert_eq!(alias["requestId"], "desktop");
    q["selectedIds"] = json!(["first"]);
    q["requestId"] = "third".into();
    assert!(matches!(mutate(&mut db,|tx|begin(tx,&q,&[])),Err(code) if code==CONFLICT));
    assert!(ledger::lookup(&db, "third").unwrap().is_none());
}

#[test]
fn new_login_recovers_the_claim_but_only_definite_rejection_allows_a_new_answer() {
    let tmp = tempfile::tempdir().unwrap();
    let mut db = open(&tmp.path().join("db")).unwrap();
    setup(&mut db);
    let mut q = json!({"op":"answer","sessionId":"s1","questionId":scoped(&db),"selectedIds":["invalid"],"text":"","requestId":"phone","scopeId":"first","nowMs":now()});
    admit(&mut db, &q);
    mutate(&mut db, |tx| {
        ledger::settle(tx, &json!({"requestId":"phone","status":"rejected"}))
    })
    .unwrap();
    q["scopeId"] = "second".into();
    let Admission::Existing(receipt) = mutate(&mut db, |tx| begin(tx, &q, &[])).unwrap() else {
        panic!("replayed a rejected request")
    };
    assert_eq!(receipt["status"], "rejected");
    q["requestId"] = "retry".into();
    q["selectedIds"] = json!(["first"]);
    admit(&mut db, &q);
    mutate(&mut db, |tx| {
        ledger::settle(tx, &json!({"requestId":"retry","status":"unknown"}))
    })
    .unwrap();
    q["requestId"] = "another".into();
    q["selectedIds"] = json!(["second"]);
    assert!(matches!(mutate(&mut db, |tx| begin(tx, &q, &[])),Err(code) if code==CONFLICT));
}

#[test]
fn implicit_default_must_respect_locality_and_phase_and_policy_is_pinned() {
    let mut db = open(Path::new(":memory:")).unwrap();
    let mut req = setup(&mut db);
    req.as_object_mut().unwrap().remove("sessionId");
    let mut p = policy::snapshot(&db).unwrap()["policy"].clone();
    p["profiles"] = json!([{"model":"host/local","phases":["plan"],"localOnly":true},{"model":"host/code","phases":["implement"],"localOnly":false}]);
    write(&mut db, json!({"op":"savePolicy","policy":p}));
    for model in ["host/local", "host/code"] {
        let result = mutate(&mut db, |tx| {
            admit_request(tx, &req, &[model.to_owned()], Some(model), false)
        });
        assert!(matches!(result,Err(e) if e=="COUNCIL_MODEL_UNAVAILABLE"));
    }
    let mut live = req;
    live["sessionId"] = "s1".into();
    let plan = admit(&mut db, &live);
    let mut next = policy::snapshot(&db).unwrap()["policy"].clone();
    next["frozen"] = true.into();
    write(&mut db, json!({"op":"savePolicy","policy":next}));
    assert_eq!(
        mutate(&mut db, |tx| prepare(tx, &plan, "s1", &live)).unwrap_err(),
        CONFLICT
    );
}

#[test]
fn an_answer_cannot_remove_the_original_tool_boundary() {
    let mut db = open(Path::new(":memory:")).unwrap();
    let request = setup(&mut db);
    let plan = admit(&mut db, &request);
    assert!(plan.read_only);
    mutate(&mut db, |tx| {
        tx.execute(
            "INSERT INTO council_turn_limits(request,phase,read_only) VALUES('r1','plan',1)",
            [],
        )
        .map_err(storage)?;
        ledger::settle(
            tx,
            &json!({"requestId":"r1","status":"accepted","sessionId":"s1","runId":"run"}),
        )
    })
    .unwrap();
    let input = json!({"op":"answer","sessionId":"s1","questionId":scoped(&db),"selectedIds":["first"],"text":"go ahead","phase":"implement","requestId":"reply","nowMs":now()});
    assert!(admit(&mut db, &input).read_only);
}

#[test]
fn pending_or_unknown_exploration_must_be_reconciled_before_answer_admission() {
    let mut db = open(Path::new(":memory:")).unwrap();
    let request = setup(&mut db);
    let plan = admit(&mut db, &request);
    assert!(plan.read_only);
    db.execute(
        "INSERT INTO council_turn_limits(request,phase,read_only) VALUES('r1','plan',1)",
        [],
    )
    .unwrap();
    let question = json!({"op":"answer","sessionId":"s1","questionId":scoped(&db),"selectedIds":["first"],"text":"","requestId":"reply","nowMs":now()});
    for status in ["pending", "unknown"] {
        mutate(&mut db, |tx| {
            ledger::settle(tx, &json!({"requestId":"r1","status":status}))
        })
        .unwrap();
        let result = mutate(&mut db, |tx| begin(tx, &question, &[]));
        assert!(
            matches!(result, Err(ref code) if code == CONFLICT),
            "parent {status} must not let the answer start"
        );
        assert!(
            ledger::lookup(&db, "reply").unwrap().is_none(),
            "must not consume the question"
        );
    }
    mutate(&mut db, |tx|ledger::settle(tx,&json!({"requestId":"r1","sessionId":"s1","runId":"council_parent","status":"accepted"}))).unwrap();
    let reply = admit(&mut db, &question);
    assert!(reply.read_only);
    mutate(&mut db, |tx| continuation(tx, &question, "council_parent")).unwrap();
    let work = ledger::lookup(&db, "reply").unwrap().unwrap()["entryId"].clone();
    let view = ledger::snapshot(&db).unwrap();
    let row = by_id(items(&view, "entries").unwrap(), work.as_str().unwrap()).unwrap();
    assert_eq!(row["sourceId"], plan.receipt["entryId"]);
}

#[test]
fn rejected_reminder_is_durable_but_never_owns_the_answer() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("council.db");
    let mut db = open(&path).unwrap();
    setup(&mut db);
    let id = scoped(&db);
    let reminder = json!({"op":"snooze","sessionId":"s1","questionId":id,"untilMs":now()+60000,"requestId":"reminder","nowMs":now()});
    let refusal = decline_probe(&mut db, &reminder).unwrap();
    assert_eq!(refusal["status"], "rejected");
    drop(db);
    let mut db = open(&path).unwrap();
    assert_eq!(store(&mut db, &reminder, false).unwrap(), refusal);
    assert_eq!(
        attention::snapshot(&db, now()).unwrap()["attention"],
        json!([])
    );
    let answer = json!({"op":"answer","sessionId":"s1","questionId":id,"selectedIds":["first"],"text":"","requestId":"answer","nowMs":now()});
    assert_eq!(admit(&mut db, &answer).receipt["status"], "pending");
}

#[test]
fn a_hidden_receipt_can_be_looked_up_by_alias_after_other_clients_edit() {
    let mut db = open(Path::new(":memory:")).unwrap();
    setup(&mut db);
    let mut input = json!({"op":"answer","sessionId":"s1","questionId":scoped(&db),"selectedIds":["first"],"text":"","requestId":"original","nowMs":now()});
    admit(&mut db, &input);
    input["requestId"] = "alias".into();
    mutate(&mut db, |tx| {
        assert!(ledger::reserve(tx, &input)?.is_some());
        ledger::settle(
            tx,
            &json!({"requestId":"original","status":"accepted","sessionId":"s1","runId":"run"}),
        )?;
        for n in 0..201 {
            let req = json!({"op":"enable","enabled":true,"requestId":format!("edit{n}")});
            ledger::reserve(tx, &req)?;
            ledger::settle(tx, &ledger::apply(tx, &req)?)?;
        }
        Ok(())
    })
    .unwrap();
    let view = snapshot_view(
        &mut db,
        "account",
        false,
        "",
        vec![],
        &["alias".into(), "unknown".into()],
    )
    .unwrap();
    let receipts = items(&view, "receipts").unwrap();
    assert_eq!(receipts.len(), 201);
    assert_eq!(receipts.last().unwrap()["requestId"], "alias");
    assert_eq!(receipts.last().unwrap()["runId"], "run");
}

#[test]
fn a_moved_session_cannot_receive_a_stale_handoff() {
    let tmp = tempfile::tempdir().unwrap();
    let mut db = open(&tmp.path().join("db")).unwrap();
    let req = setup(&mut db);
    let plan = admit(&mut db, &req);
    write(
        &mut db,
        json!({"op":"assign","sessionId":"s1","projectId":null,"previousProjectId":req["projectId"]}),
    );
    assert!(mutate(&mut db, |tx| prepare(tx, &plan, "s1", &req)).is_err());
    let mut next = req.clone();
    next["requestId"] = "new".into();
    assert!(matches!(mutate(&mut db,|tx|begin(tx,&next,&[])), Err(code) if code==SCOPE));
}

#[tokio::test]
async fn automatic_choice_runs_after_reservation_and_cannot_escape_the_pool() {
    use crate::remote::test_support::{sign_in, MockPlatform};
    use crate::test_support::agent::TestHome;
    let _home = TestHome::new("council-new-choice");
    let server = MockPlatform::start().await;
    sign_in(server.url());
    server.push(
        "/client/v1/account/profile",
        200,
        json!({"user_id":"dispatch","email":""}),
    );
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    let mut db = open(&who.path).unwrap();
    mutate(&mut db, |tx| account::remember(tx, &who)).unwrap();
    let mut req = setup(&mut db);
    req.as_object_mut().unwrap().remove("sessionId");
    let pool = vec![
        "future/small".to_string(),
        "future/large".into(),
        "future/local".into(),
        "future/review".into(),
    ];
    let mut p = policy::snapshot(&db).unwrap()["policy"].clone();
    p["mode"] = "auto".into();
    p["profiles"] = json!([
       {"model":"future/small","phases":["plan"],"localOnly":false},
       {"model":"future/large","phases":["plan"],"localOnly":false},
       {"model":"future/local","phases":["plan"],"localOnly":true},
       {"model":"future/review","phases":["review"],"localOnly":false}]);
    assert!(policy::automatic(&db, "plan", &pool, true)
        .unwrap()
        .is_empty());
    write(&mut db, json!({"op":"savePolicy","policy":p}));
    let Admission::New(mut plan) = mutate(&mut db, |tx| begin(tx, &req, &pool)).unwrap() else {
        panic!()
    };
    select_for_new_session(&who, &req, &mut plan, pool.clone())
        .await
        .unwrap();
    assert_eq!(plan.model.as_deref(), Some("future/small"));
    write(
        &mut db,
        json!({"op":"setDecider","enabled":true,"revision":1}),
    );
    server.push(
        "/api/v1/systemone",
        200,
        json!({"answers":{"q0":{"probabilities":{"o0":0,"o1":1,"abstain":0}}}}),
    );
    select_for_new_session(&who, &req, &mut plan, pool.clone())
        .await
        .unwrap();
    assert_eq!(plan.model.as_deref(), Some("future/large"));
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert!(!requests[1].2.contains("future/local"));
    let mut policy = policy::snapshot(&db).unwrap()["policy"].clone();
    policy["mode"] = "fixed".into();
    write(&mut db, json!({"op":"savePolicy","policy":policy}));
    assert_eq!(
        select_for_new_session(&who, &req, &mut plan, pool)
            .await
            .unwrap_err(),
        CONFLICT
    );
    assert_eq!(
        recheck_choice(&db, 2, plan.policy_revision).unwrap_err(),
        CONFLICT
    );
    let mut stale = who.clone();
    stale.path = Path::new("/unrelated").into();
    assert_eq!(stale.platform_auth().unwrap_err(), SCOPE);
    account::sign_out().await;
}
