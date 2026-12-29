use super::*;
use crate::council::ledger;
use std::path::Path;

fn open(path: &Path) -> Connection {
    let db = ledger::open(path).unwrap();
    init(&db).unwrap();
    db
}

fn memory() -> Connection {
    open(Path::new(":memory:"))
}

// Exercise the same reservation, receipt and rollback boundary as the host.
fn store(db: &mut Connection, req: Value) -> Result<Value> {
    let tx = db.transaction().unwrap();
    if let Some(saved) = ledger::reserve(&tx, &req)? {
        return Ok(saved);
    }
    let receipt = match req["op"].as_str() {
        Some("saveProject" | "removeProject") => ledger::apply(&tx, &req)?,
        _ => apply(&tx, &req)?,
    };
    ledger::settle(&tx, &receipt)?;
    tx.commit().unwrap();
    Ok(receipt)
}

fn project(db: &mut Connection, key: &str) -> String {
    let req = json!({"requestId":key,"op":"saveProject","name":"Example","brief":"",
        "goal":"","description":"","paused":false});
    store(db, req).unwrap()["entryId"].as_str().unwrap().into()
}

fn snooze(key: &str, session: &str, question: &str, until: i64) -> Value {
    json!({"op":"snooze","requestId":key,"sessionId":session,"questionId":question,
        "nowMs":100,"untilMs":until})
}

fn phase(key: &str, project: &str, phase: &str, mode: &str, rev: i64) -> Value {
    json!({"op":"phaseParticipation","requestId":key,"projectId":project,"phase":phase,
        "participation":mode,"revision":rev})
}

