use super::*;
use std::sync::{Arc, Barrier};

fn db() -> Connection {
    open(Path::new(":memory:")).unwrap()
}

fn mutate(db: &Connection, mut request: Value) -> Result<Value> {
    if request.get("requestId").is_none() {
        request["requestId"] = Uuid::new_v4().to_string().into();
    }
    request["nowMs"] = json!(1234);
    let tx = db.unchecked_transaction().unwrap();
    let receipt = match reserve(&tx, &request)? {
        Some(prior) => prior,
        None => {
            let result = apply(&tx, &request)?;
            settle(&tx, &result)?;
            result
        }
    };
    tx.commit().unwrap();
    Ok(receipt)
}

fn update(db: &Connection, value: Value) -> Result<()> {
    let tx = db.unchecked_transaction().unwrap();
    settle(&tx, &value)?;
    tx.commit().unwrap();
    Ok(())
}

fn project(db: &Connection) -> Value {
    mutate(db,json!({"op":"saveProject","name":"Example","goal":"faster", "description":"", "brief":"no release", "paused":false})).unwrap()["entryId"].clone()
}

fn find(db: &Connection, collection: &str, key: &Value) -> Value {
    snapshot(db).unwrap()[collection]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == *key)
        .unwrap()
        .clone()
}

#[test]
fn recovery_verification_and_feedback_stay_bound_to_the_original_build_and_work() {
    let conn = db();
    let p = project(&conn);
    mutate(
        &conn,
        json!({"op":"assign","sessionId":"s","previousProjectId":null,"projectId":p}),
    )
    .unwrap();
    let entry = mutate(&conn, submit(&p)).unwrap()["entryId"].clone();
    let current = || find(&conn, "entries", &entry);
    let resolve = |rev: &Value, outcome: &str, build: &str, evidence: &str| {
        mutate(
            &conn,
            json!({
                "op":"resolveWork","id":entry,"revision":rev,"outcome":outcome,"buildId":build,"evidence":evidence
            }),
        )
    };
    for state in ["pending", "unknown"] {
        update(&conn, json!({"requestId":"work","status":state})).unwrap();
        let row = current();
        assert_eq!(row["status"], state);
        assert_eq!(
            resolve(&row["revision"], "delivered", "r1", "artifact").unwrap_err(),
            CONFLICT
        );
        assert_eq!(
            mutate(
                &conn,
                json!({"op":"forgetEntry","projectId":p,"id":entry,"revision":row["revision"]})
            )
            .unwrap_err(),
            CONFLICT
        );
    }
    let accepted = json!({"requestId":"work","status":"accepted","runId":"run"});
    update(&conn, accepted.clone()).unwrap();
    let row = current();
    assert_eq!(row["status"], "accepted");
    assert_eq!(row["accept"], "same results");
    assert_eq!(row["runId"], "run");
    let rev = &row["revision"];
    assert_eq!(resolve(rev, "delivered", "r1", " ").unwrap_err(), INVALID);
    assert_eq!(
        resolve(rev, "delivered", "", "artifact").unwrap_err(),
        INVALID
    );
    resolve(rev, "delivered", "r1", "artifact").unwrap();
    assert_eq!(resolve(rev, "failed", "r1", "late").unwrap_err(), CONFLICT);
    let delivered = current();
    assert_eq!(
        resolve(&delivered["revision"], "verified", "r2", "old proof").unwrap_err(),
        CONFLICT
    );
    resolve(&delivered["revision"], "verified", "r1", "tested r1").unwrap();
    let verified = current();
    update(&conn, accepted).unwrap();
    assert_eq!(current(), verified);
    assert_eq!(mutate(&conn, submit(&p)).unwrap()["status"], "accepted");
    let second = project(&conn);
    mutate(
        &conn,
        json!({"op":"assign","sessionId":"s","previousProjectId":p,"projectId":second}),
    )
    .unwrap();
    let feedback = |rev: &Value, build: &str| {
        mutate(
            &conn,
            json!({"op":"feedback","sourceId":entry,"revision":rev,"buildId":build,"text":"CJK case fails","projectId":second}),
        )
    };
    assert_eq!(
        feedback(&delivered["revision"], "r1").unwrap_err(),
        CONFLICT
    );
    assert_eq!(feedback(&verified["revision"], "r2").unwrap_err(), CONFLICT);
    let report = feedback(&verified["revision"], "r1").unwrap();
    let report_row = find(&conn, "entries", &report["entryId"]);
    assert_eq!(report_row["projectId"], p);
    assert_eq!(report_row["sessionId"], "s");
    assert_eq!(report_row["sourceId"], entry);
    assert_eq!(report_row["buildId"], "r1");
    assert_eq!(report_row["status"], "saved");
    assert_eq!(current(), verified);
    assert_eq!(
        mutate(
            &conn,
            json!({"op":"forgetEntry","projectId":p,"id":entry,"revision":verified["revision"]})
        )
        .unwrap_err(),
        CONFLICT
    );
    resolve(&verified["revision"], "rework", "r1", "reproduced").unwrap();
    resolve(&current()["revision"], "delivered", "r2", "new artifact").unwrap();
    assert_eq!(current()["status"], "delivered");
    assert_eq!(
        feedback(&current()["revision"], "r1").unwrap_err(),
        CONFLICT
    );
    assert_eq!(conn.query_row("SELECT evidence FROM council_outcomes WHERE work_id=? AND build_id='r1' AND outcome='verified'",[entry.as_str().unwrap()],|r|r.get::<_,String>(0)).unwrap(),"tested r1");
    assert_eq!(find(&conn, "entries", &report["entryId"]), report_row);
}

