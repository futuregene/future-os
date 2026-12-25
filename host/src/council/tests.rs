use super::*;

fn request_with_clock(mut value: Value, at: i64) -> Value {
    value["requestId"] = uuid::Uuid::new_v4().to_string().into();
    value["nowMs"] = at.into();
    value
}
fn write(db: &mut Connection, value: Value) -> Value {
    store(db, &request_with_clock(value, now()), true).unwrap()
}
fn create(db: &mut Connection) -> String {
    write(db, json!({"op":"enable","enabled":true}));
    write(db,json!({"op":"saveProject","name":"Search","goal":"No stale orders","brief":"Compare on a real phone","description":"Orders","paused":false}))["entryId"].as_str().unwrap().to_owned()
}
fn bind(db: &mut Connection, pid: &str) {
    write(
        db,
        json!({"op":"assign","projectId":pid,"previousProjectId":null,"sessionId":"origin"}),
    );
}
fn duty(db: &mut Connection, pid: &str) -> String {
    let a = write(
        db,
        json!({"op":"saveDuty","duty":{"projectId":pid,"title":"Observe search","sourceId":"origin","target":"build42","check":"Search the account","freshnessMs":60000,"expiresAtMs":now()+3600000}}),
    );
    let id = field(&a, "entryId").unwrap();
    write(
        db,
        json!({"op":"controlDuty","id":id,"revision":1,"action":"activate"}),
    );
    id.to_string()
}

#[test]
fn signed_out_status_and_disabled_host_never_return_private_state() {
    let tmp = tempfile::tempdir().unwrap();
    let mut db = open(&tmp.path().join("local.db")).unwrap();
    assert!(!enabled(&db).unwrap());
    assert_eq!(status("", false)["signedIn"], false);
    assert_eq!(
        project_view(&mut db, "scope", true, "").unwrap_err(),
        DISABLED
    );
    let pid = create(&mut db);
    let secret = write(
        &mut db,
        json!({"op":"saveMemory","memory":{"projectId":pid,"kind":"fact","text":"desktop-only note","source":"bench","access":"localOnly","required":true}}),
    );
    assert_eq!(
        project_view(&mut db, "scope", true, &pid).unwrap()["memories"][0]["text"],
        "desktop-only note"
    );
    let remote = project_view(&mut db, "scope", false, &pid).unwrap();
    assert_eq!(remote["memories"], json!([]));
    assert!(!remote.to_string().contains("desktop-only note"));
    let forget = request_with_clock(
        json!({"op":"forgetMemory","projectId":pid,"id":secret["entryId"],"revision":1}),
        now(),
    );
    assert!(store(&mut db, &forget, false).is_err());
    assert!(ledger::lookup(&db, field(&forget, "requestId").unwrap())
        .unwrap()
        .is_none());
    write(&mut db, json!({"op":"enable","enabled":false}));
    assert_eq!(store(&mut db, &forget, true).unwrap_err(), DISABLED);
    assert_eq!(
        project_view(&mut db, "scope", false, &pid).unwrap_err(),
        DISABLED
    );
}

#[test]
fn membership_and_active_mandate_are_checked_in_one_transaction() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("local.db");
    let mut db = open(&path).unwrap();
    let pid = create(&mut db);
    let req = request_with_clock(
        json!({"op":"saveDuty","duty":{"projectId":pid,"sourceId":"other"}}),
        now(),
    );
    assert_eq!(store(&mut db, &req, true).unwrap_err(), SCOPE);
    bind(&mut db, &pid);
    let id = duty(&mut db, &pid);
    let unbind = request_with_clock(
        json!({"op":"assign","previousProjectId":pid,"projectId":null,"sessionId":"origin"}),
        now(),
    );
    assert!(store(&mut db, &unbind, true).is_err());
    disable_on_logout(&path).unwrap();
    assert!(!enabled(&db).unwrap());
    write(&mut db, json!({"op":"enable","enabled":true}));
    let view = project_view(&mut db, "scope", true, &pid).unwrap();
    assert_eq!(view["duties"][0]["state"], "paused");
    assert_eq!(view["duties"][0]["id"], id);
    assert_eq!(view["projects"][0]["sessionIds"], json!(["origin"]));
}

#[test]
fn only_a_matching_human_verdict_reaches_the_observer_and_rework_reopens_it() {
    let _home = crate::test_support::agent::TestHome::new("council-outcomes");
    let tmp = tempfile::tempdir().unwrap();
    let mut db = open(&tmp.path().join("local.db")).unwrap();
    let pid = create(&mut db);
    bind(&mut db, &pid);
    duty(&mut db, &pid);
    let at = now() + 100;
    let submit = request_with_clock(
        json!({"op":"submit","projectId":pid,"sessionId":"origin","phase":"implement","intent":"delegate","text":"fix search","accept":"preserve ordering"}),
        at,
    );
    let work = mutate(&mut db, |tx| {
        ledger::reserve(tx, &submit)?;
        let mut receipt = ledger::apply(tx, &submit)?;
        let work = field(&receipt, "entryId")?.to_owned();
        watch::handoff(tx, &work, "implement", at)?;
        receipt["status"] = "accepted".into();
        receipt["runId"] = "r1".into();
        ledger::settle(tx, &receipt)?;
        Ok(work)
    })
    .unwrap();
    for (index, (outcome, expected)) in [
        ("delivered", "unknown"),
        ("verified", "healthy"),
        ("rework", "deviated"),
    ]
    .into_iter()
    .enumerate()
    {
        let before = ledger::snapshot(&db).unwrap();
        let revision = before["entries"][0]["revision"].clone();
        let verdict = request_with_clock(
            json!({"op":"resolveWork","id":work,"revision":revision,"buildId":"build42","outcome":outcome,"evidence":"test report"}),
            at + 1 + index as i64,
        );
        store(&mut db, &verdict, true).unwrap();
        watch::refresh(&mut db).unwrap();
        assert!(!watch::has_pending(&db).unwrap());
        assert_eq!(
            care::snapshot(&db).unwrap()["duties"][0]["health"],
            expected,
            "{outcome}"
        );
    }
}

#[test]
fn a_client_cannot_write_telemetry_or_observations() {
    let tmp = tempfile::tempdir().unwrap();
    let mut db = open(&tmp.path().join("local.db")).unwrap();
    create(&mut db);
    for op in [
        "observe",
        "submit",
        "answer",
        "reflect",
        "settle",
        "admit",
        "saveEntry",
    ] {
        let req = request_with_clock(
            json!({"op":op,"kind":"result","outcome":"verified","sessionId":"source","questionId":"q"}),
            now(),
        );
        assert!(store(&mut db, &req, false).is_err(), "{op}");
        assert!(ledger::lookup(&db, field(&req, "requestId").unwrap())
            .unwrap()
            .is_none());
    }
}
