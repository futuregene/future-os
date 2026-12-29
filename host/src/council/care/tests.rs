use super::repair::{admit, Admission, Grant};
use super::*;

mod patrol;

fn grant<'a>(id: &'a str, incident: &'a str) -> Grant<'a> {
    Grant {
        project_id: "project",
        duty_id: id,
        revision: 2,
        incident_id: incident,
        expires_at_ms: 100,
        incident_micros: 4,
        verification_micros: 1,
        duty_micros: 10,
        account_24h_micros: 10,
        max_attempts: 2,
        cooldown_ms: 1,
    }
}

fn reserve(
    db: &mut Connection,
    g: &Grant<'_>,
    key: &str,
    cost: i64,
    now: i64,
) -> Result<Admission, String> {
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    let outcome = admit(&tx, Some(g), key, cost, now)?;
    tx.commit().unwrap();
    Ok(outcome)
}

#[test]
fn drill_budget_keeps_verification_deduplicates_and_fences_generations() {
    let mut db = database();
    let id = activate(&mut db);
    report(&mut db, 1, "bad", "hardFail");
    let data = snapshot(&db).unwrap();
    let incident = data["incidents"][0]["id"].as_str().unwrap();
    let mut g = grant(&id, incident);
    let tx = db.transaction().unwrap();
    assert_eq!(
        admit(&tx, None, "feedback", 1, 1).unwrap_err(),
        "COUNCIL_BLOCKED"
    );
    tx.commit().unwrap();
    assert_eq!(
        reserve(&mut db, &g, "first", 2, 1).unwrap(),
        Admission::Reserved
    );
    assert_eq!(
        reserve(&mut db, &g, "first", 2, 1).unwrap(),
        Admission::Known
    );
    assert_eq!(reserve(&mut db, &g, "first", 1, 1).unwrap_err(), CONFLICT);
    assert_eq!(
        reserve(&mut db, &g, "same-evidence", 1, 2).unwrap_err(),
        "COUNCIL_BLOCKED"
    );
    report(&mut db, 2, "again", "fail");
    assert_eq!(
        reserve(&mut db, &g, "second", 2, 2).unwrap_err(),
        "COUNCIL_LIMIT"
    );
    assert_eq!(
        reserve(&mut db, &g, "second", i64::MAX, 2).unwrap_err(),
        "COUNCIL_LIMIT"
    );
    assert_eq!(
        reserve(&mut db, &g, "second", 1, 8).unwrap_err(),
        "COUNCIL_BLOCKED"
    );
    request(&mut db, control_request(&id, 2, "pause"), 3).unwrap();
    assert_eq!(
        reserve(&mut db, &g, "second", 1, 3).unwrap_err(),
        "COUNCIL_BLOCKED"
    );
    request(&mut db, control_request(&id, 3, "resume"), 4).unwrap();
    report(&mut db, 5, "new", "fail");
    assert_eq!(
        reserve(&mut db, &g, "second", 1, 5).unwrap_err(),
        "COUNCIL_BLOCKED"
    );
    g.revision = 4;
    assert_eq!(
        reserve(&mut db, &g, "second", 2, 5).unwrap_err(),
        "COUNCIL_LIMIT"
    );
    assert_eq!(
        reserve(&mut db, &g, "second", 1, 5).unwrap(),
        Admission::Reserved
    );
    report(&mut db, 6, "once-more", "fail");
    assert_eq!(
        reserve(&mut db, &g, "third", 1, 6).unwrap_err(),
        "COUNCIL_LIMIT"
    );
    let totals: (i64,i64,i64) = db.query_row(
        "SELECT count(*),sum(upper_micros),sum(verification_micros) FROM council_care_reservations",
        [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
    ).unwrap();
    assert_eq!(totals, (2, 3, 1));
}

#[test]
fn account_window_spans_duties_and_carries_outstanding_verification() {
    let mut db = database();
    let day = 86_400_000;
    let mut g_ids = Vec::new();
    for target in ["one", "two"] {
        let mut input = draft();
        input["duty"]["target"] = json!(target);
        input["duty"]["expiresAtMs"] = json!(day + 20);
        input["duty"]["freshnessMs"] = json!(day + 10);
        let id = request(&mut db, input, 0).unwrap();
        request(&mut db, control_request(&id, 1, "activate"), 0).unwrap();
        let mut event = event(1, target, "hardFail");
        event["target"] = json!(target);
        observe(&mut db, &event).unwrap();
        let record = Record::load(&db, &id).unwrap();
        g_ids.push((id, record.incident.unwrap()));
    }
    let mut g = grant(&g_ids[0].0, &g_ids[0].1);
    g.account_24h_micros = 4;
    reserve(&mut db, &g, "first", 2, 1).unwrap();
    let mut other = grant(&g_ids[1].0, &g_ids[1].1);
    other.account_24h_micros = 4;
    other.expires_at_ms = day + 20;
    assert_eq!(
        reserve(&mut db, &other, "second", 1, day).unwrap_err(),
        "COUNCIL_LIMIT"
    );
    assert_eq!(
        reserve(&mut db, &other, "second", 3, day + 1).unwrap_err(),
        "COUNCIL_LIMIT"
    );
    assert_eq!(
        reserve(&mut db, &other, "second", 2, day + 1).unwrap(),
        Admission::Reserved
    );
}

#[test]
fn disable_can_revoke_before_tick_or_after_clock_regression() {
    for (at, expected) in [(100, "expired"), (2, "paused")] {
        let mut db = database();
        let id = activate(&mut db);
        report(&mut db, 4, "bad", "hardFail");
        request(&mut db, control_request(&id, 2, "pause"), at).unwrap();
        assert_status(&db, (expected, "missing", "unknown", 1));
        report(&mut db, 5, "after", "pass");
        assert_status(&db, (expected, "missing", "unknown", 1));
    }
}

#[test]
fn corrected_hard_failure_revokes_pass_but_more_clicks_cannot_restore_it() {
    let mut db = database();
    activate(&mut db);
    report(&mut db, 1, "run", "pass");
    report(&mut db, 2, "run", "hardFail");
    report(&mut db, 3, "run", "pass");
    report(&mut db, 4, "run", "hardFail");
    assert_status(&db, ("active", "fresh", "deviated", 1));
    assert_eq!(snapshot(&db).unwrap()["duties"][0]["lastCheckMs"], 2);
    for (key, bad) in [
        ("windowId", json!("")),
        ("atMs", json!(-1)),
        ("evidence", json!("")),
        ("outcome", json!("completed")),
    ] {
        let mut malformed = event(5, "other", "pass");
        malformed[key] = bad;
        assert_eq!(observe(&mut db, &malformed).unwrap_err(), INVALID);
    }
}

#[test]
fn two_connections_cannot_reserve_the_same_last_balance_and_restart_keeps_history() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("synthetic.db");
    let mut db = Connection::open(&file).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")
        .unwrap();
    init(&db).unwrap();
    let mut ids = Vec::new();
    for key in ["A", "B"] {
        let mut input = draft();
        input["duty"]["target"] = json!(key);
        let id = request(&mut db, input, 0).unwrap();
        request(&mut db, control_request(&id, 1, "activate"), 0).unwrap();
        let mut bad = event(1, key, "hardFail");
        bad["target"] = json!(key);
        observe(&mut db, &bad).unwrap();
        let incident = Record::load(&db, &id).unwrap().incident.unwrap();
        ids.push((id, incident));
    }
    drop(db);
    let left_db = Connection::open(&file).unwrap();
    let right_db = Connection::open(&file).unwrap();
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let run = |mut db: Connection, index: usize| {
            let (id, incident) = &ids[index];
            let mut g = grant(id, incident);
            g.account_24h_micros = 4;
            barrier.wait();
            reserve(&mut db, &g, id, 2, 2)
        };
        let left = scope.spawn(move || run(left_db, 0));
        let right = scope.spawn(move || run(right_db, 1));
        let outcomes = [left.join().unwrap(), right.join().unwrap()];
        assert!(outcomes.contains(&Ok(Admission::Reserved)), "{outcomes:?}");
        assert!(
            outcomes.contains(&Err("COUNCIL_LIMIT".into())),
            "{outcomes:?}"
        );
    });
    let db = Connection::open(&file).unwrap();
    init(&db).unwrap();
    assert_status(&db, ("active", "fresh", "deviated", 2));
    assert_eq!(
        db.query_row(
            "SELECT sum(upper_micros+verification_micros) FROM council_care_reservations",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        3
    );
}

