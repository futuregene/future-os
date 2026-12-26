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
fn expired_resume_has_a_durable_negative_receipt_and_does_not_prevent_ending() {
    let mut db = open(Path::new(":memory:")).unwrap();
    let pid = create(&mut db);
    bind(&mut db, &pid);
    let id = duty(&mut db, &pid);
    write(
        &mut db,
        json!({"op":"controlDuty","id":id,"action":"pause","revision":2}),
    );
    let mut req = request_with_clock(
        json!({"op":"controlDuty","id":id,"action":"resume","revision":3}),
        now() + 3600001,
    );
    let refusal = store(&mut db, &req, false).unwrap();
    assert_eq!(refusal["status"], "rejected");
    assert_eq!(refusal["detail"], "COUNCIL_EXPIRED");
    req["nowMs"] = (now() + 3600002).into();
    assert_eq!(store(&mut db, &req, false).unwrap(), refusal);
    assert_eq!(care::snapshot(&db).unwrap()["duties"][0]["state"], "paused");
    let end = request_with_clock(
        json!({"op":"controlDuty","id":id,"action":"end","revision":3}),
        now() + 3600003,
    );
    assert_eq!(store(&mut db, &end, false).unwrap()["status"], "saved");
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
fn acceptance_without_a_terminal_is_not_delivery_but_rework_still_opens_an_incident() {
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
    for (index, outcome) in ["delivered", "verified", "rework"].into_iter().enumerate() {
        let before = ledger::snapshot(&db).unwrap();
        let revision = before["entries"][0]["revision"].clone();
        let verdict = request_with_clock(
            json!({"op":"resolveWork","id":work,"revision":revision,"buildId":"build42","outcome":outcome,"evidence":"test report"}),
            at + 1 + index as i64,
        );
        let result = store(&mut db, &verdict, true);
        if outcome == "rework" {
            result.unwrap();
        } else {
            assert_eq!(result.unwrap_err(), CONFLICT, "{outcome}");
            assert_eq!(ledger::snapshot(&db).unwrap(), before);
        }
        watch::refresh(&mut db).unwrap();
        assert!(!watch::has_pending(&db).unwrap());
        assert_eq!(
            care::snapshot(&db).unwrap()["duties"][0]["health"],
            if outcome == "rework" {
                "deviated"
            } else {
                "unknown"
            },
            "{outcome}"
        );
    }
    let private = memory::snapshot_for_ui(&db, &pid, true).unwrap();
    let notes = items(&private, "memories").unwrap();
    assert_eq!(notes.len(), 1, "one corrected candidate per work");
    let note = &notes[0];
    assert_eq!(note["state"], "candidate");
    assert!(note["text"].as_str().unwrap().contains("rework"));
    assert_eq!(memory::snapshot(&db, &pid).unwrap()["memories"], json!([]));
    let query = json!({"projectId":pid,"workId":"another","phase":"review","destination":"local","nowMs":at+20,"topics":["review"],"optionalSlots":6});
    assert_eq!(memory::resolve(&db, &query).unwrap()["items"], json!([]));
    write(
        &mut db,
        json!({"op":"forgetMemory","projectId":pid,"id":note["id"],"revision":note["revision"]}),
    );
    let rev = ledger::snapshot(&db).unwrap()["entries"][0]["revision"].clone();
    write(
        &mut db,
        json!({"op":"resolveWork","id":work,"revision":rev,"buildId":"build42","outcome":"failed","evidence":"different evidence"}),
    );
    assert_eq!(
        memory::snapshot_for_ui(&db, &pid, true).unwrap()["memories"],
        json!([]),
        "forgotten suggestions cannot regenerate on another verdict"
    );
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
