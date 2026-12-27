use super::*;

fn setup() -> Connection {
    let db = open(Path::new(":memory:")).unwrap();
    db.execute_batch("UPDATE council_settings SET enabled=1;
        INSERT INTO council_login VALUES(1,'scope',zeroblob(32));
        INSERT INTO council_projects VALUES('p',1,'P','','','','delegate',0),('other',1,'Other','','','','delegate',0);
        INSERT INTO council_memberships VALUES('s','p');
        INSERT INTO council_receipts(request_id,operation,status,session_id,run_id,entry_id) VALUES('k','submit','accepted','s','r','w');
        INSERT INTO council_entries(id,project_id,request_id,session_id,run_id,kind,status,title,body,updated_at_ms,acceptance) VALUES('w','p','k','s','r','work','accepted','t','Compare local options.',1,'Preserve order.');
        INSERT INTO council_turn_limits VALUES('k','plan',0);
        INSERT INTO council_controls(work) VALUES('w');
        UPDATE council_review_policy SET project='p',mode='auto',model='future/test',learn=1;
        INSERT INTO council_review_execute VALUES(1);
        INSERT INTO council_review_enrolled VALUES('w','p','s',1,1);
        INSERT INTO council_review_grants VALUES('w','workspace');").unwrap();
    db.execute("INSERT INTO council_handoffs VALUES('w','plan',?)", [now()])
        .unwrap();
    db
}

fn question(db: &Connection) -> Value {
    let mut rows = [
        json!({"id":"s","runId":"r","question":{"id":"q","mode":"single","title":"How long should the report be?","context":"Only the level of detail changes.","options":[{"id":"short","label":"Short"},{"id":"detailed","label":"Detailed"}]}}),
    ];
    binding::project(db, &mut rows).unwrap();
    rows[0].take()
}

fn preference(db: &mut Connection, id: &str, action: &str) -> Result<Value> {
    mutate(db, |tx| {
        apply(
            tx,
            &json!({"op":"reviewPreference","id":id,"action":action,"projectId":"other","category":"order","nowMs":now(),"requestId":action}),
        )
    })
}

#[test]
fn nonstandard_execution_card_only_yields_an_external_advice_topic_and_local_shadow() {
    let mut db = setup();
    let mut item = question(&db);
    item["question"]["title"] = json!("Should the summary be detailed?");
    let cards = vec![(item.clone(), None)];
    let at = now();
    assert!(mutate(&mut db, |tx| next(tx, "scope", cards.clone(), at))
        .unwrap()
        .is_none());
    db.execute("INSERT INTO council_review_semantic VALUES(1)", [])
        .unwrap();
    let mut unsafe_card = item;
    unsafe_card["question"]["options"][1]["note"] = json!("Also publish the result");
    assert!(mutate(&mut db, |tx| next(
        tx,
        "scope",
        vec![(unsafe_card, None)],
        at
    ))
    .unwrap()
    .is_none());
    db.execute(
        "UPDATE council_entries SET acceptance='Delete the original'",
        [],
    )
    .unwrap();
    assert!(mutate(&mut db, |tx| next(tx, "scope", cards.clone(), at))
        .unwrap()
        .is_none());
    assert_eq!(snapshot(&db, at).unwrap()["reviewPolicy"]["today"], 0);
    db.execute(
        "UPDATE council_entries SET acceptance='Preserve order.'",
        [],
    )
    .unwrap();
    let Some(Action::Assess(job)) =
        mutate(&mut db, |tx| next(tx, "scope", cards.clone(), at)).unwrap()
    else {
        panic!("missing advice")
    };
    assert!(job.advice && !job.allow_queue && job.work.is_none());
    assert_eq!(job.preferences, json!({}));
    assert!(!valid(&db, &job.ticket, "checking", "scope").unwrap());
    db.execute("DELETE FROM council_review_semantic", [])
        .unwrap();
    assert!(valid(&db, &job.ticket, "checking", "scope").is_err());
    db.execute("INSERT INTO council_review_semantic VALUES(1)", [])
        .unwrap();
    let verdict = critic::Verdict {
        selected_id: "short".into(),
        reason: "Easier to scan.".into(),
        topic: Some("length".into()),
        automatic: true,
    };
    // Even a bad internal automatic hint must not escape the advice boundary.
    mutate(&mut db, |tx| {
        finish(tx, "scope", &job, Ok(Some(verdict)), at)
    })
    .unwrap();
    assert!(mutate(&mut db, |tx| next(tx, "scope", cards, at + GRACE))
        .unwrap()
        .is_none());
    let view = snapshot(&db, at).unwrap();
    let review = &view["briefReviews"][0];
    assert_eq!(review["workId"], "w");
    assert_eq!(review["status"], "draft");
    assert_eq!(review["category"], "length");
    assert!(review.get("execute").is_none());
    assert!(review["basis"].as_str().unwrap().contains("You decide"));
    assert_eq!(view["reviewPolicy"]["today"], 1);
    let question = &review["questionId"];
    let req = json!({"sessionId":"s","questionId":question,"requestId":"ans","selectedIds":["detailed"],"text":""});
    mutate(&mut db, |tx| manual(tx, &req, "r", None)).unwrap();
    let pending = snapshot(&db, at).unwrap();
    assert_eq!(pending["reviewPolicy"]["insights"], json!([]));
    assert!(pending["briefReviews"][0].get("shadow").is_none());
    db.execute("INSERT INTO council_receipts(request_id,operation,status,session_id,run_id,entry_id,question_id) VALUES('ans','answer','accepted','s','r2','w2',?)",[question.as_str().unwrap()]).unwrap();
    db.execute_batch("INSERT INTO council_entries(id,project_id,request_id,session_id,run_id,kind,status,title,body,updated_at_ms,acceptance,source_id) VALUES('w2','p','ans','s','r2','work','accepted','t','',2,'','w');
        INSERT INTO council_handoffs VALUES('w2','plan',2);").unwrap();
    mutate(&mut db, |tx| {
        settle(tx, &json!({"status":"accepted","requestId":"ans"}))
    })
    .unwrap();
    let accepted = snapshot(&db, at).unwrap();
    assert_eq!(accepted["briefReviews"][0]["shadow"], "different");
    assert_eq!(accepted["briefReviews"][0]["nextWorkId"], "w2");
    assert_eq!(accepted["reviewPolicy"]["examples"], 0);
    assert_eq!(
        accepted["reviewPolicy"]["insights"],
        json!([{"projectId":"p","category":"length","compared":1,"agreed":0,"repeated":0,"ask":false}])
    );
    preference(&mut db, &job.ticket, "ask").unwrap();
    assert!(insights::asks(&db, "p", "length").unwrap());
    assert!(!insights::asks(&db, "other", "order").unwrap());
    db.execute(
        "UPDATE council_entries SET source_id=NULL WHERE id='w2'",
        [],
    )
    .unwrap();
    assert!(snapshot(&db, at).unwrap()["briefReviews"][0]
        .get("nextWorkId")
        .is_none());
}

#[test]
fn work_controls_can_suppress_or_narrow_review_but_never_grant_a_reply() {
    let mut db = setup();
    let q = question(&db);
    let at = now();
    let cards = vec![(q.clone(), Some("length"))];
    for (mode, paused) in [("lead", false), ("delegate", true), ("decisions", true)] {
        db.execute(
            "UPDATE council_controls SET mode=?,paused=?",
            params![mode, paused],
        )
        .unwrap();
        assert!(mutate(&mut db, |tx| next(tx, "scope", cards.clone(), at))
            .unwrap()
            .is_none());
    }
    assert_eq!(snapshot(&db, at).unwrap()["reviewPolicy"]["today"], 0);
    db.execute("UPDATE council_controls SET mode='decisions',paused=0", [])
        .unwrap();
    let Some(Action::Assess(job)) = mutate(&mut db, |tx| next(tx, "scope", cards, at)).unwrap()
    else {
        panic!("missing suggestion")
    };
    assert!(!job.allow_queue);
    assert!(!valid(&db, &job.ticket, "checking", "scope").unwrap());
    db.execute("UPDATE council_controls SET mode='lead'", [])
        .unwrap();
    assert!(valid(&db, &job.ticket, "checking", "scope").is_err());
    db.execute("UPDATE council_controls SET mode='delegate'", [])
        .unwrap();
    let verdict = critic::Verdict {
        selected_id: "short".into(),
        reason: "Easier to scan.".into(),
        topic: None,
        automatic: true,
    };
    mutate(&mut db, |tx| {
        finish(tx, "scope", &job, Ok(Some(verdict)), at)
    })
    .unwrap();
    assert_eq!(
        snapshot(&db, at).unwrap()["briefReviews"][0]["status"],
        "draft"
    );
    db.execute_batch("UPDATE council_reviews SET state='sending',request='answer'; UPDATE council_controls SET mode='decisions';").unwrap();
    let req = json!({"requestId":"answer","questionId":q["question"]["id"],"selectedIds":["short"],"sessionId":"s"});
    assert_eq!(
        mutate(&mut db, |tx| authorize(
            tx,
            &req,
            "r",
            Some("length"),
            Reply::Execute,
            Some("workspace")
        ))
        .unwrap_err(),
        STALE
    );
}

#[test]
fn repeated_only_counts_additional_comparisons_in_the_same_phase_project_and_topic() {
    let db = setup();
    db.execute_batch("INSERT INTO council_memberships VALUES('other-session','other');")
        .unwrap();
    for (id, phase, topic, project, session) in [
        ("a", "plan", "length", "p", "s"),
        ("b", "plan", "length", "p", "s"),
        ("c", "review", "length", "p", "s"),
        ("d", "plan", "order", "p", "s"),
        ("e", "plan", "length", "other", "other-session"),
    ] {
        db.execute("INSERT INTO council_receipts(request_id,operation,status,session_id,run_id,entry_id) VALUES(?1,'submit','accepted',?2,?1,?1)",params![id,session]).unwrap();
        db.execute("INSERT INTO council_entries(id,project_id,request_id,session_id,run_id,kind,status,title,body,updated_at_ms,acceptance) VALUES(?1,?2,?1,?3,?1,'work','accepted','t','',1,'')",params![id,project,session]).unwrap();
        db.execute(
            "INSERT INTO council_handoffs VALUES(?,?,?)",
            params![id, phase, now()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO council_review_enrolled VALUES(?,?,?,1,1)",
            params![id, project, session],
        )
        .unwrap();
        db.execute("INSERT INTO council_reviews(id,work,question,title,model,state,updated,category) VALUES(?1,?1,?1,'Title','future/test','answered',1,?2)",params![id,topic]).unwrap();
        db.execute(
            "INSERT INTO council_review_shadow VALUES(?,?)",
            params![id, id != "b"],
        )
        .unwrap();
    }
    let rows = insights::summary(&db).unwrap();
    assert_eq!(
        rows[0],
        json!({"projectId":"p","category":"length","compared":3,"agreed":2,"repeated":1,"ask":false})
    );
    assert_eq!(rows[1]["repeated"], 0);
    assert_eq!(rows[2]["repeated"], 0);
    db.execute("UPDATE council_review_policy SET revision=revision+1", [])
        .unwrap();
    assert_eq!(insights::summary(&db).unwrap(), json!([]));
}

#[test]
fn ask_is_a_veto_at_assessment_queue_and_authorization_and_reset_never_resends() {
    for state in ["checking", "queued", "sending", "unknown"] {
        let mut db = setup();
        let q = question(&db);
        let key = q["question"]["id"].as_str().unwrap();
        let at = now();
        db.execute("INSERT INTO council_reviews(id,work,question,title,model,state,updated,category,selected,request) VALUES('t','w',?,'Title','future/test',?,?,'length','short','answer')",params![key,state,at]).unwrap();
        assert_eq!(preference(&mut db, "missing", "ask").unwrap_err(), CONFLICT);
        assert_eq!(preference(&mut db, "t", "allow").unwrap_err(), INVALID);
        preference(&mut db, "t", "ask").unwrap();
        let view = snapshot(&db, at).unwrap();
        let expected = match state {
            "unknown" => "unknown",
            "queued" => "draft",
            _ => "stopped",
        };
        assert_eq!(view["briefReviews"][0]["status"], expected);
        assert_eq!(view["briefReviews"][0]["preference"], "ask");
        assert_eq!(view["reviewPolicy"]["mode"], "execute");
        assert!(!insights::asks(&db, "other", "length").unwrap());
        assert!(!insights::asks(&db, "p", "order").unwrap());
        if state == "sending" {
            let tx = db.transaction().unwrap();
            tx.execute("UPDATE council_reviews SET state='sending'", [])
                .unwrap();
            let req = json!({"requestId":"answer","questionId":key,"selectedIds":["short"],"sessionId":"s"});
            assert_eq!(
                authorize(
                    &tx,
                    &req,
                    "r",
                    Some("length"),
                    Reply::Execute,
                    Some("workspace")
                )
                .unwrap_err(),
                STALE
            );
            tx.rollback().unwrap();
        }
        preference(&mut db, "t", "reset").unwrap();
        assert!(!insights::asks(&db, "p", "length").unwrap());
        assert!(mutate(&mut db, |tx| next(
            tx,
            "scope",
            vec![(q, Some("length"))],
            at + GRACE
        ))
        .unwrap()
        .is_none());
        assert_eq!(
            snapshot(&db, at).unwrap()["briefReviews"][0]["status"],
            expected
        );
    }
}

#[test]
fn rework_of_the_actual_followup_vetoes_only_a_repeat_of_that_decision() {
    let db = setup();
    db.execute_batch("INSERT INTO council_reviews(id,work,question,title,model,state,updated,category,selected,request,automatic)
   VALUES('prev','w','q','Title','future/test','sent',0,'length','short','ans',1);
   INSERT INTO council_receipts(request_id,operation,status,session_id,run_id,entry_id,question_id) VALUES
    ('ans','answer','accepted','s','r2','w2','q'),('start','submit','accepted','s','r3','w3',NULL);
   INSERT INTO council_entries(id,project_id,request_id,session_id,run_id,kind,status,title,body,updated_at_ms,acceptance,source_id,build_id) VALUES
    ('w2','p','ans','s','r2','work','rework','t','',2,'','w','v1'),('w3','p','start','s','r3','work','accepted','t','',3,'',NULL,NULL);
   INSERT INTO council_handoffs VALUES('w2','plan',2),('w3','plan',3);
   INSERT INTO council_review_enrolled VALUES('w3','p','s',1,1);
   INSERT INTO council_reviews(id,work,question,title,model,state,updated,category) VALUES('current','w3','q3','Title','future/test','checking',1,'length');
   INSERT INTO council_outcomes VALUES('w2',1,'rework','v1','Too short',4);").unwrap();
    assert!(consistent(&db, "current", "short").unwrap());
    db.execute(
        "UPDATE council_reviews SET updated=? WHERE id='prev'",
        [now()],
    )
    .unwrap();
    assert!(!consistent(&db, "current", "short").unwrap());
    assert!(consistent(&db, "current", "detailed").unwrap());
    for sql in [
        "UPDATE council_review_policy SET learn=0",
        "UPDATE council_entries SET build_id='v2' WHERE id='w2'",
        "UPDATE council_handoffs SET phase='review' WHERE work='w3'",
        "UPDATE council_reviews SET automatic=0 WHERE id='prev'",
        "UPDATE council_reviews SET category='layout' WHERE id='prev'",
    ] {
        db.execute_batch("SAVEPOINT perturb").unwrap();
        db.execute_batch(sql).unwrap();
        assert!(consistent(&db, "current", "short").unwrap(), "{sql}");
        db.execute_batch("ROLLBACK TO perturb; RELEASE perturb")
            .unwrap();
    }
}
