use super::*;
use crate::council::{decline_probe, open, remote, sign_out, store, store_bound};
use crate::remote::test_support::MockPlatform;
use crate::test_support::agent::{get_state_payload, mock_agent, Reply, TestHome};

fn setup(path: &Path) -> Connection {
    let mut db = open(path).unwrap();
    store(
        &mut db,
        &json!({"op":"enable","enabled":true,"requestId":"on","nowMs":now()}),
        true,
    )
    .unwrap();
    db.execute_batch(r#"UPDATE council_discovery SET generation='scan',state='ready',counters='{"minNewSessions":3}';"#).unwrap();
    db
}

fn suggest(db: &Connection, position: usize, name: &str, ids: &[String]) {
    let position = position as i64;
    db.execute(
        "INSERT INTO council_suggestions VALUES(?,?,?)",
        rusqlite::params![
            position,
            name,
            json!(ids.iter().map(|id| (id, "history")).collect::<Vec<_>>()).to_string()
        ],
    )
    .unwrap();
    for id in ids {
        db.execute(
            "INSERT INTO council_suggestion_members VALUES(?,?)",
            rusqlite::params![id, position],
        )
        .unwrap();
    }
}

fn group(db: &Connection, name: &str, rows: &[Value]) -> Value {
    let mut rows = rows.to_vec();
    binding::project(db, &mut rows).unwrap();
    let sessions: Vec<_> = rows
        .iter()
        .map(|s| json!({"id":s["id"],"stamp":s["submitStamp"]}))
        .collect();
    json!({"name":name,"sessions":sessions})
}

fn request_for(groups: &[Value]) -> Value {
    json!({"op":"addSuggestedProjects","generation":"scan","groups":groups,"requestId":"bulk","nowMs":now()})
}

fn fixture(db: &Connection) -> Vec<Value> {
    let ids: Vec<_> = (0..10).map(|i| format!("s{i}")).collect();
    suggest(db, 0, "Maple", &ids[..3]);
    suggest(db, 1, "Maple", &ids[3..6]);
    suggest(db, 2, "Elm", &ids[6..9]);
    suggest(db, 3, "Oak", &ids[9..]);
    ids.iter()
        .map(|id| json!({"id":id,"status":"completed","submitStamp":"raw"}))
        .collect()
}

fn oak(db: &mut Connection) -> Value {
    let project = json!({"op":"saveProject","requestId":"oak","name":"Oak",
        "description":"","goal":"","brief":"","paused":false,"nowMs":now()});
    store(db, &project, true).unwrap()
}

#[test]
fn multiple_creates_and_append_commit_under_one_replayable_receipt_or_not_at_all() {
    let mut db = setup(Path::new(":memory:"));
    let rows = fixture(&db);
    let existing = oak(&mut db);
    let mut append = group(&db, "Oak", &rows[9..]);
    append["projectId"] = existing["entryId"].clone();
    append["projectRevision"] = json!(1);
    let mut req = request_for(&[
        group(&db, "Renamed", &rows[1..5]),
        group(&db, "Elm", &rows[6..9]),
        append,
    ]);
    let before = ledger::snapshot(&db).unwrap();
    let mut stale = rows.clone();
    stale[9]["submitStamp"] = json!("changed");
    assert_eq!(
        store_bound(&mut db, &req, false, None, &stale).unwrap_err(),
        "COUNCIL_STALE"
    );
    stale[9] = rows[9].clone();
    stale[9]["question"] = json!({"id":"pending"});
    assert_eq!(
        store_bound(&mut db, &req, false, None, &stale).unwrap_err(),
        "COUNCIL_STALE"
    );
    // A pre-upgrade review can include a child with a still-valid stamp.
    stale[9] = rows[9].clone();
    stale[9]["_orbitParent"] = json!("parent");
    assert_eq!(
        store_bound(&mut db, &req, false, None, &stale).unwrap_err(),
        "COUNCIL_STALE"
    );
    req["groups"][2]["projectRevision"] = json!(2);
    assert_eq!(
        store_bound(&mut db, &req, false, None, &rows).unwrap_err(),
        CONFLICT
    );
    assert_eq!(ledger::snapshot(&db).unwrap(), before);
    assert!(ledger::lookup(&db, "bulk").unwrap().is_none());
    req["groups"][2]["projectRevision"] = json!(1);
    let saved = store_bound(&mut db, &req, false, None, &rows).unwrap();
    assert_eq!(saved, json!({"requestId":"bulk","status":"saved"}));
    assert_eq!(store(&mut db, &req, false).unwrap(), saved);
    assert_eq!(decline_probe(&mut db, &req).unwrap(), saved);
    req["groups"][0]["name"] = json!("Other");
    assert_eq!(store(&mut db, &req, false).unwrap_err(), CONFLICT);
    let after = ledger::snapshot(&db).unwrap();
    assert_eq!(items(&after, "receipts").unwrap().len(), 3);
    let projects = items(&after, "projects").unwrap();
    assert_eq!(projects.len(), 3);
    for (name, members) in [
        ("Renamed", json!(["s1", "s2", "s3", "s4"])),
        ("Elm", json!(["s6", "s7", "s8"])),
        ("Oak", json!(["s9"])),
    ] {
        let p = projects.iter().find(|p| p["name"] == name).unwrap();
        assert_eq!(p["sessionIds"], members);
    }
}

#[test]
fn reject_split_mixed_padded_duplicate_or_unversioned_groups() {
    let mut db = setup(Path::new(":memory:"));
    let rows = fixture(&db);
    let maple = group(&db, "First", &rows[..3]);
    let mut missing = request_for(std::slice::from_ref(&maple));
    missing.as_object_mut().unwrap().remove("generation");
    let mut wrong = missing.clone();
    wrong["generation"] = json!("previous");
    let mut padded = maple.clone();
    let mut unplanned = rows.clone();
    unplanned.push(json!({"id":"unplanned","status":"idle","submitStamp":"raw"}));
    padded["sessions"][2] = group(&db, "First", &unplanned[10..])["sessions"][0].clone();
    let mut nested = maple.clone();
    nested["generation"] = json!("scan");
    for req in [
        missing,
        wrong,
        request_for(&[]),
        request_for(&[nested]),
        request_for(&[padded]),
        request_for(&[group(&db, "Tiny", &rows[..2])]),
        request_for(&[group(&db, "Mixed", &rows[4..7])]),
        request_for(&[maple.clone(), group(&db, "Second", &rows[3..6])]),
        request_for(&[maple.clone(), group(&db, "Second", &rows[2..5])]),
        request_for(&[maple, group(&db, " first ", &rows[6..9])]),
    ] {
        assert!(
            store_bound(&mut db, &req, false, None, &unplanned).is_err(),
            "{req}"
        );
        assert!(ledger::lookup(&db, "bulk").unwrap().is_none());
        assert_eq!(ledger::membership(&db).unwrap()["projects"], json!([]));
    }
}

#[tokio::test]
async fn targeted_file_only_append_rechecks_permission_and_cannot_change_destination() {
    let _home = TestHome::new("council-bulk-file");
    let mock = mock_agent();
    let mut db = setup(Path::new(":memory:"));
    let existing = oak(&mut db);
    let id = field(&existing, "entryId").unwrap();
    db.execute("INSERT INTO council_find VALUES('scan',?,1)", [id])
        .unwrap();
    let ids = ["s".to_owned()];
    suggest(&db, 0, "Oak", &ids);
    mock.default_data("list_sessions", json!({"sessions":[{"id":"s","cwd":".","model":"future/test","queryCount":1,"isStreaming":false,"updatedAtMs":1}]}));
    mock.default_data("get_session_presence", json!({"databaseId":"test-agent-database","restoreGeneration":"test-generation","sessions":[{"sessionId":"s","status":"present","revision":7}]}));
    mock.default_data(
        "get_session_entries",
        json!({"entries":[],"total":0,"nextOffset":0,"hasMore":false}),
    );
    let mut state = get_state_payload("s", false);
    state["permissionLevel"] = json!("all");
    mock.default_data("get_state", state.clone());
    let (_, stamp, _, _) = gateway::history::verify("s").await.unwrap().unwrap();
    assert!(stamp.as_deref().unwrap().starts_with("file_"));
    let mut append = group(&db, "Oak", &[json!({"id":"s","submitStamp":stamp})]);
    let bypass = request_for(std::slice::from_ref(&append));
    append["projectId"] = json!(id);
    append["projectRevision"] = json!(1);
    let req = request_for(&[append]);
    let selected = selection(&req).unwrap();
    state["permissionLevel"] = json!("workspace");
    state["sandboxTier"] = json!("manual");
    mock.push_data("get_state", state);
    let stale = probe(&ids, Some(&selected)).await.unwrap();
    assert_eq!(
        store_bound(&mut db, &req, false, None, &stale).unwrap_err(),
        "COUNCIL_STALE"
    );
    let fresh = probe(&ids, Some(&selected)).await.unwrap();
    assert_eq!(
        store_bound(&mut db, &bypass, false, None, &fresh).unwrap_err(),
        CONFLICT
    );
    assert_eq!(
        store_bound(&mut db, &req, false, None, &fresh).unwrap()["status"],
        "saved"
    );
    assert_eq!(
        ledger::membership(&db).unwrap()["projects"][0]["sessionIds"],
        json!(ids)
    );
    assert!(mock.requests_of("prompt").is_empty());
}

#[tokio::test]
async fn remote_single_group_crosses_three_batches_without_per_session_catalogues() {
    let _home = TestHome::new("council-bulk");
    let mock = mock_agent();
    let server = MockPlatform::start().await;
    crate::auth_store::set_future_login("bulk-test", &format!("{}/api", server.url())).unwrap();
    server.push(
        "/client/v1/account/profile",
        200,
        json!({"user_id":"bulk","email":""}),
    );
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    let db = setup(&who.path);
    mock.default_data("list_sessions", json!({"sessions":[]}));
    mock.default_data(
        "get_session_entries",
        json!({"entries":[],"total":0,"nextOffset":0,"hasMore":false}),
    );
    let ids: Vec<_> = (0..93).map(|i| format!("s{i:03}")).collect();
    for (position, batch) in ids.chunks(32).enumerate() {
        suggest(&db, position, "Maple", batch);
        let sessions: Vec<_> = batch
            .iter()
            .map(|id| json!({"sessionId":id,"status":"present","revision":7}))
            .collect();
        mock.push_data("get_session_presence",json!({"databaseId":"test-agent-database","restoreGeneration":"test-generation","sessions":sessions}));
    }
    let mut rows = Vec::new();
    for id in &ids {
        let mut state = get_state_payload(id, false);
        state["permissionLevel"] = json!("workspace");
        state["sandboxTier"] = json!("manual");
        mock.push_state_for_session(id, Reply::Data(state.to_string()));
        let stamp = future_agent::rpc::council::revision(
            "test-agent-database",
            "test-generation",
            7,
            &serde_json::from_value(state).unwrap(),
            None,
        )
        .unwrap();
        rows.push(json!({"id":id,"submitStamp":stamp}));
    }
    let summaries: Vec<_> = ids.iter().map(|id|json!({"id":id,"cwd":".","model":"future/test","queryCount":1,"isStreaming":false,"updatedAtMs":1})).collect();
    for _ in 0..2 {
        mock.push_data("list_sessions", json!({"sessions":summaries}));
    }
    let mut req = request_for(&[group(&db, "New name", &rows)]);
    req["scopeId"] = json!(who.scope);
    req.as_object_mut().unwrap().remove("nowMs");
    let saved = remote(req.clone()).await.unwrap();
    assert_eq!(saved["addSuggestedProjects"], true);
    assert_eq!(
        saved["receipt"],
        json!({"requestId":"bulk","status":"saved"})
    );
    assert_eq!(saved["projects"][0]["sessionIds"], json!(ids));
    assert_eq!(mock.requests_of("get_state").len(), 93);
    assert!(mock.requests_of("list_sessions").len() <= 3);
    assert_eq!(remote(req).await.unwrap()["receipt"], saved["receipt"]);
    assert_eq!(mock.requests_of("get_state").len(), 93);
    sign_out().await;
}

#[test]
fn only_the_stored_workspace_exception_can_confirm_a_singleton() {
    let mut db = setup(Path::new(":memory:"));
    let rows = fixture(&db);
    let req = request_for(&[group(&db, "Orchard", &rows[9..])]);
    assert!(store_bound(&mut db, &req, false, None, &rows).is_err());
    db.execute("INSERT INTO council_small_workspace VALUES('s9')", [])
        .unwrap();
    for rejected in [
        group(&db, "其他", &rows[9..]),
        group(&db, "Orchard", &rows[..1]),
    ] {
        assert!(store_bound(&mut db, &request_for(&[rejected]), false, None, &rows).is_err());
    }
    store_bound(&mut db, &req, false, None, &rows).unwrap();
    assert_eq!(
        ledger::snapshot(&db).unwrap()["projects"][0]["sessionIds"],
        json!(["s9"])
    );
}
