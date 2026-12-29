use super::*;
fn fixture() -> Connection {
    let db = open(Path::new(":memory:")).unwrap();
    db.execute_batch("UPDATE council_settings SET enabled=1;
 INSERT INTO council_projects VALUES('p',1,'P','','','','delegate',0);
 INSERT INTO council_memberships VALUES('s','p');
 INSERT INTO council_receipts(request_id,operation,session_id,run_id,entry_id,status) VALUES('first','submit','s','r','w','accepted');
 INSERT INTO council_entries(id,kind,project_id,session_id,request_id,run_id,title,body,acceptance,status,updated_at_ms)
 VALUES('w','work','p','s','first','r','Title','Task','Original criteria','accepted',1);
 INSERT INTO council_handoffs VALUES('w','plan',1);
 INSERT INTO council_turn_limits VALUES('first','plan',1);").unwrap();
    db
}
fn input(action: &str, v: i64) -> Value {
    json!({"op":"controlWork","action":action,"id":"w","revision":1,"version":v,"requestId":format!("{action}-{v}"),"sessionId":"s","projectId":"p","runId":"r","text":"Add a chart"})
}
fn change(db: &mut Connection, action: &str, v: i64) -> Result<(Value, bool)> {
    mutate(db, |tx| apply(tx, &input(action, v), Some("env")))
}
fn view(db: &Connection) -> Value {
    let mut v = json!({"entries":[{"kind":"work","id":"w","sessionId":"s","runId":"r","projectId":"p"}],"sessions":[{"id":"s","status":"running","runId":"r"}]});
    project(db, &mut v).unwrap();
    v["entries"][0]["control"].take()
}
fn terminal() -> gateway::WorkProbe {
    gateway::WorkProbe {
        active: false,
        ended: true,
        environment: "env".into(),
        stamp: Some("original".into()),
    }
}
fn job(db: &mut Connection) -> Job {
    mutate(db, |tx| due(tx, now())).unwrap().pop().unwrap()
}
#[test]
fn a_missing_turn_rolls_back_queueing_and_a_later_deletion_does_not_recreate_it() {
    let mut db = fixture();
    let req = input("supplement", 1);
    let queue = |db: &mut Connection| mutate(db, |tx| supplement(tx, &req, "env", "chat:origin"));
    assert!(queue(&mut db).is_err());
    assert!(view(&db)["pending"].is_null());
    assert!(ledger::lookup(&db, "supplement-1").unwrap().is_none());
    db.execute_batch(
        "INSERT INTO council_chat_messages(id,role,body,created_ms,project_id,revision,state)
        VALUES('chat:origin','user','Add a chart',1,'p',1,'pending');",
    )
    .unwrap();
    queue(&mut db).unwrap();
    assert!(queue(&mut db).is_err());
    db.execute(
        "DELETE FROM council_chat_messages WHERE id='chat:origin'",
        [],
    )
    .unwrap();
    let j = job(&mut db);
    mutate(&mut db, |tx| {
        let submitted = prepare(tx, &j, &terminal())?.unwrap();
        ledger::reserve(tx, &submitted)?;
        link(tx, "w", &j.key)?;
        authorize(tx, "w", &j.key)
    })
    .unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM council_chat_delegations", [], |r| r
            .get::<_, i64>(
            0
        ))
        .unwrap(),
        0
    );
}

