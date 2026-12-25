use super::*;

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

fn admit(db: &mut Connection, input: &Value) -> Plan {
    let Admission::New(plan) = mutate(db, |tx| begin(tx, input, &[])).unwrap() else {
        panic!("unexpected replay")
    };
    plan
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
    let mut q = json!({"op":"answer","sessionId":"s1","questionId":"question-1","selectedIds":["second"],"text":"","requestId":"phone","nowMs":now()});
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
    let mut q = json!({"op":"answer","sessionId":"s1","questionId":"question-1","selectedIds":["invalid"],"text":"","requestId":"phone","scopeId":"first","nowMs":now()});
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