fn database() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA user_version=17;")
        .unwrap();
    init(&db).unwrap();
    db
}

fn request(db: &mut Connection, mut input: Value, now: i64) -> Result<String, String> {
    let tx = db.transaction().unwrap();
    input["nowMs"] = json!(now);
    input["requestId"] = json!(Uuid::new_v4().to_string());
    let receipt = apply(&tx, &input)?;
    assert_eq!(receipt["status"], "saved");
    assert_eq!(receipt["requestId"], input["requestId"]);
    tx.commit().unwrap();
    Ok(receipt["entryId"].as_str().unwrap().to_owned())
}

fn draft() -> Value {
    json!({"op":"saveDuty", "duty":{
        "sourceId":"session", "title":"Search", "projectId":"project", "target":"build-22",
        "check":"Correct results and latency within baseline", "freshnessMs":5, "expiresAtMs":100,
    }})
}

fn control_request(id: &str, revision: i64, action: &str) -> Value {
    json!({"op":"controlDuty", "id":id, "revision":revision, "action":action})
}

fn activate(db: &mut Connection) -> String {
    let id = request(db, draft(), 0).unwrap();
    request(db, control_request(&id, 1, "activate"), 0).unwrap()
}

fn event(at: i64, window: &str, outcome: &str) -> Value {
    json!({"sourceId":"session","eventId":format!("event-{at}-{window}"),"atMs":at,
        "target":"build-22","windowId":window,"outcome":outcome,"evidence":format!("report-{window}")})
}