#[test]
fn old_handoff_controls_are_versioned_and_pausing_never_resends() {
    let mut db = fixture();
    db.execute("DELETE FROM council_memberships", []).unwrap();
    assert!(view(&db).is_null());
    db.execute("INSERT INTO council_memberships VALUES('s','p')", [])
        .unwrap();
    assert_eq!(permit(&db, "w").unwrap(), Some(true));
    assert!(view(&db)["active"] == true);
    for action in ["resume", "cancelPending", "bogus"] {
        assert!(change(&mut db, action, 1).is_err());
    }
    change(&mut db, "decisions", 1).unwrap();
    assert_eq!(permit(&db, "w").unwrap(), Some(false));
    assert!(change(&mut db, "lead", 1).is_err());
    change(&mut db, "supplement", 2).unwrap();
    assert_eq!(permit(&db, "w").unwrap(), None);
    assert!(change(&mut db, "redirect", 3).is_err());
    let j = job(&mut db);
    let mut live = terminal();
    live.active = true;
    live.ended = false;
    live.stamp = None;
    assert!(mutate(&mut db, |tx| prepare(tx, &j, &live))
        .unwrap()
        .is_none());
    let req = mutate(&mut db, |tx| prepare(tx, &j, &terminal()))
        .unwrap()
        .unwrap();
    assert_eq!(req["accept"], "Original criteria");
    assert_eq!(req["intent"], "explore");
    assert_eq!(req["involvement"], "decisions");
    assert_eq!(
        binding::submit_stamp(&db, &req).unwrap().unwrap(),
        "original"
    );
    change(&mut db, "pause", 3).unwrap();
    assert_eq!(view(&db)["pending"]["state"], "blocked");
    change(&mut db, "resume", 5).unwrap();
    assert!(mutate(&mut db, |tx| authorize(tx, "w", &j.key)).is_err());
    assert!(mutate(&mut db, |tx| prepare(tx, &j, &terminal()))
        .unwrap()
        .is_none());
    change(&mut db, "cancelPending", 6).unwrap();
    assert!(view(&db)["pending"].is_null());
    assert!(mutate(&mut db, |tx| register(
        tx,
        "w",
        &json!({"involvement":"bogus"})
    ))
    .is_err());
}
#[test]
fn stop_ack_does_not_prove_end_and_redirect_needs_both() {
    for acknowledged in [false, true] {
        let mut db = fixture();
        let (receipt, stop) = change(&mut db, "redirect", 1).unwrap();
        assert!(stop);
        assert_eq!(change(&mut db, "redirect", 1).unwrap(), (receipt, false));
        assert!(change(&mut db, "stop", 2).is_err());
        assert!(mutate(&mut db, |tx| due(tx, now())).unwrap().is_empty());
        mutate(&mut db, |tx| acknowledge(tx, "w", acknowledged)).unwrap();
        let c = view(&db);
        if acknowledged {
            assert_eq!(c["stop"], "requested");
            let j = job(&mut db);
            let mut probe = terminal();
            probe.stamp = None;
            assert!(mutate(&mut db, |tx| prepare(tx, &j, &probe))
                .unwrap()
                .is_none());
        } else {
            assert_eq!(c["stop"], "unknown");
        }
        assert_eq!(view(&db)["pending"]["state"], "blocked");
        db.execute_batch(
            "INSERT INTO council_run_checks(work,run,checked_ms,done) VALUES('w','r',5,1)",
        )
        .unwrap();
        assert_eq!(view(&db)["stop"], "ended");
        assert_eq!(view(&db)["active"], false);
    }
    let mut db = fixture();
    assert!(change(&mut db, "stop", 1).unwrap().1);
    assert_eq!(view(&db)["paused"], true);
}
#[test]
fn revoked_note_is_not_reactivated_by_restoring_the_original_settings() {
    for sql in ["UPDATE council_projects SET revision=2", "UPDATE council_settings SET enabled=0; UPDATE council_settings SET enabled=1", "UPDATE council_projects SET paused=1;UPDATE council_projects SET paused=0", "DELETE FROM council_memberships; INSERT INTO council_memberships VALUES('s','p')", "UPDATE council_notes SET at_ms=1", "UPDATE council_memberships SET project_id='p'", "UPDATE council_memory_projects SET revision=revision+1; INSERT OR IGNORE INTO council_memory_projects(project_id,revision) VALUES('p',1)"]{
 let mut db=fixture();change(&mut db,"supplement",1).unwrap();db.execute_batch(sql).unwrap();
 assert!(mutate(&mut db,|tx|due(tx,now())).unwrap().is_empty(),"{sql}");
 assert_eq!(view(&db)["pending"]["state"],"blocked","{sql}");
 }
    let mut db = fixture();
    change(&mut db, "supplement", 1).unwrap();
    let j = job(&mut db);
    let mut p = terminal();
    p.environment = "changed".into();
    assert!(mutate(&mut db, |tx| prepare(tx, &j, &p)).unwrap().is_none());
    assert_eq!(view(&db)["pending"]["state"], "blocked");
}
#[test]
fn only_reconcile_after_final_claim_and_never_cancel_an_uncertain_send() {
    for status in ["rejected", "unknown", "pending"] {
        let mut db = fixture();
        change(&mut db, "supplement", 1).unwrap();
        let j = job(&mut db);
        mutate(&mut db, |tx| {
            let submitted = prepare(tx, &j, &terminal())?.unwrap();
            ledger::reserve(tx, &submitted)?;
            authorize(tx, "w", &j.key)?;
            assert!(prepare(tx, &j, &terminal())?.is_none());
            ledger::settle(tx, &json!({"requestId":j.key,"status":status}))?;
            reconcile(tx, "w", &j.key, now())?;
            assert!(due(tx, now() + 130000)?.is_empty());
            Ok(())
        })
        .unwrap();
        if status == "rejected" {
            assert_eq!(view(&db)["pending"]["state"], "blocked");
            continue;
        }
        assert_eq!(view(&db)["pending"]["state"], "unknown");
        assert!(change(&mut db, "cancelPending", 4).is_err());
        mutate(&mut db, |tx| {
            ledger::settle(
                tx,
                &json!({"requestId":j.key,"status":"accepted","runId":"next"}),
            )?;
            reconcile(tx, "w", &j.key, now())?;
            reconcile(tx, "w", &j.key, now())
        })
        .unwrap();
        let c = view(&db);
        assert!(c["pending"].is_null());
        assert_eq!(
            c["events"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| e["kind"] == "forwarded")
                .count(),
            1
        );
    }
}
