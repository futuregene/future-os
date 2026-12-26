use super::*;

fn write(db: &mut Connection, mut req: Value) -> Value {
    req["requestId"] = uuid::Uuid::new_v4().to_string().into();
    req["nowMs"] = now().into();
    store(db, &req, true).unwrap()
}

fn setup() -> (Connection, Value) {
    let mut db = open(Path::new(":memory:")).unwrap();
    write(&mut db, json!({"op":"enable","enabled":true}));
    let saved = write(
        &mut db,
        json!({"op":"saveProject","name":"Orders","description":"","goal":"Faster","brief":"Phone","paused":false}),
    );
    (db, saved["entryId"].clone())
}

#[test]
fn remote_memory_edits_require_a_visible_head_and_project_removal_erases_content() {
    let (mut db, pid) = setup();
    let mut input = json!({"op":"saveMemory","requestId":"private","nowMs":now(),"memory":{"projectId":pid,"kind":"fact","text":"private detail","source":"design","access":"localOnly","required":false}});
    assert_eq!(
        store(&mut db, &input, false).unwrap_err(),
        "COUNCIL_FORBIDDEN"
    );
    let id = store(&mut db, &input, true).unwrap()["entryId"].clone();
    input["requestId"] = "disclose".into();
    input["memory"]["id"] = id;
    input["memory"]["revision"] = 1.into();
    input["memory"]["access"] = "shareable".into();
    assert_eq!(
        store(&mut db, &input, false).unwrap_err(),
        "COUNCIL_NOT_FOUND"
    );
    input["memory"]["text"] = "redacted".into();
    store(&mut db, &input, true).unwrap();
    input["requestId"] = "update".into();
    input["memory"]["revision"] = 2.into();
    input["memory"]["text"] = "phone correction".into();
    store(&mut db, &input, false).unwrap();
    let pid = pid.as_str().unwrap();
    let remote = memory::snapshot(&db, pid).unwrap();
    assert_eq!(remote["memories"][0]["text"], "phone correction");
    assert_eq!(remote["memories"][0]["revision"], 3);
    write(
        &mut db,
        json!({"op":"removeProject","projectId":pid,"id":pid,"revision":1}),
    );
    assert_eq!(
        memory::snapshot_for_ui(&db, pid, true).unwrap()["memories"],
        json!([])
    );
    assert_eq!(
        project_view(&mut db, "scope", true, pid).unwrap_err(),
        "COUNCIL_NOT_FOUND"
    );
}

fn assigned(db: &mut Connection, pid: &Value) {
    write(
        db,
        json!({"op":"assign","sessionId":"s","previousProjectId":null,"projectId":pid}),
    );
}

fn accepted(db: &mut Connection, pid: &Value, key: &str) -> Value {
    let req = json!({"op":"submit","requestId":key,"sessionId":"s","projectId":pid,"phase":"review","intent":"delegate","text":"Review order","accept":"stable order","nowMs":now()});
    mutate(db, |tx| {
        assert!(ledger::reserve(tx, &req)?.is_none());
        let mut receipt = ledger::apply(tx, &req)?;
        watch::handoff(tx, field(&receipt, "entryId")?, "review", now())?;
        receipt["status"] = "accepted".into();
        receipt["runId"] = format!("run-{key}").into();
        ledger::settle(tx, &receipt)?;
        Ok(receipt["entryId"].clone())
    })
    .unwrap()
}

fn entry(db: &Connection, id: &Value) -> Value {
    ledger::read_entries(db, Some(id.as_str().unwrap()))
        .unwrap()
        .pop()
        .unwrap()
}

fn correct(db: &mut Connection, id: &Value, note: &str) {
    let revision = entry(db, id)["revision"].clone();
    write(
        db,
        json!({"op":"resolveWork","id":id,"revision":revision,"buildId":"v1","outcome":"rework","evidence":note}),
    );
}