#[test]
fn exact_identity_expiry_and_replay_do_not_claim_or_answer_a_question() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("council.db");
    let mut db = open(&path);
    let mut first = snooze("a", "s", "v1", 200);
    first["kind"] = json!("decision");
    let saved = store(&mut db, first.clone()).unwrap();
    assert_eq!(
        saved,
        json!({"status":"saved","requestId":"a","sessionId":"s"})
    );
    store(&mut db, snooze("b", "s", "v2", 300)).unwrap();
    store(&mut db, snooze("c", "t", "v1", 400)).unwrap();
    drop(db);
    let mut db = open(&path);
    assert_eq!(
        snapshot(&db, 199).unwrap()["attention"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    store(&mut db, snooze("d", "s", "v1", 0)).unwrap();
    first["nowMs"] = json!(150);
    assert_eq!(store(&mut db, first).unwrap(), saved);
    assert_eq!(
        snapshot(&db, 150).unwrap()["attention"],
        json!([
            {"sessionId":"s","questionId":"v2","untilMs":300},
            {"sessionId":"t","questionId":"v1","untilMs":400}
        ])
    );
    let tx = db.transaction().unwrap();
    assert_eq!(
        snapshot(&tx, 300).unwrap()["attention"],
        json!([
            {"sessionId":"t","questionId":"v1","untilMs":400}
        ])
    );
    assert_eq!(snapshot(&tx, 400).unwrap()["attention"], json!([]));
    for (session, question) in [("s", "v1"), ("s", "v2"), ("t", "v1")] {
        let answer = json!({"op":"answer","requestId":format!("reply-{session}-{question}"),
            "sessionId":session,"questionId":question,"selectedIds":["one"],"text":""});
        assert!(ledger::reserve(&tx, &answer).unwrap().is_none());
    }
}

#[test]
fn rescheduling_keeps_deadlines_and_invitation_metadata_across_devices() {
    let mut db = memory();
    store(&mut db, snooze("a", "s", "1", 120)).unwrap();
    let mut invite = snooze("b", "t", "2", 160);
    invite["kind"] = json!("invitation");
    invite["dueMs"] = json!(190);
    store(&mut db, invite).unwrap();
    store(&mut db, snooze("c", "t", "2", 170)).unwrap();
    for (key, due) in [("d", None), ("e", Some(500)), ("f", Some(99))] {
        let mut late = snooze(key, "t", "2", 190);
        if let Some(due) = due {
            late["dueMs"] = json!(due);
        }
        assert_eq!(store(&mut db, late).unwrap_err(), CONFLICT);
        assert!(ledger::lookup(&db, key).unwrap().is_none());
    }
    let mut overdue = snooze("g", "u", "3", 101);
    overdue["dueMs"] = json!(100);
    assert_eq!(store(&mut db, overdue).unwrap_err(), CONFLICT);
    assert_eq!(
        snapshot(&db, 100).unwrap()["attention"],
        json!([
            {"sessionId":"t","questionId":"2","untilMs":170,"kind":"invitation","dueMs":190},
            {"sessionId":"s","questionId":"1","untilMs":120}
        ])
    );
    assert_eq!(snapshot(&db, 170).unwrap()["attention"], json!([]));
}

#[test]
fn a_woken_or_cancelled_reminder_does_not_let_an_old_client_skip_the_deadline() {
    for cancel in [false, true] {
        let mut db = memory();
        let mut initial = snooze("first", "s", "v1", 150);
        initial["dueMs"] = json!(200);
        store(&mut db, initial).unwrap();
        if cancel {
            store(&mut db, snooze("cancel", "s", "v1", 0)).unwrap();
        }
        let now = if cancel { 125 } else { 150 };
        assert_eq!(snapshot(&db, now).unwrap()["attention"], json!([]));
        let mut other = snooze("second", "s", "v2", 400);
        other["nowMs"] = json!(now);
        store(&mut db, other).unwrap();
        let mut late = snooze("late", "s", "v1", 300);
        late["nowMs"] = json!(now);
        assert_eq!(store(&mut db, late).unwrap_err(), CONFLICT);

        let mut next = snooze("next", "t", "v3", 400 + MAX_SNOOZE_MS);
        next["nowMs"] = json!(300 + MAX_SNOOZE_MS);
        store(&mut db, next).unwrap();
        let retained: i64 = db
            .query_row("SELECT count(*) FROM council_attention_snoozes", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(retained, 1);
    }
}

#[test]
fn a_known_deadline_remains_visible_after_wake_only_for_the_same_live_question() {
    let mut db = memory();
    let mut input = snooze("first", "s", "v1", 150);
    input["dueMs"] = json!(200);
    store(&mut db, input).unwrap();
    let mut view = json!({"sessions":[{"id":"s","status":"waiting","question":{"id":"v1"}},
        {"id":"other","status":"waiting","question":{"id":"v1"}},
        {"id":"queue","status":"waiting"}]});
    let read = |v: &Value, at| for_reader(&db, &v["sessions"], at).unwrap()["attention"].clone();
    assert_eq!(read(&view, 130)[0]["untilMs"], 150);
    let awake = read(&view, 150);
    assert_eq!(
        awake,
        json!([{"sessionId":"s","questionId":"v1","dueMs":200,"untilMs":0}])
    );
    assert_eq!(
        read(&view, 210),
        awake,
        "overdue is not the same as answered"
    );
    view["sessions"][0]["question"]["id"] = "v2".into();
    assert_eq!(read(&view, 150), json!([]));
    assert_eq!(read(&json!({"sessions":[]}), 150), json!([]));
}

#[test]
fn invalid_native_approval_and_bad_timestamps_are_not_snoozable() {
    let mut db = memory();
    for (field, bad) in [
        ("kind", json!("approval")),
        ("kind", Value::Null),
        ("kind", json!("other")),
        ("op", json!("answer")),
        ("questionId", json!("")),
        ("sessionId", json!(" s")),
        ("questionId", json!("a\0b")),
        ("sessionId", json!("x".repeat(513))),
        ("untilMs", json!(-1)),
        ("untilMs", json!(100)),
        ("untilMs", json!(101.5)),
        ("untilMs", json!(MAX_SNOOZE_MS + 101)),
        ("nowMs", Value::Null),
        ("dueMs", json!("200")),
        ("dueMs", json!(i64::MAX)),
        ("dueMs", Value::Null),
    ] {
        let mut req = snooze("invalid", "s", "v1", 150);
        req[field] = bad;
        assert_eq!(store(&mut db, req.clone()).unwrap_err(), INVALID, "{req}");
    }
    assert_eq!(snapshot(&db, 100).unwrap()["attention"], json!([]));
}

#[test]
fn full_queue_preserves_existing_reminders_and_reuses_only_expired_slots() {
    let mut db = memory();
    let tx = db.transaction().unwrap();
    for n in 0..MAX_REMINDERS {
        apply(
            &tx,
            &snooze(&format!("add-{n}"), &format!("s-{n}"), "q", 200 + n),
        )
        .unwrap();
    }
    tx.commit().unwrap();
    let mut extra = snooze("extra", "other", "q", 400);
    assert_eq!(store(&mut db, extra.clone()).unwrap_err(), "COUNCIL_LIMIT");
    store(&mut db, snooze("update", "s-1", "q", 900)).unwrap();
    let before = snapshot(&db, 100).unwrap();
    let rows = before["attention"].as_array().unwrap();
    assert_eq!(rows.len(), MAX_REMINDERS as usize);
    assert_eq!(rows.first().unwrap()["sessionId"], "s-0");
    assert_eq!(rows.last().unwrap()["untilMs"], 900);
    extra["nowMs"] = json!(200);
    store(&mut db, extra).unwrap();
    let after = snapshot(&db, 200).unwrap();
    let rows = after["attention"].as_array().unwrap();
    assert_eq!(rows.len(), MAX_REMINDERS as usize);
    assert!(rows.iter().any(|row| row["sessionId"] == "other"));
    assert!(!rows.iter().any(|row| row["sessionId"] == "s-0"));
}

#[test]
fn phase_overrides_use_independent_cas_and_cascade_only_with_their_project() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("council.db");
    let mut db = open(&path);
    let p = project(&mut db, "p");
    let q = project(&mut db, "q");
    let mut peer = open(&path);
    assert_eq!(preference(&db, &p, "plan").unwrap(), None);
    let create = phase("a", &p, "plan", "explore", 0);
    let receipt = store(&mut db, create.clone()).unwrap();
    assert_eq!(
        receipt,
        json!({"entryId":p,"requestId":"a","status":"saved"})
    );
    assert_eq!(
        store(&mut peer, phase("b", &p, "plan", "delegate", 0)).unwrap_err(),
        CONFLICT
    );
    assert_eq!(
        store(&mut peer, phase("c", &p, "review", "delegate", 1)).unwrap_err(),
        CONFLICT
    );
    store(&mut peer, phase("d", &p, "plan", "lead", 1)).unwrap();
    assert_eq!(
        store(&mut db, phase("e", &p, "plan", "decisions", 1)).unwrap_err(),
        CONFLICT
    );
    assert_eq!(store(&mut db, create).unwrap(), receipt);
    store(&mut db, phase("f", &p, "implement", "delegate", 0)).unwrap();
    store(&mut db, phase("g", &q, "review", "decisions", 0)).unwrap();
    assert_eq!(
        preference(&peer, &p, "plan").unwrap().as_deref(),
        Some("lead")
    );
    assert_eq!(
        preference(&peer, &p, "implement").unwrap().as_deref(),
        Some("delegate")
    );
    assert_eq!(preference(&peer, &q, "plan").unwrap(), None);
    let state = snapshot(&peer, 100).unwrap();
    assert!(state["phasePreferences"]
        .as_array()
        .unwrap()
        .contains(&json!({
            "projectId":p,"phase":"plan","participation":"lead","revision":2
        })));
    // No project-wide participation change and no project revision bump.
    assert!(ledger::snapshot(&peer).unwrap()["projects"]
        .as_array()
        .unwrap()
        .iter()
        .all(|record| record["participation"] == "decisions" && record["revision"] == 1));
    store(
        &mut db,
        json!({"op":"removeProject","requestId":"remove","projectId":p,"id":p,"revision":1}),
    )
    .unwrap();
    assert_eq!(preference(&peer, &p, "plan").unwrap(), None);
    assert_eq!(
        snapshot(&peer, 100).unwrap()["phasePreferences"],
        json!([
            {"projectId":q,"phase":"review","participation":"decisions","revision":1}
        ])
    );
    assert_eq!(
        store(&mut peer, phase("h", &p, "plan", "lead", 0)).unwrap_err(),
        "COUNCIL_NOT_FOUND"
    );
}

#[test]
fn unknown_phase_mode_and_invalid_revisions_never_create_defaults() {
    let mut db = memory();
    let p = project(&mut db, "p");
    for req in [
        phase("a", &p, "release", "lead", 0),
        phase("b", &p, "plan", "approve", 0),
        phase("c", &p, "review", "lead", -1),
        phase("d", &p, "implement", "lead", i64::MAX),
    ] {
        assert_eq!(store(&mut db, req).unwrap_err(), INVALID);
    }
    assert_eq!(
        snapshot(&db, 100).unwrap(),
        json!({"attention":[],"phasePreferences":[]})
    );
}

#[test]
fn unknown_schema_does_not_reset_existing_reminders() {
    let mut db = memory();
    store(&mut db, snooze("save", "session", "question", 500)).unwrap();
    let before = snapshot(&db, 101).unwrap();
    db.execute("UPDATE council_attention_meta SET version=99", [])
        .unwrap();
    assert_eq!(init(&db).unwrap_err(), "COUNCIL_SCHEMA");
    assert!(db.is_autocommit());
    assert_eq!(snapshot(&db, 101).unwrap(), before);
    assert_eq!(init(&db).unwrap_err(), "COUNCIL_SCHEMA");
}
