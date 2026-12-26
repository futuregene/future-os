use super::*;

const A: &str = "alpha/one";
const B: &str = "beta/two";
const DAY: i64 = 86_400_000;

fn database() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("PRAGMA user_version=17; PRAGMA foreign_keys=ON;")
        .unwrap();
    init(&db).unwrap();
    db
}
fn pool() -> Vec<String> {
    vec![B.into(), A.into(), "unused/three".into()]
}
fn submit() -> Value {
    json!({"op":"submit","projectId":"p","intent":"delegate","phase":"implement","accept":"check"})
}
fn settings() -> Value {
    json!({"revision":1,"mode":"auto","coordinatorModel":"unused/three","learning":"propose","frozen":false,"profiles":[
        {"model":A,"phases":["implement","review"],"localOnly":false},
        {"model":B,"phases":["implement","plan"],"localOnly":false}
    ]})
}
fn send(db: &mut Connection, mut request: Value, now: i64) -> Result<Value, String> {
    let tx = db.transaction().unwrap();
    request["nowMs"] = json!(now);
    request["requestId"] = json!("rid");
    let receipt = apply(&tx, &request)?;
    tx.commit().unwrap();
    Ok(receipt)
}
fn save(db: &mut Connection, policy: Value) -> Result<Value, String> {
    send(db, json!({"op":"savePolicy","policy":policy}), 1)
}
fn event(index: i64) -> Value {
    let (model, cost) = if index % 2 == 0 { (A, 100) } else { (B, 40) };
    json!({"runId":format!("run-{index}"),"projectId":"p","phase":"implement","model":model,
        "atMs":10+index,"outcome":"verified","costMicros":cost})
}
fn samples(db: &Connection) -> i64 {
    db.query_row("SELECT count(*) FROM council_policy_samples", [], |r| {
        r.get(0)
    })
    .unwrap()
}
fn trials(db: &Connection) -> Vec<Value> {
    snapshot(db).unwrap()["trials"].as_array().unwrap().clone()
}
fn candidate() -> Connection {
    let mut db = database();
    save(&mut db, settings()).unwrap();
    for n in 0..8 {
        reflect(&mut db, &event(n)).unwrap();
    }
    assert_eq!(trials(&db)[0]["status"], "candidate");
    db
}
fn control(db: &mut Connection, t: &Value, action: &str, now: i64) -> Result<Value, String> {
    send(
        db,
        json!({"op":"trialControl","id":t["id"],"revision":t["revision"],"action":action}),
        now,
    )
}
fn advance(db: &mut Connection, action: &str, now: i64) -> Value {
    let t = &trials(db)[0];
    let receipt = control(db, t, action, now).unwrap();
    assert_eq!(receipt["entryId"], t["id"]);
    trials(db).remove(0)
}
fn grant<'a>(t: &'a Value, root: &'a str, now: i64) -> Permit<'a> {
    Permit {
        trial_id: t["id"].as_str().unwrap(),
        revision: t["revision"].as_i64().unwrap(),
        root_id: root,
        environment: "test-runtime-v1",
        now_ms: now,
    }
}
fn assign(db: &mut Connection, t: &Value, root: &str, now: i64) -> Result<String, String> {
    let tx = db.transaction().unwrap();
    let result = select_scoped(&tx, &submit(), &pool(), &[], Some(&grant(t, root, now)))?;
    tx.commit().unwrap();
    Ok(result.selected.unwrap())
}
fn limited() -> (Connection, Value) {
    let mut db = candidate();
    let s = advance(&mut db, "shadow", 20);
    for n in 0..4 {
        assert_eq!(
            assign(&mut db, &s, &format!("shadow-{n}"), 21 + n).unwrap(),
            A
        );
    }
    let t = advance(&mut db, "start", 30);
    (db, t)
}
fn observe_assignment(db: &mut Connection, t: &Value, n: i64) -> Value {
    let root = format!("root-{n}");
    let model = assign(db, t, &root, 100 + n).unwrap();
    assert_eq!(assign(db, t, &root, 100 + n).unwrap(), model);
    let mut obs = event(100 + n);
    obs["rootId"] = json!(root);
    obs["costMicros"] = json!(if model == B { 40 } else { 100 });
    obs["model"] = json!(model);
    obs
}