fn report(db: &mut Connection, at: i64, window: &str, outcome: &str) {
    observe(db, &event(at, window, outcome)).unwrap();
}

fn assert_status(db: &Connection, expected: (&str, &str, &str, usize)) {
    let data = snapshot(db).unwrap();
    let d = &data["duties"][0];
    let open = data["incidents"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i.get("closedAtMs").is_none())
        .count();
    assert_eq!(
        (
            d["state"].as_str().unwrap(),
            d["coverage"].as_str().unwrap(),
            d["health"].as_str().unwrap(),
            open
        ),
        expected,
        "{data}"
    );
}

#[test]
fn schema_is_local_and_versioned_and_request_rollback_is_atomic() {
    let mut db = database();
    init(&db).unwrap();
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        17
    );
    let tx = db.transaction().unwrap();
    let mut input = draft();
    input["requestId"] = json!("rolled-back");
    input["nowMs"] = json!(0);
    apply(&tx, &input).unwrap();
    tx.rollback().unwrap();
    assert_eq!(snapshot(&db).unwrap(), json!({"duties":[],"incidents":[]}));
    db.execute("UPDATE council_care_meta SET version=2", [])
        .unwrap();
    assert_eq!(init(&db).unwrap_err(), "COUNCIL_SCHEMA");
    assert!(db.is_autocommit());
}

#[test]
fn draft_cannot_grant_itself_permissions_and_controls_require_current_revision() {
    let mut db = database();
    for (field, invalid) in [
        ("sourceId", json!("  ")),
        ("freshnessMs", json!(0)),
        ("expiresAtMs", json!(1)),
        ("expiresAtMs", json!(MAX_TIME + 1)),
        ("check", json!("")),
        ("state", json!("active")),
        ("budget", json!(100)),
        ("id", json!("forged")),
    ] {
        let mut input = draft();
        input["duty"][field] = invalid;
        assert_eq!(request(&mut db, input, 1).unwrap_err(), INVALID, "{field}");
    }
    let id = request(&mut db, draft(), 1).unwrap();
    report(&mut db, 2, "A", "pass");
    assert_status(&db, ("draft", "baseline", "unknown", 0));
    assert_eq!(
        request(&mut db, control_request(&id, 1, "resume"), 3).unwrap_err(),
        CONFLICT
    );
    request(&mut db, control_request(&id, 1, "activate"), 3).unwrap();
    assert_eq!(
        request(&mut db, control_request(&id, 1, "pause"), 4).unwrap_err(),
        CONFLICT
    );
    let second = request(&mut db, draft(), 4).unwrap();
    assert_eq!(
        request(&mut db, control_request(&second, 1, "activate"), 4).unwrap_err(),
        CONFLICT
    );
    let mut edit = draft();
    edit["duty"]["id"] = json!(id);
    edit["duty"]["revision"] = json!(2);
    edit["duty"]["projectId"] = json!("other");
    assert_eq!(request(&mut db, edit.clone(), 4).unwrap_err(), CONFLICT);
    edit["duty"]["projectId"] = json!("project");
    edit["duty"]["check"] = json!("new condition");
    request(&mut db, edit, 4).unwrap();
    report(&mut db, 5, "B", "hardFail");
    let data = snapshot(&db).unwrap();
    assert!(data["duties"]
        .as_array()
        .unwrap()
        .iter()
        .all(|d| d["state"] == "draft"));
    assert_eq!(data["incidents"], json!([]));
}

