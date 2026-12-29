use super::*;

fn input(rows: &[Value]) -> Value {
    let sessions: Vec<_> = rows
        .iter()
        .map(|s| json!({"id":s["id"],"stamp":s["submitStamp"]}))
        .collect();
    json!({"op":"createFromSessions","name":"  Étude  ","sessions":sessions,"requestId":"start","nowMs":now()})
}

fn setup() -> Connection {
    let mut db = open(Path::new(":memory:")).unwrap();
    store(
        &mut db,
        &json!({"op":"enable","enabled":true,"requestId":"enable","nowMs":now()}),
        true,
    )
    .unwrap();
    db
}

fn observed(db: &Connection, rows: &[Value]) -> Value {
    let mut projected = rows.to_vec();
    binding::project(db, &mut projected).unwrap();
    input(&projected)
}

#[test]
fn selection_is_bounded_distinct_and_requires_valid_session_keys_and_stamps() {
    let mut db = setup();
    let row = json!({"id":"s","stamp":"stamp"});
    for sessions in [
        Value::Null,
        json!([]),
        json!([row, row]),
        json!(vec![&row; 9]),
        json!([{"id":" s","stamp":"x"}]),
        json!([{"id":"s"}]),
        json!([{"id":"s","stamp":""}]),
        json!([{"id":"x".repeat(257),"stamp":"x"}]),
    ] {
        let mut req = input(&[]);
        req["sessions"] = sessions;
        assert_eq!(store(&mut db, &req, false).unwrap_err(), INVALID);
    }
    let mut req = input(&[json!({"id":"s","submitStamp":"x"})]);
    req["name"] = " ".into();
    assert_eq!(store(&mut db, &req, false).unwrap_err(), INVALID);
    assert!(ledger::lookup(&db, "start").unwrap().is_none());
}

#[test]
fn failed_creation_releases_the_reservation_and_an_unchanged_assignment_is_a_noop() {
    let mut db = setup();
    let rows = [json!({"id":"s","status":"completed","submitStamp":"raw"})];
    let req = observed(&db, &rows);
    let unchanged = json!({"op":"assign","requestId":"same","sessionId":"s",
        "previousProjectId":null,"projectId":null,"nowMs":now()});
    assert_eq!(store(&mut db, &unchanged, true).unwrap()["status"], "saved");
    assert_eq!(observed(&db, &rows)["sessions"], req["sessions"]);
    db.execute_batch(
        "CREATE TEMP TRIGGER stop_creation BEFORE INSERT ON council_projects
        BEGIN SELECT RAISE(ABORT, 'write failed'); END;",
    )
    .unwrap();
    assert_eq!(
        store_bound(&mut db, &req, true, None, &rows).unwrap_err(),
        STORAGE
    );
    assert!(ledger::lookup(&db, "start").unwrap().is_none());
    db.execute_batch("DROP TRIGGER stop_creation").unwrap();
    assert_eq!(
        store_bound(&mut db, &req, true, None, &rows).unwrap()["status"],
        "saved"
    );
}

#[test]
fn stale_last_member_rolls_back_every_write_and_one_receipt_covers_eight_members() {
    let mut db = setup();
    let rows: Vec<_> = (0..8)
        .map(|i| {
            let status = ["idle", "completed", "failed"][i % 3];
            json!({"id":format!("s{i}"),"submitStamp":"raw","status":status})
        })
        .collect();
    let mut req = observed(&db, &rows);
    let mut stale = rows.clone();
    stale[7]["submitStamp"] = "new".into();
    assert_eq!(
        store_bound(&mut db, &req, false, None, &stale).unwrap_err(),
        "COUNCIL_STALE"
    );
    assert_eq!(ledger::snapshot(&db).unwrap()["projects"], json!([]));
    assert!(ledger::lookup(&db, "start").unwrap().is_none());
    assert_eq!(observed(&db, &rows)["sessions"], req["sessions"]);
    let saved = store_bound(&mut db, &req, false, None, &rows).unwrap();
    let snapshot = ledger::snapshot(&db).unwrap();
    let project = &snapshot["projects"][0];
    assert_eq!(project["name"], "Étude");
    assert_eq!(
        project["sessionIds"],
        json!(["s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7"])
    );
    assert_eq!(
        saved,
        json!({"requestId":"start","status":"saved","entryId":project["id"]})
    );
    assert_eq!(snapshot["receipts"].as_array().unwrap().len(), 2);
    assert_eq!(decline_probe(&mut db, &req).unwrap(), saved);
    assert_eq!(store(&mut db, &req, false).unwrap(), saved);
    req["sessions"][0]["stamp"] = "different".into();
    assert_eq!(store(&mut db, &req, false).unwrap_err(), CONFLICT);
    let other = [json!({"id":"other","submitStamp":"raw","status":"idle"})];
    let mut duplicate = observed(&db, &other);
    duplicate["requestId"] = "duplicate".into();
    duplicate["name"] = "ÉTUDE".into();
    assert_eq!(
        store_bound(&mut db, &duplicate, false, None, &other).unwrap_err(),
        CONFLICT
    );
    assert_eq!(ledger::snapshot(&db).unwrap(), snapshot);
}