#[test]
fn schema_is_independent_reentrant_and_fails_closed() {
    let db = database();
    init(&db).unwrap();
    let view = snapshot(&db).unwrap();
    assert_eq!(
        view["policy"],
        json!({"revision":1,"mode":"fixed","coordinatorModel":"","learning":"observe","profiles":[],"frozen":false})
    );
    assert_eq!(view["trials"], json!([]));
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        17
    );
    assert_eq!(select(&db, &submit(), &[]).unwrap(), None);
    db.execute("UPDATE council_policy_config SET schema_version=2", [])
        .unwrap();
    assert_eq!(init(&db).unwrap_err(), STORAGE);
    assert_eq!(select(&db, &submit(), &pool()).unwrap_err(), STORAGE);
}

#[test]
fn policy_cas_rejects_unknown_capabilities_and_ambiguous_profiles() {
    let mut db = database();
    for (field, value) in [
        ("mode", json!("run")),
        ("learning", json!("always")),
        ("script", json!("private")),
        ("coordinatorModel", json!("bare-model")),
        ("profiles", json!([])),
    ] {
        let mut p = settings();
        if field == "profiles" {
            p["profiles"][1]["model"] = json!(A);
        } else {
            p[field] = value;
        }
        assert_eq!(save(&mut db, p).unwrap_err(), INVALID);
    }
    for phases in [json!([]), json!(["plan", "plan"]), json!(["publish"])] {
        let mut p = settings();
        p["profiles"][0]["phases"] = phases;
        assert_eq!(save(&mut db, p).unwrap_err(), INVALID);
    }
    assert_eq!(
        save(&mut db, settings()).unwrap(),
        json!({"requestId":"rid","status":"saved"})
    );
    assert_eq!(save(&mut db, settings()).unwrap_err(), CONFLICT);
    init(&db).unwrap();
    assert_eq!(snapshot(&db).unwrap()["policy"]["revision"], 2);
}

#[test]
fn roles_model_identity_and_locality_are_hard_boundaries() {
    let mut db = database();
    let mut p = settings();
    p["profiles"][0]["localOnly"] = json!(true);
    save(&mut db, p).unwrap();
    let mut req = submit();
    req["local"] = json!([A]);
    req["destination"] = json!("local");
    assert_eq!(select(&db, &req, &pool()).unwrap().unwrap(), B);
    assert_eq!(
        select_scoped(&db, &req, &pool(), &[A.into()], None)
            .unwrap()
            .selected
            .unwrap(),
        A
    );
    req["phase"] = json!("review");
    assert_eq!(select(&db, &req, &pool()).unwrap_err(), MODEL);
    req["model"] = json!(B);
    assert_eq!(select(&db, &req, &pool()).unwrap_err(), MODEL);
    req["model"] = json!(A);
    assert_eq!(select(&db, &req, &pool()).unwrap_err(), MODEL);
    req["model"] = json!("other/one");
    assert_eq!(select(&db, &req, &pool()).unwrap_err(), MODEL);
    req["sessionId"] = json!("existing");
    assert_eq!(select(&db, &req, &pool()).unwrap_err(), CONFLICT);
    req.as_object_mut().unwrap().remove("model");
    assert_eq!(select(&db, &req, &[]).unwrap(), None);
    assert_eq!(
        select(&db, &submit(), &["unused/three".into()]).unwrap_err(),
        MODEL
    );
}

#[test]
fn suggestion_is_never_a_dispatch_and_manual_names_do_not_update_preferences() {
    let mut db = database();
    let mut p = settings();
    p["mode"] = json!("suggest");
    save(&mut db, p).unwrap();
    let decision = select_scoped(&db, &submit(), &pool(), &[], None).unwrap();
    assert_eq!(decision.suggestion.unwrap(), A);
    assert_eq!(decision.selected.unwrap(), "unused/three");
    assert_eq!(select(&db, &submit(), &[A.into()]).unwrap_err(), MODEL);
    let mut request = submit();
    request["model"] = json!(B);
    assert_eq!(select(&db, &request, &pool()).unwrap().unwrap(), B);
    assert_eq!(
        select(&db, &submit(), &pool()).unwrap().unwrap(),
        "unused/three"
    );
}

