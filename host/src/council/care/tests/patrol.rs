use super::*;
use std::path::Path;

fn host() -> Connection {
    let db = crate::council::open(Path::new(":memory:")).unwrap();
    db.execute_batch("UPDATE council_settings SET enabled=1;
        INSERT INTO council_projects(id,name,description,goal,brief,paused) VALUES('project','P','','','',0),('other','Other','','','',0);
        INSERT INTO council_memberships VALUES('session','project'),('elsewhere','project');").unwrap();
    db
}

fn automatic(source: &str) -> Value {
    let mut req = draft();
    req["duty"]["sourceId"] = json!(source);
    req["duty"]["check"] = json!("council:run-health:v1");
    req["duty"]["target"] = json!("run-health");
    req
}

fn enrol(db: &mut Connection, source: &str) -> String {
    let id = request(db, automatic(source), 0).unwrap();
    request(db, control_request(&id, 1, "activate"), 1).unwrap()
}

// Mirror results::record's atomic terminal marker. No Agent files or RPCs.
fn terminal(db: &Connection, source: &str, work: &str, created: i64, checked: i64, status: &str) {
    db.execute(
        "INSERT INTO council_receipts(request_id,operation,entry_id,session_id,run_id,status)
        VALUES(?1,'submit',?1,?2,'run-'||?1,'accepted')",
        params![work, source],
    )
    .unwrap();
    db.execute("INSERT INTO council_entries(id,kind,session_id,project_id,request_id,run_id,updated_at_ms,status,title,body,acceptance,evidence)
        VALUES(?1,'work',?2,'project',?1,'run-'||?1,?3,?4,'private title','private response','private goal','private details')",
        params![work,source,checked,status]).unwrap();
    db.execute(
        "INSERT INTO council_handoffs VALUES(?,'implement',?)",
        params![work, created],
    )
    .unwrap();
    db.execute(
        "INSERT INTO council_run_checks(work,run,checked_ms,done) VALUES(?1,'run-'||?1,?2,1)",
        params![work, checked],
    )
    .unwrap();
}

fn reports(db: &Connection) -> i64 {
    db.query_row("SELECT count(*) FROM council_care_reports", [], |r| {
        r.get(0)
    })
    .unwrap()
}

#[test]
fn patrol_replays_neither_failures_nor_recovery_and_never_certifies_a_delivery() {
    let mut db = host();
    enrol(&mut db, "session");
    terminal(&db, "session", "first", 2, 3, "failed");
    tick(&mut db, 4).unwrap();
    assert_status(&db, ("active", "fresh", "deviated", 1));
    let view = snapshot(&db).unwrap();
    assert_eq!(view["duties"][0]["lastCheckMs"], 3);
    assert_eq!(view["incidents"][0]["openedAtMs"], 3);
    assert!(view["incidents"][0]["evidence"]
        .as_str()
        .unwrap()
        .contains("No automatic retry"));
    assert!(!view.to_string().contains("private"));
    init(&db).unwrap();
    let changes = db.total_changes();
    tick(&mut db, 5).unwrap();
    assert_eq!(db.total_changes(), changes);
    assert_eq!(reports(&db), 1);

    terminal(&db, "session", "one", 4, 5, "accepted");
    tick(&mut db, 6).unwrap();
    tick(&mut db, 7).unwrap();
    assert_status(&db, ("active", "fresh", "recovering", 1));
    assert_eq!(reports(&db), 2);
    terminal(&db, "session", "two", 6, 7, "accepted");
    tick(&mut db, 8).unwrap();
    // A new failure on the confirmation deadline must win over the timer.
    terminal(&db, "session", "relapse", 8, 9, "failed");
    tick(&mut db, 9).unwrap();
    assert_status(&db, ("active", "fresh", "deviated", 1));
    terminal(&db, "session", "older-late", 7, 10, "accepted");
    tick(&mut db, 10).unwrap();
    assert_status(&db, ("active", "fresh", "deviated", 1));
    terminal(&db, "session", "three", 10, 11, "accepted");
    terminal(&db, "session", "four", 12, 13, "accepted");
    tick(&mut db, 14).unwrap();
    assert_status(&db, ("active", "fresh", "recovering", 1));
    tick(&mut db, 15).unwrap();
    assert_status(&db, ("active", "fresh", "healthy", 0));
    let view = snapshot(&db).unwrap();
    assert_eq!(view["incidents"][0]["closedAtMs"], 15);
    assert_eq!(view["duties"][0]["revision"], 2);
    assert!(view["duties"][0]["evidence"]
        .as_str()
        .unwrap()
        .contains("quality was not checked"));
    assert_eq!(reports(&db), 6);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM council_entries WHERE status NOT IN ('accepted','failed')",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM council_care_reservations", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap(),
        0
    );
    tick(&mut db, 19).unwrap();
    assert_status(&db, ("active", "missing", "unknown", 0));
}