#[test]
fn corrected_evidence_replaces_a_candidate_but_never_overwrites_a_confirmed_note() {
    let (mut db, pid) = setup();
    assigned(&mut db, &pid);
    let id = accepted(&mut db, &pid, "order");
    let notes = |db: &Connection| {
        memory::snapshot_for_ui(db, pid.as_str().unwrap(), true).unwrap()["memories"].take()
    };
    correct(&mut db, &id, "wrong order");
    let before = notes(&db);
    correct(&mut db, &id, "wrong tie break");
    let after = notes(&db);
    assert_eq!(after.as_array().unwrap().len(), 1);
    assert_eq!(before[0]["id"], after[0]["id"]);
    assert_eq!(after[0]["revision"], 2);
    assert!(field(&after[0], "text")
        .unwrap()
        .contains("wrong tie break"));
    let mut note = after[0].clone();
    note.as_object_mut().unwrap().remove("state");
    note["text"] = "Preserve tie order".into();
    write(&mut db, json!({"op":"saveMemory","memory":note}));
    correct(&mut db, &id, "yet another report");
    let revision = entry(&db, &id)["revision"].clone();
    write(
        &mut db,
        json!({"op":"forgetEntry","projectId":pid,"id":id,"revision":revision}),
    );
    assert_eq!(notes(&db)[0]["state"], "active");
    assert_eq!(notes(&db)[0]["text"], "Preserve tie order");
    let other = accepted(&mut db, &pid, "other");
    correct(&mut db, &other, "check totals");
    assert_eq!(notes(&db).as_array().unwrap().len(), 2);
    correct(&mut db, &other, "password=synthetic");
    assert_eq!(
        notes(&db).as_array().unwrap().len(),
        1,
        "unsafe corrections must retire stale drafts"
    );
}

#[test]
fn a_failed_observation_stays_pending_but_cannot_follow_a_detached_session() {
    let _home = TestHome::new("council-verification");
    let (mut db, pid) = setup();
    assigned(&mut db, &pid);
    let id = accepted(&mut db, &pid, "verification");
    correct(&mut db, &id, "Order regressed");
    // A schema fault inside the observer must not lose the ledger decision.
    db.execute_batch("ALTER TABLE council_care_duties RENAME TO unavailable_duties")
        .unwrap();
    assert_eq!(watch::refresh(&mut db).unwrap_err(), STORAGE);
    assert!(watch::has_pending(&db).unwrap());
    db.execute_batch("ALTER TABLE unavailable_duties RENAME TO council_care_duties")
        .unwrap();
    write(
        &mut db,
        json!({"op":"assign","sessionId":"s","previousProjectId":pid,"projectId":null}),
    );
    watch::refresh(&mut db).unwrap();
    assert!(!watch::has_pending(&db).unwrap());
    assert_eq!(entry(&db, &id)["status"], "rework");
    assert_eq!(care::snapshot(&db).unwrap()["incidents"], json!([]));
}

#[test]
fn a_late_probe_failure_cannot_replace_a_committed_assignment_or_decline_a_send() {
    let (mut db, pid) = setup();
    let req = json!({"op":"assign","requestId":"device","nowMs":now(),"sessionId":"s","projectId":pid,"previousProjectId":null});
    let saved = store(&mut db, &req, false).unwrap();
    assert_eq!(decline_probe(&mut db, &req).unwrap(), saved);
    let submit = json!({"op":"submit","requestId":"send","sessionId":"s"});
    assert_eq!(decline_probe(&mut db, &submit).unwrap_err(), INVALID);
    assert!(ledger::lookup(&db, "send").unwrap().is_none());
    assert_eq!(
        ledger::membership(&db).unwrap()["projects"][0]["sessionIds"],
        json!(["s"])
    );
}

#[test]
fn an_invalid_projection_must_not_erase_an_existing_snapshot() {
    let initial = status("host", true);
    let mut view = initial.clone();
    assert_eq!(merge(&mut view, json!([])).unwrap_err(), STORAGE);
    assert_eq!(view, initial);
}