#[test]
fn rejected_dispatch_never_becomes_delivery_and_unrelated_runs_cannot_close_it() {
    let conn = db();
    let project = project(&conn);
    let entry = mutate(&conn, submit(&project)).unwrap()["entryId"].clone();
    update(&conn, json!({"requestId":"work","status":"pending"})).unwrap();
    update(
        &conn,
        json!({"requestId":"work","status":"rejected","detail":"BLOCKED"}),
    )
    .unwrap();
    let row = find(&conn, "entries", &entry);
    assert_eq!(row["status"], "failed");
    assert_eq!(
        update(
            &conn,
            json!({"requestId":"work","status":"accepted","runId":"other"})
        )
        .unwrap_err(),
        CONFLICT
    );
    assert_eq!(mutate(&conn,json!({"op":"resolveWork","id":entry,"revision":row["revision"],"outcome":"delivered","buildId":"r2","evidence":"e"})).unwrap_err(),CONFLICT);
}

#[test]
fn work_on_an_unassigned_session_never_inherits_a_later_project() {
    let conn = db();
    let mut request = submit(&Value::Null);
    request.as_object_mut().unwrap().remove("projectId");
    let work = mutate(&conn, request).unwrap();
    let entry = &work["entryId"];
    update(
        &conn,
        json!({"requestId":"work", "status":"accepted", "runId":"r"}),
    )
    .unwrap();
    let p = project(&conn);
    mutate(
        &conn,
        json!({"op":"assign","sessionId":"s","previousProjectId":null,"projectId":p}),
    )
    .unwrap();
    let revision = find(&conn, "entries", entry)["revision"].clone();
    mutate(
        &conn,
        json!({
            "op":"resolveWork", "id":entry, "revision":revision, "outcome":"failed",
            "buildId":"candidate", "evidence":"missing artifact"
        }),
    )
    .unwrap();
    let result = find(&conn, "entries", entry);
    assert!(result.get("projectId").is_none());
    let owner: Option<String> = conn
        .query_row(
            "SELECT e.project_id FROM council_outcomes o JOIN council_entries e ON o.work_id=e.id",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(owner, None);
}

#[test]
fn newly_created_session_binds_once_to_pending_work() {
    let conn = db();
    let p = project(&conn);
    let mut request = submit(&p);
    request.as_object_mut().unwrap().remove("sessionId");
    let work = mutate(&conn, request).unwrap();
    let entry = &work["entryId"];
    update(&conn, json!({"requestId":"work","status":"pending"})).unwrap();
    update(
        &conn,
        json!({"requestId":"work","status":"pending","sessionId":"new"}),
    )
    .unwrap();
    let bound = find(&conn, "entries", entry);
    assert_eq!(bound["sessionId"], "new");
    assert_eq!(
        update(
            &conn,
            json!({"requestId":"work","status":"pending","sessionId":"other"})
        )
        .unwrap_err(),
        CONFLICT
    );
    assert_eq!(
        update(
            &conn,
            json!({"requestId":"work","status":"accepted","runId":"r","entryId":"other"})
        )
        .unwrap_err(),
        CONFLICT
    );
    update(
        &conn,
        json!({"requestId":"work","status":"accepted","runId":"r"}),
    )
    .unwrap();
    assert_eq!(find(&conn, "entries", entry)["status"], "accepted");
}

fn answer(key: &str) -> Value {
    json!({"requestId":key,"op":"answer","sessionId":"s","questionId":"q:1", "selectedIds":["a"],"text":"private supplement"})
}

fn submit(project: &Value) -> Value {
    json!({"requestId":"work", "op":"submit", "projectId":project,"sessionId":"s", "intent":"delegate", "phase":"implement", "text":"Improve search", "accept":"same results"})
}

#[test]
fn account_paths_wal_and_migration_survive_reopen_but_not_foreign_schemas() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("one.db");
    let conn = open(&path).unwrap();
    assert_eq!(
        snapshot(&conn).unwrap(),
        json!({"enabled":false,"projects":[],"receipts":[],"entries":[]})
    );
    assert_eq!(
        conn.pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0))
            .unwrap(),
        "wal"
    );
    for p in ["foreign_keys", "busy_timeout", "user_version"] {
        assert!(
            conn.pragma_query_value(None, p, |r| r.get::<_, i64>(0))
                .unwrap()
                > 0
        );
    }
    mutate(&conn, json!({"op":"enable","enabled":true})).unwrap();
    let p = project(&conn);
    let state = snapshot(&conn).unwrap();
    assert_eq!(state["enabled"], true);
    assert_eq!(state["projects"][0]["id"], p);
    drop(conn);
    assert_eq!(snapshot(&open(&path).unwrap()).unwrap(), state);
    let other = open(&dir.path().join("two.db")).unwrap();
    assert_eq!(snapshot(&other).unwrap()["projects"], json!([]));
    assert_eq!(snapshot(&other).unwrap()["enabled"], false);
    let conn = open(&path).unwrap();
    conn.pragma_update(None, "user_version", 100).unwrap();
    assert_eq!(open(&path).unwrap_err(), STORAGE);
    assert_eq!(
        conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        100
    );
    let foreign = dir.path().join("foreign.db");
    Connection::open(&foreign)
        .unwrap()
        .execute_batch("CREATE TABLE other(data TEXT);")
        .unwrap();
    assert_eq!(open(&foreign).unwrap_err(), STORAGE);
}