#[test]
fn only_an_explicit_predicate_accepts_bound_terminal_evidence_not_a_named_build() {
    let mut db = host();
    let mut wrong = automatic("session");
    wrong["duty"]["target"] = json!("different");
    assert_eq!(request(&mut db, wrong, 0).unwrap_err(), INVALID);
    let id = enrol(&mut db, "session");
    let mut adverse = event(2, "build", "hardFail");
    adverse["target"] = json!("run-health");
    observe(&mut db, &adverse).unwrap();
    terminal(&db, "elsewhere", "other-source", 2, 3, "failed");
    terminal(&db, "session", "pre-activation", 1, 3, "failed");
    for id in [
        "unknown",
        "wrong-run",
        "unbound",
        "human",
        "ambiguous",
        "wrong-project",
    ] {
        terminal(&db, "session", id, 2, 3, "failed");
    }
    db.execute_batch("UPDATE council_run_checks SET done=0 WHERE work='unknown';
        UPDATE council_run_checks SET run='different' WHERE work='wrong-run';
        UPDATE council_receipts SET status='unknown' WHERE request_id='unbound';
        INSERT INTO council_outcomes VALUES('human',2,'failed','run-health','private verdict',3);
        INSERT INTO council_receipts(request_id,operation,session_id,run_id,status) VALUES('other','submit','session','run-ambiguous','accepted');
        UPDATE council_entries SET project_id='other' WHERE id='wrong-project';").unwrap();
    tick(&mut db, 4).unwrap();
    assert_status(&db, ("active", "baseline", "unknown", 0));
    assert_eq!(reports(&db), 0);
    let mut edit = automatic("session");
    edit["duty"]["check"] = json!("Check this build manually");
    edit["duty"]["id"] = json!(id);
    edit["duty"]["revision"] = json!(2);
    request(&mut db, edit, 4).unwrap();
    request(&mut db, control_request(&id, 3, "activate"), 5).unwrap();
    terminal(&db, "session", "after-edit", 6, 7, "failed");
    tick(&mut db, 7).unwrap();
    assert_status(&db, ("active", "baseline", "unknown", 0));
    adverse["atMs"] = json!(8);
    observe(&mut db, &adverse).unwrap();
    assert_status(&db, ("active", "fresh", "deviated", 1));
}

#[test]
fn patrol_respects_freshness_pause_activation_and_expiry_even_without_prior_wakes() {
    let mut db = host();
    let id = enrol(&mut db, "session");
    terminal(&db, "session", "stale", 2, 3, "failed");
    tick(&mut db, 9).unwrap();
    assert_status(&db, ("active", "missing", "unknown", 0));
    request(&mut db, control_request(&id, 2, "pause"), 10).unwrap();
    terminal(&db, "session", "during-pause", 11, 15, "failed");
    tick(&mut db, 12).unwrap();
    request(&mut db, control_request(&id, 3, "resume"), 13).unwrap();
    terminal(&db, "session", "future", 16, 17, "accepted");
    tick(&mut db, 15).unwrap();
    assert_status(&db, ("active", "baseline", "unknown", 0));
    assert_eq!(reports(&db), 0);
    tick(&mut db, 17).unwrap();
    assert_status(&db, ("active", "fresh", "healthy", 0));
    terminal(&db, "session", "expiry", 98, 99, "failed");
    tick(&mut db, 100).unwrap();
    assert_status(&db, ("expired", "missing", "unknown", 0));
    assert_eq!(reports(&db), 1);
}

#[test]
fn lost_scope_or_membership_aba_revokes_the_patrol_before_recovery() {
    let revoked = [
        "UPDATE council_settings SET enabled=0",
        "UPDATE council_projects SET paused=1",
        "DELETE FROM council_memberships",
        "UPDATE council_memberships SET project_id='other';
         UPDATE council_memberships SET project_id='project'",
    ];
    for revoke in revoked {
        let mut db = host();
        enrol(&mut db, "session");
        terminal(&db, "session", "bad", 2, 3, "failed");
        terminal(&db, "session", "first", 4, 5, "accepted");
        terminal(&db, "session", "second", 6, 7, "accepted");
        tick(&mut db, 7).unwrap();
        assert_status(&db, ("active", "fresh", "recovering", 1));
        db.execute_batch(revoke).unwrap();
        tick(&mut db, 9).unwrap();
        assert_status(&db, ("paused", "missing", "unknown", 1));
        assert_eq!(reports(&db), 3);
    }
}

#[test]
fn an_obsolete_enrolment_or_clock_rollback_cannot_apply_a_late_terminal() {
    let mut db = host();
    let id = request(&mut db, automatic("absent"), 0).unwrap();
    assert_eq!(
        request(&mut db, control_request(&id, 1, "activate"), 1).unwrap_err(),
        CONFLICT
    );
    enrol(&mut db, "session");
    terminal(&db, "session", "unread", 2, 3, "failed");
    tick(&mut db, 0).unwrap();
    assert_eq!(reports(&db), 0);
    db.execute("UPDATE council_care_patrol SET generation=1", [])
        .unwrap();
    tick(&mut db, 3).unwrap();
    assert_eq!(reports(&db), 0);
    assert_eq!(
        db.query_row("SELECT count(*) FROM council_care_patrol", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn a_failed_patrol_rolls_back_the_measurement_and_can_retry_once() {
    let mut db = host();
    enrol(&mut db, "session");
    terminal(&db, "session", "latest", 2, 3, "failed");
    db.execute_batch(
        "CREATE TRIGGER reject_progress BEFORE UPDATE OF latest_ms ON council_care_patrol
        BEGIN SELECT RAISE(ABORT, 'no space'); END;",
    )
    .unwrap();
    assert_eq!(tick(&mut db, 3).unwrap_err(), STORAGE);
    assert_eq!(reports(&db), 0);
    assert_status(&db, ("active", "baseline", "unknown", 0));
    db.execute_batch("DROP TRIGGER reject_progress").unwrap();
    tick(&mut db, 4).unwrap();
    tick(&mut db, 5).unwrap();
    assert_eq!(reports(&db), 1);
    assert_status(&db, ("active", "fresh", "deviated", 1));
}

#[test]
fn an_unvisited_source_cannot_close_its_incident_before_inspection() {
    let mut db = host();
    let id = enrol(&mut db, "session");
    terminal(&db, "session", "failed", 2, 3, "failed");
    terminal(&db, "session", "first", 4, 5, "accepted");
    terminal(&db, "session", "second", 6, 7, "accepted");
    tick(&mut db, 7).unwrap();
    db.execute("UPDATE council_care_patrol SET visited_ms=7", [])
        .unwrap();
    for n in 0..8 {
        let source = format!("new-{n}");
        db.execute(
            "INSERT INTO council_memberships VALUES(?,'project')",
            [&source],
        )
        .unwrap();
        enrol(&mut db, &source);
    }
    terminal(&db, "session", "relapse", 8, 9, "failed");
    tick(&mut db, 9).unwrap();
    assert!(Record::load(&db, &id).unwrap().duty.health == Health::Recovering);
    tick(&mut db, 10).unwrap();
    assert!(Record::load(&db, &id).unwrap().duty.health == Health::Deviated);
    let view = snapshot(&db).unwrap();
    assert_eq!(view["incidents"].as_array().unwrap().len(), 1);
    assert!(view["incidents"][0].get("closedAtMs").is_none());
}

#[test]
fn an_unvisited_stale_recovery_stays_open_and_consumes_pending_runs_in_order() {
    let mut db = host();
    let id = enrol(&mut db, "session");
    terminal(&db, "session", "failed", 2, 3, "failed");
    terminal(&db, "session", "first", 4, 5, "accepted");
    terminal(&db, "session", "second", 6, 7, "accepted");
    tick(&mut db, 7).unwrap();
    db.execute("UPDATE council_care_patrol SET visited_ms=7", [])
        .unwrap();
    for n in 0..8 {
        let source = format!("new-{n}");
        db.execute(
            "INSERT INTO council_memberships VALUES(?,'project')",
            [&source],
        )
        .unwrap();
        enrol(&mut db, &source);
    }
    terminal(&db, "session", "apparently-healthy", 9, 10, "accepted");
    terminal(&db, "session", "relapse", 11, 12, "failed");
    tick(&mut db, 13).unwrap();
    let waiting = Record::load(&db, &id).unwrap();
    assert!(waiting.duty.coverage == Coverage::Missing && waiting.duty.health == Health::Unknown);
    assert!(waiting.recover_at_ms.is_none());
    assert_eq!(waiting.check_version(2, 12).unwrap_err(), CONFLICT);
    tick(&mut db, 14).unwrap();
    let observed = Record::load(&db, &id).unwrap();
    assert!(observed.duty.health == Health::Deviated);
    assert_eq!(observed.duty.last_check_ms, Some(12));
    assert_eq!(observed.incident, waiting.incident);
    assert_eq!(reports(&db), 5);
}

#[test]
fn rotation_is_bounded_and_a_tied_poll_is_one_failure_not_two_passes() {
    for (first, second) in [(5, 6), (7, 8), (7, 10), (7, 11)] {
        check_rotation(first, second);
    }
}

fn check_rotation(first: i64, second: i64) {
    let mut db = host();
    for n in 0..9 {
        let source = format!("source-{n}");
        db.execute(
            "INSERT INTO council_memberships VALUES(?,'project')",
            [&source],
        )
        .unwrap();
        enrol(&mut db, &source);
        terminal(&db, &source, &format!("bad-{n}"), 2, 5, "failed");
        terminal(&db, &source, &format!("ok-{n}"), 3, 5, "accepted");
    }
    tick(&mut db, first).unwrap();
    assert_eq!(reports(&db), 8);
    // At t=7 the ninth duty loses baseline coverage, but its observation at
    // t=5 remains eligible until t=10 inclusive. Do not backdate gap closure.
    if first == 7 {
        let view = snapshot(&db).unwrap();
        let waiting = view["duties"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["coverage"] == "missing")
            .unwrap();
        assert_eq!(waiting["health"], "unknown");
        assert!(waiting.get("lastCheckMs").is_none());
    }
    tick(&mut db, second).unwrap();
    if second == 11 {
        assert_eq!(reports(&db), 8);
        assert_status(&db, ("active", "missing", "unknown", 8));
        return;
    }
    assert_eq!(reports(&db), 9, "ticks {first}/{second}");
    if first == 7 {
        let gap: (i64, i64) = db
            .query_one("SELECT start_ms,end_ms FROM council_care_gaps", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(gap, (7, second));
    }
    tick(&mut db, second).unwrap();
    assert_eq!(reports(&db), 9);
    let view = snapshot(&db).unwrap();
    assert_eq!(view["incidents"].as_array().unwrap().len(), 9);
    assert!(view["duties"]
        .as_array()
        .unwrap()
        .iter()
        .all(|d| d["health"] == "deviated" && d["lastCheckMs"] == 5));
}

#[test]
fn duplicated_terminal_does_not_extend_or_reverse_observation() {
    let mut db = host();
    let id = enrol(&mut db, "session");
    let tx = db.transaction().unwrap();
    let mut duty = Record::load(&tx, &id).unwrap();
    assert!(duty.measure_run(&tx, "example", 2, 3, true).unwrap());
    assert!(!duty.measure_run(&tx, "example", 2, 4, true).unwrap());
    assert_eq!(
        duty.measure_run(&tx, "example", 2, 4, false).unwrap_err(),
        CONFLICT
    );
    assert_eq!(reports(&tx), 1);
}