#[test]
fn a_failed_duty_write_rolls_back_the_project_pause_and_its_receipt() {
    let (mut db, pid) = setup();
    assigned(&mut db, &pid);
    let draft = write(
        &mut db,
        json!({"op":"saveDuty","duty":{"projectId":pid,"sourceId":"s","title":"Check","target":"v1","check":"Orders","freshnessMs":60000,"expiresAtMs":now()+3600000}}),
    );
    write(
        &mut db,
        json!({"op":"controlDuty","action":"activate","id":draft["entryId"],"revision":1}),
    );
    let pause = json!({"op":"saveProject","requestId":"pause","nowMs":now(),"id":pid,"revision":2,"name":"Orders","description":"","brief":"","goal":"Faster","paused":true});
    // Simulate a partially migrated store whose write trigger references a
    // missing table. This is a storage error, not a competing revision.
    db.execute_batch("CREATE TRIGGER broken AFTER UPDATE ON council_care_duties BEGIN INSERT INTO missing_audit VALUES(NEW.id); END;").unwrap();
    assert_eq!(store(&mut db, &pause, true).unwrap_err(), STORAGE);
    assert!(ledger::lookup(&db, "pause").unwrap().is_none());
    assert_eq!(
        ledger::membership(&db).unwrap()["projects"][0]["paused"],
        false
    );
    assert_eq!(care::snapshot(&db).unwrap()["duties"][0]["state"], "active");
    db.execute_batch("DROP TRIGGER broken").unwrap();
    store(&mut db, &pause, true).unwrap();
    write(&mut db, json!({"op":"enable","enabled":false}));
    let duty = care::snapshot(&db).unwrap()["duties"][0].take();
    assert_eq!(duty["state"], "paused");
    assert_eq!(duty["revision"], 3, "disable must not pause it again");
}

#[test]
fn project_pause_revokes_duty_and_blocks_resume_or_deletion_until_explicitly_ended() {
    let (mut db, pid) = setup();
    assigned(&mut db, &pid);
    let draft = write(
        &mut db,
        json!({"op":"saveDuty","duty":{"projectId":pid,"sourceId":"s","title":"Check","target":"v1","check":"Orders","freshnessMs":60000,"expiresAtMs":now()+3600000}}),
    );
    let id = &draft["entryId"];
    write(
        &mut db,
        json!({"op":"controlDuty","action":"activate","id":id,"revision":1}),
    );
    let project = ledger::membership(&db).unwrap()["projects"][0].take();
    write(
        &mut db,
        json!({"op":"saveProject","id":pid,"revision":project["revision"],"name":"Orders","description":"","brief":"","goal":"Faster","paused":true}),
    );
    assert_eq!(care::snapshot(&db).unwrap()["duties"][0]["state"], "paused");
    let resume = json!({"op":"controlDuty","id":id,"action":"resume","revision":3,"requestId":"try","nowMs":now()});
    assert_eq!(
        store(&mut db, &resume, false).unwrap_err(),
        "COUNCIL_PAUSED"
    );
    let remove = json!({"op":"removeProject","projectId":pid,"id":pid,"revision":3,"requestId":"remove","nowMs":now()});
    assert_eq!(
        store(&mut db, &remove, false).unwrap_err(),
        "COUNCIL_DUTY_BLOCKED"
    );
    assert!(ledger::lookup(&db, "remove").unwrap().is_none());
    write(
        &mut db,
        json!({"op":"controlDuty","action":"end","id":id,"revision":3}),
    );
    write(
        &mut db,
        json!({"op":"assign","sessionId":"s","previousProjectId":pid,"projectId":null}),
    );
    write(
        &mut db,
        json!({"op":"removeProject","id":pid,"projectId":pid,"revision":4}),
    );
    assert_eq!(ledger::membership(&db).unwrap()["projects"], json!([]));
}