#[test]
fn membership_is_compare_and_swap_and_changes_both_revisions() {
    let conn = db();
    let a = project(&conn);
    let b = project(&conn);
    let assign = |old: &Value, new: &Value| {
        mutate(
            &conn,
            json!({"op":"assign","sessionId":"s","projectId":new,"previousProjectId":old}),
        )
    };
    assign(&Value::Null, &a).unwrap();
    assert_eq!(assign(&Value::Null, &b).unwrap_err(), CONFLICT);
    let remove = |key: &Value, rev| {
        mutate(
            &conn,
            json!({"op":"removeProject","id":key,"projectId":key,"revision":rev}),
        )
    };
    assert_eq!(remove(&a, 2).unwrap_err(), CONFLICT);
    assign(&a, &b).unwrap();
    let first = find(&conn, "projects", &a);
    assert_eq!(first["sessionIds"], json!([]));
    assert_eq!(first["revision"], 3);
    let second = find(&conn, "projects", &b);
    assert_eq!(second["sessionIds"], json!(["s"]));
    assert_eq!(second["revision"], 2);
    assert_eq!(assign(&a, &Value::Null).unwrap_err(), CONFLICT);
    assert_eq!(assign(&b, &json!("missing")).unwrap_err(), NOT_FOUND);
    assert_eq!(remove(&a, 1).unwrap_err(), CONFLICT);
    remove(&a, 3).unwrap();
    assign(&b, &Value::Null).unwrap();
    remove(&b, 3).unwrap();
    assert_eq!(snapshot(&conn).unwrap()["projects"], json!([]));
}