#[test]
fn observation_is_idempotent_correctable_and_never_voted_by_a_client() {
    let mut db = database();
    for n in 0..8 {
        reflect(&mut db, &event(n)).unwrap();
    }
    assert!(trials(&db).is_empty());
    let mut e = event(0);
    assert_eq!(send(&mut db, e.clone(), 20).unwrap_err(), INVALID);
    e["origin"] = json!("maintenance");
    e["runId"] = json!("no-recursion");
    reflect(&mut db, &e).unwrap();
    assert_eq!(samples(&db), 8);
    let mut e = event(0);
    e["projectId"] = json!("wrong");
    assert_eq!(reflect(&mut db, &e).unwrap_err(), CONFLICT);
    e = event(0);
    e["outcome"] = json!("rework");
    assert_eq!(reflect(&mut db, &e).unwrap_err(), CONFLICT);
    e["atMs"] = json!(30);
    reflect(&mut db, &e).unwrap();
    reflect(&mut db, &event(0)).unwrap();
    e["atMs"] = json!(50);
    reflect(&mut db, &e).unwrap();
    let mut older = event(0);
    older["atMs"] = json!(40);
    reflect(&mut db, &older).unwrap();
    assert_eq!(samples(&db), 8);
    assert_eq!(
        db.query_row(
            "SELECT outcome FROM council_policy_samples WHERE run='run-0'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "rework"
    );
    e["costMicros"] = json!(-1);
    assert_eq!(reflect(&mut db, &e).unwrap_err(), INVALID);
    let mut p = settings();
    p["learning"] = json!("off");
    save(&mut db, p).unwrap();
    reflect(&mut db, &event(9)).unwrap();
    assert_eq!(samples(&db), 8);
}

#[test]
fn discovery_requires_complete_comparable_cohorts_and_no_promotion_by_replay() {
    for (k, v) in [
        ("projectId", json!("other")),
        ("phase", json!("plan")),
        ("outcome", json!("unknown")),
        ("costMicros", json!(400)),
        ("costMicros", Value::Null),
    ] {
        let mut db = database();
        save(&mut db, settings()).unwrap();
        for n in 0..7 {
            reflect(&mut db, &event(n)).unwrap();
        }
        let mut e = event(7);
        if v.is_null() {
            e.as_object_mut().unwrap().remove(k);
        } else {
            e[k] = v;
        }
        for _ in 0..8 {
            reflect(&mut db, &e).unwrap();
        }
        assert!(trials(&db).is_empty());
    }
    let mut db = candidate();
    let t = &trials(&db)[0];
    assert_eq!(control(&mut db, t, "promote", 50).unwrap_err(), BLOCKED);
    let mut correction = event(7);
    correction["outcome"] = json!("rework");
    correction["atMs"] = json!(90);
    reflect(&mut db, &correction).unwrap();
    assert_eq!(trials(&db)[0]["status"], "revoked");
    assert_eq!(control(&mut db, t, "shadow", 100).unwrap_err(), CONFLICT);
}

#[test]
fn unpriced_rework_prompts_review_but_passive_comparisons_never_dispatch_a_challenger() {
    let mut db = database();
    save(&mut db, settings()).unwrap();
    for n in 0..8 {
        let mut e = event(n);
        e.as_object_mut().unwrap().remove("costMicros");
        if matches!(n, 0 | 2) {
            e["outcome"] = json!("rework");
        }
        reflect(&mut db, &e).unwrap();
    }
    let t = advance(&mut db, "shadow", 20);
    assert!(t["evidence"].as_str().unwrap().contains("? µ"));
    let mut req = submit();
    req["nowMs"] = json!(21);
    req["requestId"] = json!("rollback");
    let tx = db.transaction().unwrap();
    select(&tx, &req, &pool()).unwrap();
    tx.rollback().unwrap();
    for n in [0, 0, 1, 2, 3] {
        if n == 3 {
            assert_eq!(control(&mut db, &t, "start", 23).unwrap_err(), BLOCKED);
        }
        req["requestId"] = json!(format!("dispatch-{n}"));
        let tx = db.transaction().unwrap();
        assert_eq!(select(&tx, &req, &pool()).unwrap().unwrap(), A);
        tx.commit().unwrap();
    }
    let trial = advance(&mut db, "start", 30);
    req["permit"] = json!({"trialId":trial["id"],"budget":999,"rootId":"bogus"});
    let tx = db.transaction().unwrap();
    assert_eq!(select(&tx, &req, &pool()).unwrap().unwrap(), A);
    tx.commit().unwrap();
    assert_eq!(
        control(&mut db, &trial, "promote", 10 * DAY).unwrap_err(),
        BLOCKED
    );
}

#[test]
fn shadow_is_read_only_for_execution_and_needs_host_scope_and_a_transaction() {
    let mut db = candidate();
    let s = advance(&mut db, "shadow", 20);
    let mut req = submit();
    req["trialId"] = s["id"].clone();
    req["budgetAllowed"] = json!(true);
    assert_eq!(select(&db, &req, &pool()).unwrap().unwrap(), A);
    assert_eq!(
        select_scoped(&db, &req, &pool(), &[], Some(&grant(&s, "s", 25))).unwrap_err(),
        BLOCKED
    );
    for _ in 0..4 {
        assert_eq!(assign(&mut db, &s, "s", 25).unwrap(), A);
    }
    assert_eq!(control(&mut db, &s, "start", 26).unwrap_err(), BLOCKED);
    assert_eq!(assign(&mut db, &s, "run-1", 27).unwrap_err(), CONFLICT);
    let tx = db.transaction().unwrap();
    let mut permit = grant(&s, "fresh", 27);
    permit.environment = "another";
    assert_eq!(
        select_scoped(&tx, &req, &pool(), &[], Some(&permit)).unwrap_err(),
        BLOCKED
    );
    permit.environment = "test-runtime-v1";
    assert_eq!(
        select_scoped(&tx, &req, &[A.into()], &[], Some(&permit)).unwrap_err(),
        BLOCKED
    );
    for (field, value) in [
        ("projectId", "q"),
        ("intent", "explore"),
        ("accept", ""),
        ("phase", "plan"),
    ] {
        let mut r = req.clone();
        r[field] = json!(value);
        assert!(select_scoped(&tx, &r, &pool(), &[], Some(&permit)).is_err());
    }
}

#[test]
fn no_overlap_or_silent_reactivation_after_freeze_or_policy_change() {
    let mut db = candidate();
    let shadow = advance(&mut db, "shadow", 20);
    for n in 10..18 {
        let mut e = event(n);
        e["projectId"] = json!("q");
        reflect(&mut db, &e).unwrap();
    }
    let second = &trials(&db)[0];
    assert_eq!(second["projectId"], "q");
    assert_eq!(
        control(&mut db, second, "shadow", 30).unwrap_err(),
        CONFLICT
    );
    let mut p = snapshot(&db).unwrap()["policy"].clone();
    p["frozen"] = json!(true);
    save(&mut db, p).unwrap();
    assert!(trials(&db).iter().all(|t| t["status"] == "revoked"));
    assert_eq!(
        assign(&mut db, &shadow, "blocked", 31).unwrap_err(),
        BLOCKED
    );
    assert_eq!(select(&db, &submit(), &pool()).unwrap().unwrap(), A);
}

#[test]
fn independent_holdout_has_a_hard_cap_billing_gate_and_reopen_window() {
    let (mut db, t) = limited();
    let mut unbilled = None;
    for n in 0..64 {
        let mut e = observe_assignment(&mut db, &t, n);
        if n == 1 {
            unbilled = Some(e.clone());
            e.as_object_mut().unwrap().remove("costMicros");
        }
        reflect(&mut db, &e).unwrap();
        if n == 5 {
            assert_eq!(
                control(&mut db, &t, "promote", 9 * DAY).unwrap_err(),
                BLOCKED
            );
        }
    }
    assert_eq!(
        assign(&mut db, &t, "one-too-many", 200).unwrap_err(),
        BLOCKED
    );
    assert_eq!(
        control(&mut db, &t, "promote", 9 * DAY).unwrap_err(),
        BLOCKED
    );
    let mut e = unbilled.unwrap();
    e["atMs"] = json!(300);
    reflect(&mut db, &e).unwrap();
    assert_eq!(control(&mut db, &t, "promote", 301).unwrap_err(), BLOCKED);
    let stable = advance(&mut db, "promote", 9 * DAY);
    assert_eq!(stable["status"], "stable");
    init(&db).unwrap();
    assert_eq!(assign(&mut db, &stable, "next", 10 * DAY).unwrap(), B);
    assert_eq!(
        assign(&mut db, &stable, "expired", 31 * DAY).unwrap_err(),
        BLOCKED
    );
    assert_eq!(select(&db, &submit(), &pool()).unwrap().unwrap(), A);
    let mut p = snapshot(&db).unwrap()["policy"].clone();
    p["frozen"] = json!(true);
    save(&mut db, p).unwrap();
    let pinned = &trials(&db)[0];
    assert_eq!(assign(&mut db, pinned, "frozen", 11 * DAY).unwrap(), B);
    let mut fail = event(501);
    fail["rootId"] = json!("next");
    fail["outcome"] = json!("rework");
    fail["atMs"] = json!(12 * DAY);
    reflect(&mut db, &fail).unwrap();
    assert_eq!(trials(&db)[0]["status"], "revoked");
    assert_eq!(
        assign(&mut db, pinned, "stale", 12 * DAY).unwrap_err(),
        BLOCKED
    );
    assert_eq!(select(&db, &submit(), &pool()).unwrap().unwrap(), A);
}

#[test]
fn candidate_cannot_rewrite_criteria_unverified_expensive_or_expired_work_cannot_win() {
    let (mut db, t) = limited();
    let forged = json!({"op":"trialControl","action":"promote","id":t["id"],
        "revision":t["revision"],"evidence":"all passed","required":0});
    assert_eq!(send(&mut db, forged, 40).unwrap_err(), INVALID);
    for n in 0..64 {
        let mut e = observe_assignment(&mut db, &t, n);
        e["costMicros"] = json!(100);
        reflect(&mut db, &e).unwrap();
    }
    assert_eq!(
        control(&mut db, &t, "promote", 10 * DAY).unwrap_err(),
        BLOCKED
    );
    tick(&db, 31 * DAY).unwrap();
    assert_eq!(trials(&db)[0]["status"], "revoked");
    assert_eq!(assign(&mut db, &t, "late", 31 * DAY).unwrap_err(), BLOCKED);
}

#[test]
fn challenger_failure_stops_the_trial_before_full_exposure() {
    let (mut db, t) = limited();
    for n in 0..2 {
        let mut e = observe_assignment(&mut db, &t, n);
        if e["model"] == B {
            e["outcome"] = json!("failed");
            reflect(&mut db, &e).unwrap();
            break;
        }
    }
    assert_eq!(trials(&db)[0]["status"], "revoked");
    assert_eq!(assign(&mut db, &t, "stop", 200).unwrap_err(), BLOCKED);
}

#[test]
fn rollback_and_ledger_resolution_are_atomic_and_a_mismatched_executor_stops_traffic() {
    let (mut db, t) = limited();
    let mut e = observe_assignment(&mut db, &t, 0);
    e["model"] = json!("mismatch/executor");
    let tx = db.transaction().unwrap();
    reflect_in(&tx, &e).unwrap();
    assert_eq!(trials(&tx)[0]["status"], "revoked");
    tx.rollback().unwrap();
    assert_eq!(trials(&db)[0]["status"], "trial");
    reflect(&mut db, &e).unwrap();
    assert_eq!(trials(&db)[0]["status"], "revoked");
    assert_eq!(assign(&mut db, &t, "root-1", 200).unwrap_err(), BLOCKED);
}

#[test]
fn rejected_or_withdrawn_trials_stay_dead_and_removal_purges_dependencies() {
    let (mut db, t) = limited();
    advance(&mut db, "revoke", 40);
    assert_eq!(control(&mut db, &t, "promote", 50).unwrap_err(), CONFLICT);
    send(&mut db, json!({"op":"removeProject","projectId":"p"}), 55).unwrap();
    assert_eq!(samples(&db), 0);
    assert!(trials(&db).is_empty());
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM council_policy_assignments", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    let mut db = candidate();
    advance(&mut db, "reject", 30);
    for n in 10..20 {
        reflect(&mut db, &event(n)).unwrap();
    }
    assert_eq!(trials(&db).len(), 1);
    assert_eq!(trials(&db)[0]["status"], "rejected");
}

#[test]
fn an_invalid_clock_or_expired_candidate_cannot_start_a_shadow_before_the_sweep() {
    let mut db = candidate();
    let before = trials(&db);
    for invalid in [-1, MAX_SAFE + 1] {
        assert_eq!(tick(&db, invalid).unwrap_err(), INVALID);
    }
    for now in [0, 31 * DAY] {
        assert_eq!(
            control(&mut db, &before[0], "shadow", now).unwrap_err(),
            BLOCKED
        );
    }
    assert_eq!(trials(&db), before);
    tick(&db, 31 * DAY).unwrap();
    assert_eq!(trials(&db)[0]["status"], "revoked");
}

#[test]
fn control_never_acknowledges_a_transition_that_updated_no_rows() {
    let mut db = candidate();
    let before = trials(&db);
    // Inject a silent write veto: a successful SQL statement alone is not
    // evidence that the requested revision was actually installed.
    db.execute_batch(
        "CREATE TEMP TRIGGER veto_transition BEFORE UPDATE OF status
        ON council_policy_trials BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    assert_eq!(
        control(&mut db, &before[0], "shadow", 20).unwrap_err(),
        CONFLICT
    );
    assert_eq!(trials(&db), before);
    db.execute_batch("DROP TRIGGER veto_transition").unwrap();
    assert_eq!(advance(&mut db, "shadow", 21)["status"], "shadow");
}

#[test]
fn shadow_needs_a_root_and_an_eligible_challenger_to_count_a_comparison() {
    let mut db = candidate();
    let shadow = advance(&mut db, "shadow", 20);
    let mut req = submit();
    req["nowMs"] = json!(21);
    let tx = db.transaction().unwrap();
    assert_eq!(select(&tx, &req, &pool()).unwrap().as_deref(), Some(A));
    req["requestId"] = json!("baseline-only");
    assert_eq!(select(&tx, &req, &[A.into()]).unwrap().as_deref(), Some(A));
    tx.commit().unwrap();
    assert_eq!(trials(&db), vec![shadow.clone()]);
    assert_eq!(control(&mut db, &shadow, "start", 22).unwrap_err(), BLOCKED);
}

#[test]
fn only_auto_submissions_can_use_a_permit_and_shadow_roots_cannot_enter_holdout() {
    let (mut db, trial) = limited();
    assert_eq!(
        assign(&mut db, &trial, "shadow-0", 40).unwrap_err(),
        CONFLICT
    );
    let mut answer = submit();
    answer["op"] = json!("answer");
    assert_eq!(select(&db, &answer, &pool()).unwrap_err(), INVALID);
    let mut unknown = submit();
    unknown["phase"] = json!("publish");
    assert_eq!(select(&db, &unknown, &pool()).unwrap_err(), INVALID);
    assert_eq!(
        send(&mut db, json!({"op":"promote","id":trial["id"]}), 41).unwrap_err(),
        INVALID
    );
    let mut p = snapshot(&db).unwrap()["policy"].clone();
    p["mode"] = json!("fixed");
    save(&mut db, p).unwrap();
    assert_eq!(assign(&mut db, &trial, "fresh", 42).unwrap_err(), BLOCKED);
    assert_eq!(trials(&db)[0]["status"], "revoked");
}

#[test]
fn a_holdout_root_needs_matching_scope_time_and_one_actual_run() {
    let (mut db, trial) = limited();
    let before = samples(&db);
    let obs = observe_assignment(&mut db, &trial, 0);
    for (field, value) in [
        ("phase", json!("review")),
        ("projectId", json!("different")),
        ("atMs", json!(99)),
    ] {
        let mut invalid = obs.clone();
        invalid[field] = value;
        assert_eq!(reflect(&mut db, &invalid).unwrap_err(), CONFLICT, "{field}");
    }
    assert_eq!(samples(&db), before);
    reflect(&mut db, &obs).unwrap();
    let mut other = obs.clone();
    other["runId"] = json!("second-run");
    assert_eq!(reflect(&mut db, &other).unwrap_err(), CONFLICT);
    assert_eq!(samples(&db), before + 1);
    assert_eq!(trials(&db)[0]["status"], "trial");
}

#[test]
fn an_unassigned_root_without_a_phase_pool_is_observed_but_never_proposed() {
    let mut db = database();
    let mut p = settings();
    p["profiles"] = json!([]);
    save(&mut db, p).unwrap();
    for (field, value) in [
        ("model", "unqualified"),
        ("phase", "publish"),
        ("outcome", "accepted"),
    ] {
        let mut malformed = event(0);
        malformed[field] = json!(value);
        assert_eq!(
            reflect(&mut db, &malformed).unwrap_err(),
            INVALID,
            "{field}"
        );
    }
    assert_eq!(samples(&db), 0);
    for n in 0..8 {
        let mut obs = event(n);
        obs["rootId"] = json!(format!("ordinary-{n}"));
        reflect(&mut db, &obs).unwrap();
    }
    assert_eq!(samples(&db), 8);
    assert!(trials(&db).is_empty());
}
