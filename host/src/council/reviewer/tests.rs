use super::*;
use crate::remote::test_support::{sign_in, MockPlatform};
use crate::test_support::agent::TestHome;

const MODEL: &str = "future/gpt-6.3-astra";
fn policy(mode: &str, revision: i64) -> Value {
    json!({"op":"setReviewPolicy","mode":mode,"projectId":"p","model":MODEL,"learn":true,"revision":revision,"dailyLimit":4,"nowMs":now(),"requestId":format!("save-{revision}")})
}
fn setup() -> Connection {
    let db = open(Path::new(":memory:")).unwrap();
    db.execute_batch("UPDATE council_settings SET enabled=1;INSERT INTO council_login VALUES(1,'scope',zeroblob(32));
        INSERT INTO council_projects VALUES('p',1,'Atlas','','','','delegate',0);
        INSERT INTO council_memberships VALUES('s','p');").unwrap();
    db
}

#[test]
fn opt_in_is_scoped_revisioned_and_does_not_survive_principal_changes() {
    let mut db = setup();
    assert_eq!(snapshot(&db, now()).unwrap()["reviewPolicy"]["mode"], "off");
    let mut req = policy("auto", 1);
    for (key, bad) in [
        ("mode", json!("all")),
        ("model", json!("codex-cli/gpt-6.3-astra")),
        ("dailyLimit", json!(31)),
        ("learn", json!("yes")),
        ("projectId", json!("gone")),
    ] {
        let mut r = req.clone();
        r[key] = bad;
        assert!(store(&mut db, &r, false).is_err());
    }
    store(&mut db, &req, true).unwrap();
    req["requestId"] = "late".into();
    assert_eq!(store(&mut db, &req, false).unwrap_err(), CONFLICT);
    assert!(!guidance(&db, "p").unwrap().is_empty());
    assert!(guidance(&db, "q").unwrap().is_empty());
    store(&mut db, &policy("off", 2), true).unwrap();
    assert!(guidance(&db, "p").unwrap().is_empty());
    store(&mut db, &policy("draft", 3), false).unwrap();
    db.execute_batch("UPDATE council_settings SET enabled=0;UPDATE council_settings SET enabled=1")
        .unwrap();
    assert_eq!(snapshot(&db, now()).unwrap()["reviewPolicy"]["mode"], "off");
    assert!(mutate(&mut db, |tx| apply(tx, &json!({"op":"fake","nowMs":1}))).is_err());
}

#[test]
fn semantic_opt_in_expires_with_its_revision_and_is_not_a_grant() {
    let mut db = setup();
    assert_eq!(
        snapshot(&db, now()).unwrap()["reviewPolicy"]["semantic"],
        false
    );
    let mut req = policy("draft", 1);
    for bad in [json!(null), json!("true"), json!(1)] {
        req["semantic"] = bad;
        assert_eq!(store(&mut db, &req, true).unwrap_err(), INVALID);
    }
    req["semantic"] = true.into();
    store(&mut db, &req, true).unwrap();
    init(&db).unwrap();
    assert_eq!(
        snapshot(&db, now()).unwrap()["reviewPolicy"]["semantic"],
        true
    );
    assert_eq!(scope(&db, "p").unwrap(), Some((false, false)));
    assert_eq!(scope(&db, "other").unwrap(), None);
    store(&mut db, &policy("execute", 2), true).unwrap();
    assert_eq!(
        snapshot(&db, now()).unwrap()["reviewPolicy"]["semantic"],
        false
    );
    let mut req = policy("off", 3);
    req["semantic"] = true.into();
    store(&mut db, &req, true).unwrap();
    assert_eq!(
        snapshot(&db, now()).unwrap()["reviewPolicy"]["semantic"],
        false
    );
}

fn global_policy(mode: &str, revision: i64) -> Value {
    let mut req = policy(mode, revision);
    req["global"] = true.into();
    req["projectId"] = "".into();
    req
}

#[test]
fn a_global_grant_requires_both_explicit_fields_and_never_upgrades_a_legacy_policy() {
    let mut db = setup();
    db.execute_batch(
        "INSERT INTO council_projects VALUES('q',1,'Second','','','','delegate',0);
        UPDATE council_review_policy SET mode='auto',project='p',model='future/test',revision=9;
        INSERT INTO council_review_execute VALUES(9);",
    )
    .unwrap();
    init(&db).unwrap();
    let original = snapshot(&db, now()).unwrap();
    assert_eq!(original["reviewPolicy"]["supportsGlobal"], true);
    assert_eq!(original["reviewPolicy"]["global"], false);
    assert_eq!(original["reviewPolicy"]["mode"], "execute");
    assert_eq!(scope(&db, "p").unwrap(), Some((false, true)));
    assert_eq!(scope(&db, "q").unwrap(), None);
    for (key, bad) in [
        ("global", None),
        ("global", Some(json!(false))),
        ("global", Some(json!("true"))),
        ("projectId", None),
        ("projectId", Some(json!(null))),
        ("projectId", Some(json!("p"))),
    ] {
        let mut req = global_policy("execute", 9);
        if let Some(value) = bad {
            req[key] = value;
        } else {
            req.as_object_mut().unwrap().remove(key);
        }
        assert_eq!(store(&mut db, &req, false).unwrap_err(), INVALID);
    }
    assert_eq!(
        store(&mut db, &global_policy("execute", 8), true).unwrap_err(),
        CONFLICT
    );
    assert_eq!(snapshot(&db, now()).unwrap(), original);
    store(&mut db, &global_policy("draft", 9), false).unwrap();
    init(&db).unwrap();
    for pid in ["p", "q"] {
        assert_eq!(scope(&db, pid).unwrap(), Some((true, false)));
    }
    assert!(guidance(&db, "missing").unwrap().is_empty());
    store(&mut db, &policy("auto", 10), true).unwrap();
    assert_eq!(scope(&db, "p").unwrap(), Some((false, false)));
    assert_eq!(scope(&db, "q").unwrap(), None);
    assert_eq!(
        snapshot(&db, now()).unwrap()["reviewPolicy"]["global"],
        false
    );
}

#[test]
fn global_scope_tracks_project_opt_out_pause_creation_and_removal_but_never_survives_disable() {
    let mut db = setup();
    store(&mut db, &global_policy("execute", 1), true).unwrap();
    db.execute_batch(
        "INSERT INTO council_projects VALUES('q',1,'Second','','','','decisions',0);
        INSERT INTO council_attention_phases VALUES('q','plan','delegate',1);",
    )
    .unwrap();
    assert_eq!(scope(&db, "q").unwrap(), Some((true, true)));
    for participation in ["lead", "explore"] {
        db.execute(
            "UPDATE council_projects SET participation=? WHERE id='q'",
            [participation],
        )
        .unwrap();
        assert!(guidance(&db, "q").unwrap().is_empty());
        assert!(!guidance(&db, "p").unwrap().is_empty());
    }
    db.execute_batch("UPDATE council_projects SET participation='delegate',paused=1 WHERE id='q';")
        .unwrap();
    assert_eq!(scope(&db, "q").unwrap(), None);
    db.execute_batch("DELETE FROM council_projects WHERE id='q';")
        .unwrap();
    let view = snapshot(&db, now()).unwrap();
    assert_eq!(view["reviewPolicy"]["revision"], 2);
    assert_eq!(view["reviewPolicy"]["global"], true);
    assert_eq!(scope(&db, "p").unwrap(), Some((true, true)));
    store(&mut db, &global_policy("off", 2), true).unwrap();
    assert_eq!(scope(&db, "p").unwrap(), None);
    assert_eq!(
        snapshot(&db, now()).unwrap()["reviewPolicy"]["global"],
        false
    );
    store(&mut db, &global_policy("auto", 3), true).unwrap();
    db.execute_batch(
        "UPDATE council_settings SET enabled=0; UPDATE council_settings SET enabled=1",
    )
    .unwrap();
    assert_eq!(scope(&db, "p").unwrap(), None);
    assert_eq!(snapshot(&db, now()).unwrap()["reviewPolicy"]["mode"], "off");
}

#[test]
fn global_drafts_do_not_enroll_exploration_or_a_phase_reserved_for_the_user() {
    let mut db = setup();
    store(&mut db, &global_policy("draft", 1), true).unwrap();
    db.execute_batch("INSERT INTO council_attention_phases VALUES('p','plan','lead',1),('p','review','explore',1);
        INSERT INTO council_receipts(request_id,operation,status,session_id,run_id,entry_id) VALUES('k','submit','accepted','s','r','w');
        INSERT INTO council_entries(id,project_id,request_id,session_id,run_id,kind,status,title,body,updated_at_ms,acceptance) VALUES('w','p','k','s','r','work','accepted','t','',1,'');").unwrap();
    for (phase, intent, expected) in [
        ("plan", "delegate", 0),
        ("review", "delegate", 0),
        ("implement", "explore", 0),
        ("implement", "delegate", 1),
    ] {
        let tx = db.transaction().unwrap();
        enroll(
            &tx,
            "w",
            "p",
            "s",
            &json!({"phase":phase,"intent":intent}),
            None,
        )
        .unwrap();
        let count: i64 = tx
            .query_row(
                "SELECT count(*) FROM council_review_enrolled WHERE project='p'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, expected, "{phase} {intent}");
        tx.rollback().unwrap();
    }
}

#[test]
fn shadow_ignores_abstentions_inflight_commented_and_rejected_answers() {
    let mut db = setup();
    store(&mut db, &global_policy("draft", 1), true).unwrap();
    db.execute_batch("INSERT INTO council_receipts(request_id,operation,status,session_id,run_id,entry_id) VALUES('k','submit','accepted','s','r','w');
        INSERT INTO council_entries(id,project_id,request_id,session_id,run_id,kind,status,title,body,updated_at_ms,acceptance) VALUES('w','p','k','s','r','work','accepted','t','',1,'');
        INSERT INTO council_handoffs VALUES('w','plan',1);
        INSERT INTO council_review_enrolled VALUES('w','p','s',2,0);
        INSERT INTO council_reviews(id,work,question,title,model,state,updated) VALUES('t','w','q','title','future/test','checking',1);").unwrap();
    for (state, proposal, text, result, compared) in [
        ("checking", None, "", "accepted", 0),
        ("manual", None, "", "accepted", 0),
        ("stopped", Some("a"), "", "accepted", 0),
        ("draft", Some("a"), "Not quite", "accepted", 0),
        ("draft", Some("a"), "", "rejected", 0),
        ("draft", Some("a"), "", "accepted", 1),
    ] {
        let tx = db.transaction().unwrap();
        tx.execute(
            "UPDATE council_reviews SET state=?,selected=?",
            params![state, proposal],
        )
        .unwrap();
        manual(&tx, &json!({"sessionId":"s","questionId":"q","requestId":"ans","selectedIds":["a"],"text":text}), "r", None).unwrap();
        settle(&tx, &json!({"requestId":"ans","status":"unknown"})).unwrap();
        assert_eq!(
            snapshot(&tx, now()).unwrap()["reviewPolicy"]["shadow"],
            json!({"compared":0,"agreed":0})
        );
        let final_receipt = json!({"requestId":"ans","status":result});
        settle(&tx, &final_receipt).unwrap();
        settle(&tx, &final_receipt).unwrap();
        assert_eq!(
            snapshot(&tx, now()).unwrap()["reviewPolicy"]["shadow"],
            json!({"compared":compared,"agreed":compared}),
            "{state} {text} {result}"
        );
        tx.execute("DELETE FROM council_memberships WHERE session_id='s'", [])
            .unwrap();
        assert_eq!(
            snapshot(&tx, now()).unwrap()["reviewPolicy"]["shadow"],
            json!({"compared":0,"agreed":0})
        );
        tx.rollback().unwrap();
    }
}

#[tokio::test]
async fn a_stale_or_signed_out_reviewer_never_uses_the_next_accounts_credential() {
    let _home = TestHome::new("review-stale");
    let server = MockPlatform::start().await;
    sign_in(server.url());
    server.push(
        "/client/v1/account/profile",
        200,
        json!({"user_id":"one","email":""}),
    );
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    let mut db = open(&who.path).unwrap();
    mutate(&mut db, |tx| account::remember(tx, &who)).unwrap();
    db.execute("UPDATE council_settings SET enabled=1", [])
        .unwrap();
    assert!(guard(&who, "gone").await.is_err());
    assert_eq!(server.requests().len(), 1);
    account::sign_out().await;
}

#[test]
fn forged_auto_flags_and_offline_feedback_never_grant_a_ticket() {
    let mut db = setup();
    let forged = json!({"op":"answer","sessionId":"s","requestId":"invented","questionId":"q","selectedIds":["short"],"automatic":true});
    assert_eq!(
        mutate(&mut db, |tx| authorize(
            tx,
            &forged,
            "r",
            Some("length"),
            Reply::Display,
            None
        ))
        .unwrap_err(),
        STALE
    );
    assert_eq!(
        mutate(&mut db, |tx| authorize(
            tx,
            &forged,
            "r",
            None,
            Reply::Display,
            None
        ))
        .unwrap_err(),
        STALE
    );
    assert_eq!(
        store(
            &mut db,
            &json!({"op":"stopReview","requestId":"stop","id":"unknown","nowMs":1}),
            true
        )
        .unwrap_err(),
        CONFLICT
    );
}

#[test]
fn bundled_selection_is_not_a_license_to_replace_an_explicit_reviewer() {
    let mut db = open(Path::new(":memory:")).unwrap();
    // Old activation succeeded without a model. A later explicit opt-in
    // can look identical to a default (global, revision two, same cap).
    store(&mut db,&json!({"op":"enable","enabled":true,"automationDefaults":true,"requestId":"first","nowMs":now()}),true).unwrap();
    let mut req = global_policy("execute", 1);
    req["learn"] = false.into();
    req["dailyLimit"] = 5.into();
    store(&mut db, &req, true).unwrap();
    assert!(!managed(&db).unwrap());
    assert_eq!(
        snapshot(&db, now()).unwrap()["reviewPolicy"]["model"],
        MODEL
    );
    let models = [
        "future/decider",
        "future/tts",
        "future/video-gen",
        "future/image-gen",
        "future/test-cli",
        "future/available",
        "omlx/flash",
        "codex-cli/gpt-6.3-astra",
    ]
    .map(str::to_owned);
    for invalid in &models[..5] {
        assert_eq!(select(&models, invalid, "future/available"), None);
    }
    assert_eq!(select(&models, MODEL, "future/available"), None);
    for valid in &models[5..] {
        assert_eq!(select(&models, "", valid), Some(valid.as_str()));
        assert_eq!(select(&models, valid, "future/other"), Some(valid.as_str()));
    }
}