#[test]
fn participation_survives_edits_and_paused_project_blocks_new_dispatch_not_notes() {
    let conn = db();
    let p = project(&conn);
    mutate(
        &conn,
        json!({"op":"participation","id":p,"revision":1,"participation":"lead"}),
    )
    .unwrap();
    let mut edit = json!({"op":"saveProject","id":p,"revision":1,"name":"New","description":"d","goal":"g","brief":"b","paused":true});
    assert_eq!(mutate(&conn, edit.clone()).unwrap_err(), CONFLICT);
    edit["revision"] = json!(2);
    mutate(&conn, edit).unwrap();
    let row = find(&conn, "projects", &p);
    assert_eq!(row["participation"], "lead");
    assert_eq!(row["name"], "New");
    assert_eq!(mutate(&conn, submit(&p)).unwrap_err(), "COUNCIL_PAUSED");
    assert_eq!(lookup(&conn, "work").unwrap(), None);
    mutate(
        &conn,
        json!({"op":"saveEntry","projectId":p,"kind":"idea","text":"just a note"}),
    )
    .unwrap();
    assert_eq!(
        mutate(
            &conn,
            json!({"op":"removeProject","projectId":p,"id":p,"revision":3})
        )
        .unwrap_err(),
        CONFLICT
    );
}