#[test]
fn drill_independent_reports_recovery_relapse_gap_resume_and_recurrence() {
    let mut db = database();
    let id = activate(&mut db);
    report(&mut db, 1, "A", "fail");
    report(&mut db, 1, "A", "fail");
    report(&mut db, 2, "A", "fail");
    assert_status(&db, ("active", "fresh", "suspect", 0));
    assert_eq!(
        observe(&mut db, &event(1, "A", "pass")).unwrap_err(),
        CONFLICT
    );
    report(&mut db, 3, "B", "fail");
    report(&mut db, 4, "C", "fail");
    assert_status(&db, ("active", "fresh", "deviated", 1));
    let first = snapshot(&db).unwrap();
    let incident = &first["incidents"][0];
    assert_eq!(incident["openedAtMs"], 3);
    assert_eq!(incident["evidence"], "report-B");
    let mut other = event(5, "candidate", "pass");
    other["target"] = json!("build-23");
    observe(&mut db, &other).unwrap();
    let mut wrong_source = event(5, "unrelated", "pass");
    wrong_source["sourceId"] = json!("other");
    observe(&mut db, &wrong_source).unwrap();
    report(&mut db, 2, "late", "pass");
    assert_eq!(snapshot(&db).unwrap(), first);
    report(&mut db, 5, "D", "pass");
    report(&mut db, 6, "E", "pass");
    tick(&mut db, 7).unwrap();
    assert_status(&db, ("active", "fresh", "recovering", 1));
    report(&mut db, 8, "F", "fail");
    tick(&mut db, 13).unwrap();
    assert_status(&db, ("active", "fresh", "deviated", 1));
    tick(&mut db, 14).unwrap();
    let changes = db.total_changes();
    tick(&mut db, 15).unwrap();
    assert_eq!(db.total_changes(), changes);
    assert_status(&db, ("active", "missing", "unknown", 1));
    assert_eq!(snapshot(&db).unwrap()["incidents"], first["incidents"]);
    request(&mut db, control_request(&id, 2, "pause"), 15).unwrap();
    report(&mut db, 16, "paused", "pass");
    assert_status(&db, ("paused", "missing", "unknown", 1));
    request(&mut db, control_request(&id, 3, "resume"), 15).unwrap();
    report(&mut db, 12, "old-generation", "pass");
    assert_status(&db, ("active", "baseline", "unknown", 1));
    report(&mut db, 16, "G", "pass");
    report(&mut db, 17, "H", "pass");
    init(&db).unwrap();
    tick(&mut db, 19).unwrap();
    assert_status(&db, ("active", "fresh", "healthy", 0));
    report(&mut db, 20, "I", "hardFail");
    assert_status(&db, ("active", "fresh", "deviated", 1));
    let data = snapshot(&db).unwrap();
    assert_eq!(data["incidents"].as_array().unwrap().len(), 2);
    assert_eq!(data["incidents"][1]["id"], incident["id"]);
    assert_eq!(data["incidents"][1]["closedAtMs"], 19);
    let prior: String = db
        .query_row(
            "SELECT prior_id FROM council_care_incidents WHERE closed_ms IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(incident["id"], prior);
    assert_eq!(
        db.query_row("SELECT start_ms,end_ms FROM council_care_gaps", [], |r| Ok(
            (r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)
        ))
        .unwrap(),
        (14, 15)
    );
}

#[test]
fn explicit_and_silent_gaps_break_streaks_and_never_close_stale_incidents() {
    let mut db = database();
    activate(&mut db);
    tick(&mut db, 6).unwrap();
    assert_status(&db, ("active", "missing", "unknown", 0));
    report(&mut db, 7, "a", "fail");
    report(&mut db, 8, "b", "unknown");
    report(&mut db, 9, "c", "fail");
    assert_status(&db, ("active", "fresh", "suspect", 0));
    report(&mut db, 10, "d", "pass");
    assert_status(&db, ("active", "fresh", "healthy", 0));
    report(&mut db, 11, "e", "fail");
    report(&mut db, 18, "f", "fail");
    assert_status(&db, ("active", "fresh", "suspect", 0));
    report(&mut db, 19, "g", "hardFail");
    report(&mut db, 20, "h", "pass");
    tick(&mut db, 24).unwrap();
    assert_status(&db, ("active", "fresh", "recovering", 1));
    report(&mut db, 25, "i", "pass");
    tick(&mut db, 31).unwrap();
    report(&mut db, 29, "late", "pass");
    assert_status(&db, ("active", "missing", "unknown", 1));
    report(&mut db, 32, "j", "pass");
    tick(&mut db, 35).unwrap();
    assert_status(&db, ("active", "fresh", "recovering", 1));
}

#[test]
fn expiry_is_enforced_with_or_without_a_tick_and_end_preserves_unresolved_risk() {
    for state in ["active", "paused", "report"] {
        let mut db = database();
        let id = activate(&mut db);
        report(&mut db, 97, "bad", "hardFail");
        let mut edit = draft();
        edit["duty"]["id"] = json!(id);
        edit["duty"]["revision"] = json!(2);
        edit["duty"]["target"] = json!("easier");
        assert_eq!(request(&mut db, edit, 97).unwrap_err(), CONFLICT);
        report(&mut db, 98, "1", "pass");
        report(&mut db, 99, "2", "pass");
        if state == "paused" {
            request(&mut db, control_request(&id, 2, "pause"), 99).unwrap();
            assert_eq!(
                request(&mut db, control_request(&id, 3, "resume"), 100).unwrap_err(),
                "COUNCIL_EXPIRED"
            );
        }
        if state == "report" {
            report(&mut db, 100, "3", "pass");
        } else {
            tick(&mut db, 102).unwrap();
        }
        assert_status(&db, ("expired", "missing", "unknown", 1));
        let rev = if state == "paused" { 4 } else { 3 };
        request(&mut db, control_request(&id, rev, "end"), 103).unwrap();
        assert_eq!(
            request(&mut db, control_request(&id, rev + 1, "activate"), 104).unwrap_err(),
            CONFLICT
        );
        tick(&mut db, 110).unwrap();
        assert_status(&db, ("ended", "missing", "unknown", 1));
    }
}

#[test]
fn an_open_incident_cannot_be_cleared_by_switching_measurement_or_source() {
    let mut db = database();
    let id = activate(&mut db);
    report(&mut db, 1, "bad", "hardFail");
    let before = snapshot(&db).unwrap();
    for (field, value) in [
        ("check", "availability only"),
        ("sourceId", "different-session"),
    ] {
        let mut edit = draft();
        edit["duty"]["id"] = json!(id);
        edit["duty"]["revision"] = json!(2);
        edit["duty"][field] = json!(value);
        assert_eq!(request(&mut db, edit, 2).unwrap_err(), CONFLICT, "{field}");
    }
    assert_eq!(
        request(&mut db, json!({"op":"clearIncident","id":id}), 2).unwrap_err(),
        INVALID
    );
    assert_eq!(snapshot(&db).unwrap(), before);
    let mut g = grant(&id, before["incidents"][0]["id"].as_str().unwrap());
    g.expires_at_ms = 2;
    assert_eq!(
        reserve(&mut db, &g, "repair", 1, 2).unwrap_err(),
        "COUNCIL_BLOCKED"
    );
    g.expires_at_ms = 3;
    assert_eq!(
        reserve(&mut db, &g, "repair", 1, 2).unwrap(),
        Admission::Reserved
    );
}

#[test]
fn consecutive_missing_reports_share_one_gap_until_fresh_evidence() {
    let mut db = database();
    activate(&mut db);
    report(&mut db, 1, "first", "unknown");
    report(&mut db, 2, "second", "unknown");
    assert_status(&db, ("active", "missing", "unknown", 0));
    report(&mut db, 3, "third", "pass");
    let gap: (i64, i64, i64) = db
        .query_row(
            "SELECT count(*),min(start_ms),max(end_ms) FROM council_care_gaps",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(gap, (1, 1, 3));
    assert_status(&db, ("active", "fresh", "healthy", 0));
}

#[test]
fn recovery_does_not_mark_healthy_if_the_incident_row_is_missing() {
    let mut db = database();
    activate(&mut db);
    report(&mut db, 1, "bad", "hardFail");
    report(&mut db, 2, "recheck", "pass");
    report(&mut db, 3, "confirm", "pass");
    assert_status(&db, ("active", "fresh", "recovering", 1));
    // Simulate a partially restored ledger with the timer but no incident.
    assert_eq!(
        db.execute("DELETE FROM council_care_incidents", [])
            .unwrap(),
        1
    );
    let before = snapshot(&db).unwrap();
    assert_eq!(tick(&mut db, 5).unwrap_err(), STORAGE);
    assert_eq!(snapshot(&db).unwrap(), before);
}

#[test]
fn read_only_storage_never_acknowledges_a_draft() {
    let mut db = database();
    db.execute_batch("PRAGMA query_only=ON").unwrap();
    assert_eq!(request(&mut db, draft(), 1).unwrap_err(), STORAGE);
    assert_eq!(snapshot(&db).unwrap()["duties"], json!([]));
    db.execute_batch("PRAGMA query_only=OFF").unwrap();
    request(&mut db, draft(), 2).unwrap();
    assert_status(&db, ("draft", "baseline", "unknown", 0));
}