#[test]
fn fresh_owned_stamp_does_not_allow_takeover_and_returning_to_unassigned_invalidates_old_stamp() {
    let mut db = setup();
    let rows = [json!({"id":"s","status":"idle","submitStamp":"raw"})];
    let old = observed(&db, &rows);
    let pid = store(&mut db,&json!({"op":"saveProject","name":"Original","description":"","goal":"","brief":"","paused":false,"requestId":"original","nowMs":now()}),true).unwrap()["entryId"].clone();
    store(&mut db,&json!({"op":"assign","sessionId":"s","projectId":pid,"previousProjectId":null,"requestId":"assign","nowMs":now()}),true).unwrap();
    let mut takeover = observed(&db, &rows);
    takeover["previousProjectId"] = pid.clone();
    takeover["id"] = pid.clone();
    assert_eq!(
        store_bound(&mut db, &takeover, true, None, &rows).unwrap_err(),
        CONFLICT
    );
    assert_eq!(
        ledger::membership(&db).unwrap()["projects"][0]["sessionIds"],
        json!(["s"])
    );
    store(&mut db,&json!({"op":"saveDuty","requestId":"duty","nowMs":now(),"duty":{"projectId":pid,"sourceId":"s","title":"Check","target":"v1","check":"Orders","freshnessMs":60000,"expiresAtMs":now()+3600000}}),true).unwrap();
    // A damaged restore may have dropped the membership but retained the duty.
    db.execute("DELETE FROM council_memberships", []).unwrap();
    assert_eq!(
        store_bound(&mut db, &old, true, None, &rows).unwrap_err(),
        "COUNCIL_STALE"
    );
    let fresh = observed(&db, &rows);
    assert_eq!(
        store_bound(&mut db, &fresh, true, None, &rows).unwrap_err(),
        "COUNCIL_DUTY_BLOCKED"
    );
    let pending = [json!({"id":"other","status":"idle","submitStamp":"raw"})];
    let request = observed(&db, &pending);
    db.execute("INSERT INTO council_receipts(request_id,operation,session_id,status) VALUES('other','submit','other','pending')", []).unwrap();
    assert_eq!(
        store_bound(&mut db, &request, true, None, &pending).unwrap_err(),
        CONFLICT
    );
    assert!(ledger::lookup(&db, "start").unwrap().is_none());
    assert_eq!(
        ledger::membership(&db).unwrap()["projects"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn probe_rechecks_visibility_activity_and_questions_then_replays_without_admission() {
    let _home = TestHome::new("council-create");
    let mock = mock_agent();
    session(&mock);
    let scope = &login().await;
    let view = enable(scope).await;
    let req = input(items(&view, "sessions").unwrap());
    let mut changed = idle();
    changed["queryCount"] = 99.into();
    mock.push_data("get_state", changed);
    assert_eq!(send(scope, req.clone()).await.unwrap_err(), "COUNCIL_STALE");
    let mut busy = idle();
    busy["isStreaming"] = true.into();
    mock.push_data("get_state", busy);
    assert_eq!(send(scope, req.clone()).await.unwrap_err(), "COUNCIL_STALE");
    let mut hidden = idle();
    hidden["createdBy"] = "task".into();
    mock.push_data("get_state", hidden);
    assert_eq!(
        send(scope, req.clone()).await.unwrap_err(),
        "COUNCIL_NOT_FOUND"
    );
    mock.default_data("get_session_entries",json!({"total":1,"nextOffset":1,"hasMore":false,"entries":[{
        "id":"entry","kind":"assistant","role":"assistant","runId":"r","run":{"status":"completed"},"createdAtMs":123,
        "blocks":[{"kind":"text","text":"```futureos-choice\ntitle: Which search?\noption: a | Index\noption: b | Scan\n```"}]
    }]}));
    assert_eq!(send(scope, req.clone()).await.unwrap_err(), "COUNCIL_STALE");
    session(&mock);
    let mut unavailable = req.clone();
    unavailable["requestId"] = "offline".into();
    mock.push("list_sessions", Reply::Reject("offline".into()));
    let refused = send(scope, unavailable.clone()).await.unwrap();
    assert_eq!(
        refused["receipt"],
        json!({"requestId":"offline","status":"rejected","detail":"COUNCIL_AGENT_UNAVAILABLE"})
    );
    let replay = send(scope, unavailable).await.unwrap();
    assert_eq!(replay["receipt"], refused["receipt"]);
    assert_eq!(replay["projects"], json!([]));
    let saved = send(scope, req.clone()).await.unwrap();
    assert_eq!(saved["receipt"]["status"], "saved");
    assert_eq!(saved["projects"][0]["id"], saved["receipt"]["entryId"]);
    assert_eq!(saved["projects"][0]["sessionIds"], json!(["s"]));
    mock.reject_default("list_sessions", "offline");
    let replay = send(scope, req).await.unwrap();
    assert_eq!(replay["receipt"], saved["receipt"]);
    assert_eq!(replay["projects"], saved["projects"]);
    assert!(mock.requests_of("new_session").is_empty());
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

#[test]
fn a_large_confirmed_topic_is_one_project_with_one_atomic_membership_check() {
    let mut db = setup();
    let rows: Vec<_> = (0..=crate::council::create::MAX_MEMBERS)
        .map(|i| json!({"id":format!("chat{i}"),"status":"completed","submitStamp":"raw"}))
        .collect();
    let too_many = observed(&db, &rows);
    assert_eq!(
        crate::council::create::selection(&too_many).unwrap_err(),
        INVALID
    );
    let rows = &rows[..crate::council::create::MAX_MEMBERS];
    let req = observed(&db, rows);
    let mut changed = rows.to_vec();
    changed.last_mut().unwrap()["submitStamp"] = "later".into();
    assert_eq!(
        store_bound(&mut db, &req, false, None, &changed).unwrap_err(),
        "COUNCIL_STALE"
    );
    assert_eq!(ledger::membership(&db).unwrap()["projects"], json!([]));
    let saved = store_bound(&mut db, &req, false, None, rows).unwrap();
    assert_eq!(store(&mut db, &req, false).unwrap(), saved);
    let projects = ledger::membership(&db).unwrap();
    assert_eq!(projects["projects"].as_array().unwrap().len(), 1);
    assert_eq!(
        projects["projects"][0]["sessionIds"]
            .as_array()
            .unwrap()
            .len(),
        rows.len()
    );
}

#[test]
fn reviewed_batches_can_extend_only_the_confirmed_project_and_epoch() {
    let mut db = setup();
    db.execute_batch("UPDATE council_discovery SET generation='scan',state='ready';
       INSERT INTO council_suggestions VALUES(0,'Étude','[]'),(1,'Another','[]');
       INSERT INTO council_suggested_streams VALUES('a',0,'[\"Print\",\"Cover\"]'),('b',0,'[\"Print\"]'),('c',1,'[]');").unwrap();
    let probe = |id: &str| [json!({"id":id,"status":"completed","submitStamp":"raw"})];
    let mut initial = observed(&db, &probe("a"));
    initial["generation"] = json!("scan");
    let first = store_bound(&mut db, &initial, false, None, &probe("a")).unwrap();
    let id = first["entryId"].as_str().unwrap();
    assert_eq!(workstreams::names(&db, id).unwrap(), ["Print", "Cover"]);
    let revision = ledger::membership(&db).unwrap()["projects"][0]["revision"].clone();
    let mut missing = observed(&db, &probe("b"));
    missing["requestId"] = json!("missing");
    missing["name"] = json!("Other");
    missing["projectId"] = json!(id);
    missing["projectRevision"] = revision.clone();
    missing["generation"] = json!("scan");
    assert_eq!(
        store_bound(&mut db, &missing, false, None, &probe("b")).unwrap_err(),
        CONFLICT
    );
    for (session, epoch, version, expected) in [
        ("b", "old", revision.clone(), "COUNCIL_STALE"),
        ("b", "scan", json!(99), CONFLICT),
        ("c", "scan", revision.clone(), "COUNCIL_STALE"),
        ("b", "scan", revision, "saved"),
    ] {
        let rows = probe(session);
        let mut next = observed(&db, &rows);
        next["requestId"] = json!("append");
        next["projectId"] = json!(id);
        next["projectRevision"] = version;
        next["generation"] = json!(epoch);
        let answer = store_bound(&mut db, &next, false, None, &rows);
        if expected == "saved" {
            assert_eq!(answer.unwrap()["entryId"], id);
        } else {
            assert_eq!(answer.unwrap_err(), expected);
        }
    }
    let projects = ledger::membership(&db).unwrap();
    assert_eq!(projects["projects"].as_array().unwrap().len(), 1);
    assert_eq!(projects["projects"][0]["sessionIds"], json!(["a", "b"]));
}

#[test]
fn initial_review_cannot_create_from_a_tiny_or_mixed_selection() {
    let mut db = setup();
    db.execute_batch(r#"UPDATE council_discovery SET generation='scan',state='ready',counters='{"minNewSessions":3}';
        INSERT INTO council_suggestions VALUES(0,'Atlas','[]'),(1,'Birch','[]');
        INSERT INTO council_suggested_streams VALUES('a',0,'[]'),('b',0,'[]'),('c',0,'[]'),('d',1,'[]');"#).unwrap();
    for (ids, expected) in [
        ("a", INVALID),
        ("ab", INVALID),
        ("abd", "COUNCIL_STALE"),
        ("abc", "saved"),
    ] {
        let rows: Vec<_> = ids
            .chars()
            .map(|id| json!({"id":id.to_string(),"status":"completed","submitStamp":"raw"}))
            .collect();
        let mut req = observed(&db, &rows);
        req["generation"] = "scan".into();
        let outcome = store_bound(&mut db, &req, false, None, &rows);
        if expected == "saved" {
            assert_eq!(outcome.unwrap()["status"], expected);
        } else {
            assert_eq!(outcome.unwrap_err(), expected);
            assert_eq!(ledger::membership(&db).unwrap()["projects"], json!([]));
        }
    }
}