#[test]
fn invalid_inputs_roll_back_entire_reservation_and_do_not_echo_content() {
    let conn = db();
    for mut bad in [
        json!({"op":"enable","enabled":1}),
        json!({"op":"saveProject","name":"secret","description":"d","goal":"","brief":"","paused":false,"revision":1}),
        json!({"op":"saveEntry","kind":"work","text":"secret"}),
        json!({"op":"saveEntry","kind":"idea","text":" "}),
        json!({"op":"saveEntry","kind":"idea","text":"x".repeat(TEXT_LIMIT+1)}),
        json!({"op":"assign","projectId":null,"sessionId":"s"}),
        json!({"op":"participation","id":"p","revision":1,"participation":"secret"}),
    ] {
        bad["requestId"] = "same".into();
        assert_eq!(mutate(&conn, bad).unwrap_err(), INVALID);
        assert_eq!(lookup(&conn, "same").unwrap(), None);
    }
    mutate(
        &conn,
        json!({"requestId":"same","op":"enable","enabled":true}),
    )
    .unwrap();
    assert_eq!(
        snapshot(&conn).unwrap()["receipts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn attention_is_not_resolution_and_forgetting_is_scoped_and_not_undone_by_replay() {
    let conn = db();
    let idea = json!({"op":"saveEntry","kind":"idea","text":"猫🐾\nline two","requestId":"note"});
    let entry = mutate(&conn, idea.clone()).unwrap()["entryId"].clone();
    let mark = json!({"op":"mark","id":entry,"revision":1,"seen":true,"pinned":true,"folded":true});
    mutate(&conn, mark.clone()).unwrap();
    assert_eq!(mutate(&conn, mark).unwrap_err(), CONFLICT);
    let row = find(&conn, "entries", &entry);
    assert_eq!(row["status"], "saved");
    assert_eq!(row["title"], "猫🐾");
    assert!(row.get("projectId").is_none());
    for flag in ["seen", "pinned", "folded"] {
        assert_eq!(row[flag], true);
    }
    assert_eq!(
        mutate(
            &conn,
            json!({"op":"mark","id":entry,"revision":2,"pinned":1})
        )
        .unwrap_err(),
        INVALID
    );
    let forget = |scope: &str, rev| {
        mutate(
            &conn,
            json!({"op":"forgetEntry","id":entry,"revision":rev,"projectId":scope}),
        )
    };
    assert_eq!(forget("other", 2).unwrap_err(), CONFLICT);
    assert_eq!(forget("", 1).unwrap_err(), CONFLICT);
    forget("", 2).unwrap();
    assert_eq!(mutate(&conn, idea).unwrap()["entryId"], entry);
    assert_eq!(snapshot(&conn).unwrap()["entries"], json!([]));
}

#[test]
fn unresolved_receipts_outlive_the_recent_window_and_old_ids_stay_reserved() {
    let conn = db();
    let tx = conn.unchecked_transaction().unwrap();
    assert!(reserve(&tx, &answer("offline")).unwrap().is_none());
    settle(&tx, &json!({"requestId":"offline", "status":"unknown"})).unwrap();
    for n in 0..205 {
        let request = json!({"requestId":format!("edit-{n}"), "op":"enable", "enabled":true});
        assert!(reserve(&tx, &request).unwrap().is_none());
        settle(&tx, &apply(&tx, &request).unwrap()).unwrap();
    }
    tx.commit().unwrap();
    let state = snapshot(&conn).unwrap();
    let receipts = state["receipts"].as_array().unwrap();
    assert_eq!(receipts.len(), 201);
    assert_eq!(receipts.first().unwrap()["requestId"], "edit-204");
    assert_eq!(receipts.last().unwrap()["requestId"], "offline");
    assert_eq!(lookup(&conn, "edit-0").unwrap().unwrap()["status"], "saved");
    assert_eq!(
        mutate(
            &conn,
            json!({"requestId":"edit-0", "op":"enable", "enabled":false})
        )
        .unwrap_err(),
        CONFLICT
    );
}

#[test]
fn canonical_digest_ignores_clock_and_object_order_but_not_nested_payloads() {
    let conn = db();
    let tx = conn.unchecked_transaction().unwrap();
    let a = json!({"op":"saveDuty","requestId":"a","nowMs":1,"duty":{"target":"x","check":"one"}});
    let mut b =
        json!({"op":"saveDuty","duty":{"check":"one","target":"x"},"nowMs":2,"requestId":"a"});
    assert_eq!(reserve(&tx, &a).unwrap(), None);
    assert_eq!(reserve(&tx, &b).unwrap().unwrap()["status"], "saved");
    b["duty"]["check"] = "two".into();
    assert_eq!(reserve(&tx, &b).unwrap_err(), CONFLICT);
    assert_eq!(
        snapshot(&tx).unwrap()["receipts"].as_array().unwrap().len(),
        1
    );
    tx.rollback().unwrap();
    assert_eq!(lookup(&conn, "a").unwrap(), None);
}

#[test]
fn racing_devices_only_one_answer_survives_and_wrong_answers_cannot_reuse_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("race.db");
    let barrier = Arc::new(Barrier::new(2));
    let handles = ["phone", "desktop"].map(|key| {
        let mut conn = open(&path).unwrap();
        let barrier = barrier.clone();
        std::thread::spawn(move || {
            let tx = conn.transaction().unwrap();
            let mut input = answer(key);
            input["text"] = key.into();
            barrier.wait();
            let result = reserve(&tx, &input);
            if result == Ok(None) {
                settle(&tx, &json!({"requestId":key,"status":"pending"})).unwrap();
                tx.commit().unwrap();
            }
            result
        })
    });
    let results = handles.map(|h| h.join().unwrap());
    assert!(results.contains(&Ok(None)), "{results:?}");
    assert!(results.contains(&Err(CONFLICT.into())), "{results:?}");
    let conn = open(&path).unwrap();
    assert_eq!(
        snapshot(&conn).unwrap()["receipts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let tx = conn.unchecked_transaction().unwrap();
    let mut next = answer("next");
    next["questionId"] = "q:2".into();
    assert_eq!(reserve(&tx, &next).unwrap(), None);
    let mut other = answer("other");
    other["sessionId"] = "second".into();
    assert_eq!(reserve(&tx, &other).unwrap(), None);
}

#[test]
fn duplicate_device_claims_follow_reconciliation_and_never_persist_answer_body() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("reconcile.db");
    let conn = open(&path).unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    assert_eq!(reserve(&tx, &answer("one")).unwrap(), None);
    settle(&tx, &json!({"requestId":"one","status":"pending"})).unwrap();
    let replay = reserve(&tx, &answer("two")).unwrap().unwrap();
    assert_eq!(
        replay,
        json!({"requestId":"two","status":"pending","sessionId":"s"})
    );
    tx.commit().unwrap();
    drop(conn);
    let conn = open(&path).unwrap();
    update(
        &conn,
        json!({"requestId":"one","status":"unknown","detail":"NO_ACK"}),
    )
    .unwrap();
    assert_eq!(
        update(&conn, json!({"requestId":"one","status":"pending"})).unwrap_err(),
        CONFLICT
    );
    assert_eq!(
        update(
            &conn,
            json!({"requestId":"one","status":"accepted","sessionId":"other","runId":"r"})
        )
        .unwrap_err(),
        CONFLICT
    );
    let accepted = json!({"requestId":"one","status":"accepted","sessionId":"s","runId":"r"});
    update(&conn, accepted.clone()).unwrap();
    assert_eq!(lookup(&conn, "two").unwrap(), Some(accepted));
    assert_eq!(mutate(&conn, answer("two")).unwrap()["runId"], "r");
    for invalid in [
        json!({"requestId":"one","status":"accepted","runId":"other"}),
        json!({"requestId":"one","status":"rejected"}),
        json!({"requestId":"one","status":"unknown"}),
    ] {
        assert_eq!(update(&conn, invalid).unwrap_err(), CONFLICT);
    }
    assert_eq!(
        mutate(
            &conn,
            json!({"requestId":"two","op":"enable","enabled":true})
        )
        .unwrap_err(),
        CONFLICT
    );
    drop(conn);
    assert!(!String::from_utf8_lossy(&std::fs::read(path).unwrap()).contains("private supplement"));
}

#[test]
fn alias_cannot_settle_the_canonical_answer_or_supply_a_missing_run() {
    let conn = db();
    let tx = conn.unchecked_transaction().unwrap();
    reserve(&tx, &answer("phone")).unwrap();
    settle(&tx, &json!({"requestId":"phone","status":"pending"})).unwrap();
    let replay = reserve(&tx, &answer("desktop")).unwrap().unwrap();
    assert_eq!(replay["requestId"], "desktop");
    tx.commit().unwrap();
    assert_eq!(
        update(
            &conn,
            json!({"requestId":"desktop","status":"accepted","runId":"other"})
        )
        .unwrap_err(),
        CONFLICT
    );
    assert_eq!(
        update(&conn, json!({"requestId":"phone","status":"accepted"})).unwrap_err(),
        INVALID
    );
    assert_eq!(
        lookup(&conn, "desktop").unwrap().unwrap()["status"],
        "pending"
    );
    update(
        &conn,
        json!({"requestId":"phone","status":"accepted","runId":"actual"}),
    )
    .unwrap();
    assert_eq!(
        lookup(&conn, "desktop").unwrap().unwrap()["runId"],
        "actual"
    );
}

#[test]
fn assigning_an_existing_member_preserves_the_revision_and_all_sessions() {
    let conn = db();
    let p = project(&conn);
    for sid in ["first", "second"] {
        mutate(
            &conn,
            json!({"op":"assign","sessionId":sid,"previousProjectId":null,"projectId":p}),
        )
        .unwrap();
    }
    let before = membership(&conn).unwrap();
    assert_eq!(
        before["projects"][0]["sessionIds"],
        json!(["first", "second"])
    );
    mutate(
        &conn,
        json!({"op":"assign","sessionId":"first","previousProjectId":p,"projectId":p}),
    )
    .unwrap();
    assert_eq!(membership(&conn).unwrap(), before);
}

#[test]
fn project_edits_require_a_name_and_deletion_requires_matching_scope() {
    let conn = db();
    let p = project(&conn);
    let before = snapshot(&conn).unwrap();
    let blank = json!({"op":"saveProject","id":p,"revision":1,"name":" \t ","description":"","goal":"","brief":"","paused":false});
    assert_eq!(mutate(&conn, blank).unwrap_err(), INVALID);
    let wrong = json!({"op":"removeProject","id":p,"revision":1,"projectId":"other"});
    assert_eq!(mutate(&conn, wrong).unwrap_err(), CONFLICT);
    assert_eq!(snapshot(&conn).unwrap(), before);
}

#[test]
fn a_submission_claim_can_create_only_one_work_and_lookup_never_returns_other_cards() {
    let conn = db();
    let p = project(&conn);
    let mut req = submit(&p);
    req["nowMs"] = json!(10);
    let work = mutate(&conn, req.clone()).unwrap()["entryId"].clone();
    mutate(
        &conn,
        json!({"op":"saveEntry","kind":"idea","text":"other card"}),
    )
    .unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    assert_eq!(apply(&tx, &req).unwrap_err(), CONFLICT);
    tx.rollback().unwrap();
    assert_eq!(
        read_entries(&conn, Some(work.as_str().unwrap())).unwrap(),
        vec![find(&conn, "entries", &work)]
    );
    assert!(read_entries(&conn, Some("missing")).unwrap().is_empty());
    assert_eq!(
        snapshot(&conn).unwrap()["entries"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn forgetting_a_work_removes_its_generated_reply_excerpts() {
    let conn = db();
    let p = project(&conn);
    let work = mutate(&conn, submit(&p)).unwrap()["entryId"].clone();
    update(
        &conn,
        json!({"requestId":"work","status":"accepted","runId":"run"}),
    )
    .unwrap();
    let pid = p.as_str().unwrap();
    let wid = work.as_str().unwrap();
    conn.execute(
        "INSERT INTO council_entries(id,project_id,kind,title,body,updated_at_ms,status,source_id)
         VALUES ('reply',?1,'result','Reply','Generated excerpt',1234,'saved',?2)",
        params![pid, wid],
    )
    .unwrap();
    let revision = find(&conn, "entries", &work)["revision"].clone();
    mutate(
        &conn,
        json!({"op":"forgetEntry","projectId":p,"id":work,"revision":revision}),
    )
    .unwrap();
    assert!(snapshot(&conn).unwrap()["entries"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[test]
fn malformed_work_and_no_op_marks_leave_no_receipts_or_revisions() {
    let conn = db();
    let p = project(&conn);
    let work = mutate(&conn, submit(&p)).unwrap()["entryId"].clone();
    let before = snapshot(&conn).unwrap();
    let mut bad_phase = submit(&p);
    bad_phase["phase"] = json!("publish");
    for mut req in [
        bad_phase,
        json!({"op":"mark","id":work,"revision":1}),
        json!({"op":"resolveWork","id":work,"revision":1,"outcome":"published","buildId":"build","evidence":"receipt"}),
        json!({"op":"publish","id":work,"revision":1}),
    ] {
        req["requestId"] = json!("retry");
        assert_eq!(mutate(&conn, req).unwrap_err(), INVALID);
        assert_eq!(lookup(&conn, "retry").unwrap(), None);
    }
    assert_eq!(snapshot(&conn).unwrap(), before);
}

#[test]
fn missing_settings_never_look_like_a_successful_enable_or_a_disabled_account() {
    let conn = db();
    conn.execute("DELETE FROM council_settings", []).unwrap();
    let enable = json!({"requestId":"enable","op":"enable","enabled":true});
    assert_eq!(mutate(&conn, enable).unwrap_err(), CONFLICT);
    assert_eq!(lookup(&conn, "enable").unwrap(), None);
    assert_eq!(snapshot(&conn).unwrap_err(), STORAGE);
}

#[test]
fn empty_ledger_path_cannot_silently_use_a_temporary_rollback_journal() {
    // SQLite treats an empty filename as a private temporary database without WAL.
    assert_eq!(open(Path::new("")).unwrap_err(), STORAGE);
}
