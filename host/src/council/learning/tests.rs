use super::*;
use crate::council::{artifacts, care, ledger, policy, results, watch};
use std::path::Path;

mod history;

fn database() -> Connection {
    let db = ledger::open(Path::new(":memory:")).unwrap();
    watch::init(&db).unwrap();
    results::init(&db).unwrap();
    policy::init(&db).unwrap();
    care::init(&db).unwrap();
    artifacts::init(&db).unwrap();
    db.execute_batch("CREATE TABLE council_turn_limits(request TEXT PRIMARY KEY, phase TEXT, read_only INTEGER);
        UPDATE council_settings SET enabled=1;
        INSERT INTO council_projects(id,name,description,goal,brief,paused) VALUES ('p','P','','','',0),('q','Q','','','',0);
        INSERT INTO council_memberships VALUES('s','p'),('other','q');").unwrap();
    db
}

fn setup() -> Connection {
    let mut db = database();
    init(&db).unwrap();
    mode(&mut db, "propose", false);
    db
}

fn mode(db: &mut Connection, learning: &str, frozen: bool) {
    let mut p = policy::snapshot(db).unwrap()["policy"].clone();
    p["learning"] = learning.into();
    p["frozen"] = frozen.into();
    mutate(db, |tx| {
        policy::apply(
            tx,
            &json!({"op":"savePolicy","policy":p,"requestId":"settings","nowMs":now()}),
        )
    })
    .unwrap();
}

fn pending(db: &mut Connection, key: &str, phase: &str, at: i64) -> String {
    pending_in(db, key, phase, at, "p", "s")
}

fn pending_in(
    db: &mut Connection,
    key: &str,
    phase: &str,
    at: i64,
    project: &str,
    session: &str,
) -> String {
    mutate(db, |tx| {
        let req=json!({"op":"submit","requestId":key,"projectId":project,"sessionId":session,"intent":"delegate","phase":phase,
            "text":"private request","accept":"private criterion","nowMs":at});
        assert!(ledger::reserve(tx,&req)?.is_none());
        let mut receipt=ledger::apply(tx,&req)?;
        let work=receipt["entryId"].as_str().unwrap().to_owned();
        watch::handoff(tx,&work,phase,at)?;
        receipt["status"]="pending".into();
        ledger::settle(tx,&receipt)?;
        Ok(work)
    }).unwrap()
}

fn accept(db: &mut Connection, key: &str) {
    mutate(db, |tx| {
        ledger::settle(
            tx,
            &json!({"requestId":key,"status":"accepted","runId":format!("run-{key}")}),
        )
    })
    .unwrap();
}

fn submit(db: &mut Connection, key: &str, phase: &str, at: i64) -> String {
    let work = pending(db, key, phase, at);
    mutate(db, |tx| link(tx, &work, "p", phase)).unwrap();
    accept(db, key);
    work
}

fn answer(db: &mut Connection, key: &str, parent: &str, phase: &str, at: i64) {
    mutate(db,|tx| {
        let req=json!({"op":"answer","requestId":key,"sessionId":"s","questionId":key});
        ledger::reserve(tx,&req)?;
        tx.execute("INSERT INTO council_entries(id,project_id,session_id,request_id,kind,title,body,updated_at_ms,status,acceptance,source_id)
            VALUES(?1,'p','s',?1,'work','answer','reply',?2,'pending','criterion',?3)",params![key,at,parent]).unwrap();
        watch::handoff(tx,key,phase,at)?;
        ledger::settle(tx,&json!({"requestId":key,"entryId":key,"status":"pending"}))
    }).unwrap();
    accept(db, key);
}

fn verdict(db: &mut Connection, work: &str, outcome: &str, at: i64) {
    let revision: i64 = db
        .query_row(
            "SELECT revision FROM council_entries WHERE id=?",
            [work],
            |r| r.get(0),
        )
        .unwrap();
    mutate(db, |tx| {
        ledger::apply(
            tx,
            &json!({"op":"resolveWork","id":work,"revision":revision,"requestId":"see",
        "outcome":outcome,"buildId":"v1","evidence":"private finding","nowMs":at}),
        )
    })
    .unwrap();
}

fn check(db: &Connection, work: &str, at: i64) {
    db.execute("INSERT INTO council_run_checks(work,run,checked_ms,done) SELECT id,run_id,?,1 FROM council_entries WHERE id=?",params![at,work]).unwrap();
}

fn change(db: &Connection) -> Value {
    let list = snapshot(db).unwrap();
    assert!(!list.to_string().contains("private"));
    assert_eq!(list["improvements"].as_array().unwrap().len(), 1, "{list}");
    list["improvements"][0].clone()
}

fn request(item: &Value, action: &str, at: i64) -> Value {
    json!({"op":"improvement","requestId":"decision","nowMs":at,"action":action,"id":item["id"],"revision":item["revision"]})
}

fn propose(db: &mut Connection, at: i64, signal: &str) -> Value {
    for key in ["one", "two"] {
        let work = submit(db, key, "implement", at - 2);
        verdict(db, &work, signal, at - 1);
    }
    refresh(db, at).unwrap();
    change(db)
}

fn adopt(db: &mut Connection, item: &Value, at: i64) {
    let req = request(item, "adopt", at);
    let receipt = mutate(db, |tx| apply(tx, &req)).unwrap();
    assert_eq!(
        receipt,
        json!({"requestId":"decision","entryId":item["id"],"status":"saved"})
    );
    assert_eq!(mutate(db, |tx| apply(tx, &req)).unwrap_err(), CONFLICT);
    assert_eq!(change(db)["state"], "active");
}

#[test]
fn migration_is_idempotent_and_does_not_assume_historical_consent() {
    let mut db = database();
    let at = now();
    for key in ["old1", "old2"] {
        let work = pending(&mut db, key, "implement", at);
        accept(&mut db, key);
        verdict(&mut db, &work, "failed", at);
    }
    init(&db).unwrap();
    init(&db).unwrap();
    mode(&mut db, "propose", false);
    refresh(&mut db, at).unwrap();
    assert_eq!(snapshot(&db).unwrap(), json!({"improvements":[]}));
    db.execute("UPDATE council_learning_meta SET version=3", [])
        .unwrap();
    assert_eq!(init(&db).unwrap_err(), STORAGE);
}

#[test]
fn distinct_roots_only_and_human_approval_never_scores() {
    let mut db = setup();
    let at = now() - 100;
    let root = submit(&mut db, "root", "implement", at);
    check(&db, &root, at);
    answer(&mut db, "next", &root, "implement", at);
    answer(&mut db, "last", "next", "implement", at);
    for outcome in ["rework", "delivered", "verified", "rework"] {
        verdict(&mut db, "last", outcome, at);
    }
    let human = submit(&mut db, "human", "implement", at);
    for outcome in ["delivered", "verified"] {
        verdict(&mut db, &human, outcome, at);
    }
    let other = submit(&mut db, "review", "review", at);
    verdict(&mut db, &other, "rework", at);
    let ended = submit(&mut db, "ended", "implement", at);
    check(&db, &ended, at);
    let later = submit(&mut db, "later", "implement", at);
    verdict(&mut db, &later, "rework", at + 10);
    refresh(&mut db, at).unwrap();
    assert_eq!(snapshot(&db).unwrap()["improvements"], json!([]));
    refresh(&mut db, at + 10).unwrap();
    let item = change(&db);
    assert_eq!(
        item,
        json!({"id":item["id"],"projectId":"p","phase":"implement","kind":"verification",
        "revision":1,"version":1,"state":"suggested","sampleCount":3,"problemCount":2})
    );
    assert_eq!(guidance(&db, "p", "implement").unwrap(), "");
    let before = db.total_changes();
    refresh(&mut db, at + 20).unwrap();
    assert_eq!(db.total_changes(), before);
    adopt(&mut db, &item, at + 20);
    assert!(guidance(&db, "p", "implement")
        .unwrap()
        .contains("original acceptance"));
    assert_eq!(guidance(&db, "q", "implement").unwrap(), "");
    assert_eq!(guidance(&db, "p", "review").unwrap(), "");
}

#[test]
fn only_a_pinned_unseen_submission_can_stop_the_trial_even_after_continuations() {
    let mut db = setup();
    let at = now() - 100;
    let old = submit(&mut db, "late", "implement", at - 4);
    let item = propose(&mut db, at, "failed");
    adopt(&mut db, &item, at + 1);
    let text = guidance(&db, "p", "implement").unwrap();
    assert!(text.contains("handoff checklist") && !text.contains("private"));
    verdict(&mut db, &old, "failed", at + 2);
    let fresh = submit(&mut db, "fresh", "implement", at + 3);
    check(&db, &fresh, at + 4);
    refresh(&mut db, at + 4).unwrap();
    assert_eq!(change(&db)["state"], "active");
    assert_eq!(change(&db)["sampleCount"], 2);
    let before = db.total_changes();
    refresh(&mut db, at + 5).unwrap();
    assert_eq!(db.total_changes(), before);
    answer(&mut db, "child", &fresh, "implement", at + 6);
    verdict(&mut db, "child", "rework", at + 7);
    assert_eq!(
        guidance(&db, "p", "implement").unwrap(),
        "",
        "must stop even before next refresh"
    );
    refresh(&mut db, at + 8).unwrap();
    let stopped = change(&db);
    assert_eq!(stopped["state"], "withdrawn");
    assert_eq!(stopped["revision"], 3);
    let observed: (String, String, i64) = db
        .query_row(
            "SELECT work,signal,observed_ms FROM council_learning_cases WHERE trial=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(observed, ("child".into(), "rework".into(), at + 7));
    refresh(&mut db, at + 9).unwrap();
    assert_eq!(change(&db), stopped);
    assert_eq!(
        mutate(&mut db, |tx| apply(tx, &request(&stopped, "adopt", at + 9))).unwrap_err(),
        CONFLICT
    );
}

#[test]
fn invalid_evidence_cannot_vote() {
    let mut db = setup();
    let at = now();
    let root = submit(&mut db, "real", "implement", at);
    verdict(&mut db, &root, "failed", at);
    for key in [
        "wrong",
        "alias",
        "interrupted",
        "unconfirmed",
        "bad-time",
        "split",
        "wrong-phase",
    ] {
        let w = submit(&mut db, key, "implement", at);
        match key {
            "split" => {
                for id in ["a", "b"] {
                    answer(&mut db, id, &w, "implement", at);
                    verdict(&mut db, id, "failed", at);
                }
            }
            "wrong-phase" => {
                answer(&mut db, "c", &w, "plan", at);
                verdict(&mut db, "c", "failed", at);
            }
            "bad-time" => verdict(&mut db, &w, "failed", at - 1),
            "interrupted" => {
                check(&db, &w, at);
                db.execute("UPDATE council_entries SET status='failed' WHERE id=?", [w])
                    .unwrap();
            }
            _ => verdict(&mut db, &w, "failed", at),
        }
    }
    db.execute_batch("UPDATE council_receipts SET run_id='wrong' WHERE request_id='wrong';
        UPDATE council_receipts SET status='unknown' WHERE request_id='unconfirmed';
        INSERT INTO council_receipts(request_id,session_id,operation,run_id,status) VALUES ('duplicate','s','submit','run-alias','accepted');").unwrap();
    refresh(&mut db, at).unwrap();
    assert_eq!(snapshot(&db).unwrap()["improvements"], json!([]));
    assert_eq!(signals(&db, at, None).unwrap().len(), 2);
    db.execute(
        "UPDATE council_memberships SET project_id='q' WHERE session_id='s'",
        [],
    )
    .unwrap();
    assert!(signals(&db, at, None).unwrap().is_empty());
}

#[test]
fn pause_freeze_off_observe_and_manual_withdrawal() {
    let mut db = setup();
    let at = now() - 100;
    mode(&mut db, "off", false);
    for key in ["off1", "off2"] {
        let w = submit(&mut db, key, "implement", at);
        verdict(&mut db, &w, "failed", at);
    }
    mode(&mut db, "observe", false);
    for key in ["obs1", "obs2"] {
        let w = submit(&mut db, key, "implement", at);
        verdict(&mut db, &w, "rework", at);
    }
    refresh(&mut db, at).unwrap();
    assert_eq!(snapshot(&db).unwrap()["improvements"], json!([]));
    mode(&mut db, "managed", false);
    refresh(&mut db, at).unwrap();
    let item = change(&db);
    assert_eq!(item["sampleCount"], 2);
    mode(&mut db, "managed", true);
    let req = request(&item, "adopt", at);
    assert_eq!(mutate(&mut db, |tx| apply(tx, &req)).unwrap_err(), BLOCKED);
    mode(&mut db, "managed", false);
    db.execute("UPDATE council_projects SET paused=1 WHERE id='p'", [])
        .unwrap();
    assert_eq!(mutate(&mut db, |tx| apply(tx, &req)).unwrap_err(), CONFLICT);
    db.execute("UPDATE council_projects SET paused=0 WHERE id='p'", [])
        .unwrap();
    adopt(&mut db, &item, at);
    for (learning, frozen) in [("managed", true), ("observe", false), ("off", false)] {
        mode(&mut db, learning, frozen);
        assert_eq!(guidance(&db, "p", "implement").unwrap(), "");
        let n = db.total_changes();
        refresh(&mut db, at + 1).unwrap();
        assert_eq!(db.total_changes(), n);
    }
    mode(&mut db, "propose", false);
    db.execute("UPDATE council_projects SET paused=1 WHERE id='p'", [])
        .unwrap();
    assert_eq!(guidance(&db, "p", "implement").unwrap(), "");
    let stale = request(&item, "withdraw", at + 2);
    assert_eq!(
        mutate(&mut db, |tx| apply(tx, &stale)).unwrap_err(),
        CONFLICT
    );
    let undo = request(&change(&db), "withdraw", at + 2);
    mutate(&mut db, |tx| apply(tx, &undo)).unwrap();
    db.execute("UPDATE council_projects SET paused=0 WHERE id='p'", [])
        .unwrap();
    assert_eq!(change(&db)["state"], "withdrawn");
    assert_eq!(guidance(&db, "p", "implement").unwrap(), "");
}

#[test]
fn unconfirmed_exposures_are_bounded_and_do_not_generate_evidence() {
    let mut db = setup();
    let at = now() - 100;
    let item = propose(&mut db, at, "failed");
    adopt(&mut db, &item, at);
    for i in 0..MAX_EXPOSURES {
        let expected = if i % 2 == 0 {
            instruction("handoff").unwrap()
        } else {
            ""
        };
        assert_eq!(guidance(&db, "p", "implement").unwrap(), expected);
        let work = pending(&mut db, &format!("trial-{i}"), "implement", at + 1);
        mutate(&mut db, |tx| link(tx, &work, "p", "implement")).unwrap();
    }
    assert_eq!(guidance(&db, "p", "implement").unwrap(), "");
    refresh(&mut db, at + 2).unwrap();
    let ended = change(&db);
    assert_eq!(ended["state"], "withdrawn");
    assert_eq!(ended["result"], "inconclusive");
    for arm in ["candidate", "control"] {
        assert_eq!(
            ended[arm],
            json!({"count":3,"verified":0,"problems":0,"costMicros":null})
        );
    }
    let measured: i64 = db
        .query_row(
            "SELECT count(signal) FROM council_learning_cases WHERE trial=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(measured, 0);
}

#[test]
fn project_cleanup_and_forgetting_are_atomic() {
    let mut db = setup();
    let at = now() - 100;
    let item = propose(&mut db, at, "failed");
    adopt(&mut db, &item, at);
    let req = json!({"op":"removeProject","requestId":"erase","id":"p","projectId":"p","revision":1,"nowMs":at});
    assert_eq!(
        mutate(&mut db, |tx| {
            apply(tx, &req)?;
            ledger::apply(tx, &req)
        })
        .unwrap_err(),
        CONFLICT
    );
    assert_eq!(change(&db)["state"], "active");
    db.execute("DELETE FROM council_entries WHERE request_id='one'", [])
        .unwrap();
    assert_eq!(change(&db)["state"], "withdrawn");
    assert_eq!(change(&db)["sampleCount"], 1);
    db.execute_batch(
        "DELETE FROM council_entries; DELETE FROM council_memberships WHERE session_id='s';",
    )
    .unwrap();
    mutate(&mut db, |tx| {
        apply(tx, &req)?;
        ledger::apply(tx, &req)
    })
    .unwrap();
    assert_eq!(snapshot(&db).unwrap()["improvements"], json!([]));
}

#[test]
fn a_busy_inbox_cannot_evict_trial_evidence_or_hide_a_late_interruption() {
    let mut db = setup();
    let at = now() - 100;
    let item = propose(&mut db, at, "rework");
    adopt(&mut db, &item, at);
    let work = submit(&mut db, "exposed", "implement", at + 1);
    for i in 0..260 {
        pending(&mut db, &format!("busy-{i}"), "plan", at + 2);
    }
    let roots: i64 = db
        .query_row("SELECT count(*) FROM council_learning_roots", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(
        roots,
        256 + 2 + 1,
        "observation queue + baseline + exposure"
    );
    check(&db, &work, at + 3);
    db.execute(
        "UPDATE council_entries SET status='failed' WHERE id=?",
        [&work],
    )
    .unwrap();
    refresh(&mut db, at + 4).unwrap();
    assert_eq!(change(&db)["state"], "withdrawn");
    assert_eq!(change(&db)["problemCount"], 2);
}

#[test]
fn capacity_is_bounded_and_expired_suggestions_are_never_adopted() {
    let mut db = setup();
    let at = now();
    for index in 0..=MAX_OPEN {
        let project = format!("scope-{index:03}");
        db.execute("INSERT INTO council_projects(id,name,description,goal,brief,paused) VALUES(?, 'P','','','',0)",[&project]).unwrap();
        db.execute("INSERT INTO council_memberships VALUES(?1,?1)", [&project])
            .unwrap();
        for suffix in ["first", "second"] {
            let key = format!("{project}-{suffix}");
            let work = pending_in(&mut db, &key, "implement", at, &project, &project);
            accept(&mut db, &key);
            verdict(&mut db, &work, "failed", at);
        }
    }
    refresh(&mut db, at).unwrap();
    let n = db.total_changes();
    refresh(&mut db, at).unwrap();
    assert_eq!(db.total_changes(), n);
    let view = snapshot(&db).unwrap();
    let rows = view["improvements"].as_array().unwrap();
    assert_eq!(rows.len(), MAX_OPEN as usize);
    assert!(rows
        .iter()
        .all(|r| r["state"] == "suggested" && r["sampleCount"] == 2));
    refresh(&mut db, at + MONTH + 1).unwrap();
    assert!(snapshot(&db).unwrap()["improvements"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["state"] == "withdrawn"));
}

#[test]
fn host_replays_saved_decision_and_moving_the_source_invalidates_it() {
    let mut db = setup();
    let at = now() - 100;
    let item = propose(&mut db, at, "rework");
    let req = request(&item, "adopt", at);
    let receipt = crate::council::store(&mut db, &req, false).unwrap();
    assert_eq!(receipt["status"], "saved");
    assert_eq!(crate::council::store(&mut db, &req, true).unwrap(), receipt);
    assert_eq!(change(&db)["revision"], 2);
    for (from, to) in [("p", "q"), ("q", "p")] {
        mutate(&mut db,|tx|ledger::apply(tx,&json!({"op":"assign","requestId":"transfer","previousProjectId":from,"projectId":to,"sessionId":"s"}))).unwrap();
    }
    assert_eq!(change(&db)["state"], "withdrawn");
    assert_eq!(guidance(&db, "p", "implement").unwrap(), "");
    assert_eq!(guidance(&db, "q", "implement").unwrap(), "");
    assert!(signals(&db, at, None).unwrap().is_empty());
}

#[test]
fn stale_wrong_scope_and_untrusted_fields_are_rejected() {
    let mut db = setup();
    let at = now() - 100;
    let item = propose(&mut db, at, "rework");
    assert_eq!(refresh(&mut db, -1).unwrap_err(), INVALID);
    assert!(instruction("simplify")
        .unwrap()
        .contains("Keep every approval"));
    assert_eq!(instruction("skip safety checks").unwrap_err(), STORAGE);
    assert_eq!(instruction("custom text").unwrap_err(), STORAGE);
    let req = request(&item, "adopt", at);
    for (key, value) in [
        ("revision", json!(0)),
        ("nowMs", json!(-1)),
        ("op", json!("submit")),
        ("action", json!("publish")),
        ("script", json!("run")),
        ("sampleCount", json!(500)),
        ("phase", json!("review")),
    ] {
        let mut bad = req.clone();
        bad[key] = value;
        assert_eq!(mutate(&mut db, |tx| apply(tx, &bad)).unwrap_err(), INVALID);
    }
    assert_eq!(
        mutate(&mut db, |tx| apply(
            tx,
            &request(&item, "adopt", at + MONTH + 1)
        ))
        .unwrap_err(),
        CONFLICT
    );
    adopt(&mut db, &item, at);
    let w = pending(&mut db, "other-phase", "plan", at + 1);
    assert_eq!(
        mutate(&mut db, |tx| link(tx, &w, "p", "implement")).unwrap_err(),
        CONFLICT
    );
    refresh(&mut db, at + MONTH).unwrap();
    assert_eq!(change(&db)["state"], "withdrawn");
}
