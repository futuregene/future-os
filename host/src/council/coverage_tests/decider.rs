use super::*;

const URL: &str = "/api/v1/systemone";
fn choose(platform: &MockPlatform, n: usize, index: Option<usize>) {
    let mut distribution = json!({"abstain":u8::from(index.is_none())});
    for i in 0..n {
        distribution[format!("o{i}")] = u8::from(index == Some(i)).into();
    }
    platform.push(
        URL,
        200,
        json!({"answers":{"q0":{"probabilities":distribution}}}),
    );
}
fn calls(platform: &MockPlatform) -> Vec<Value> {
    platform
        .requests()
        .into_iter()
        .filter(|(_, p, _)| p == URL)
        .map(|(_, _, s)| serde_json::from_str(&s).unwrap())
        .collect()
}
fn entries(text: &str) -> Value {
    json!({"total":1,"nextOffset":1,"entries":[{"id":"human","kind":"user","role":"user","createdAtMs":1,"run":{"status":"completed"},"blocks":[{"kind":"text","text":text}]}]})
}
async fn setup() -> (MockPlatform, MockAgentGuard, String, Account, Value) {
    let server = MockPlatform::start().await;
    let status = profile(
        &server,
        "decider-fixture",
        200,
        json!({"user_id":"curator","email":""}),
    )
    .await
    .unwrap();
    let scope = field(&status, "scopeId").unwrap().to_string();
    let mock = mock_agent();
    session(&mock);
    let on = enable(&scope).await;
    assert_eq!(on["decider"]["enabled"], false);
    let saved=send(&scope,json!({"op":"saveProject","requestId":"manual","name":"Atlas","goal":"Publish spring maps","description":"Regional magazines","brief":"private brief","paused":false})).await.unwrap();
    assert!(calls(&server).is_empty());
    let account = account::verified().await.unwrap().unwrap();
    (server, mock, scope, account, saved["projects"][0].clone())
}
async fn allow(scope: &str) {
    assert_eq!(
        send(
            scope,
            json!({"op":"setDecider","requestId":"allow","enabled":true,"revision":1})
        )
        .await
        .unwrap()["decider"]["enabled"],
        true
    );
}
async fn wait(scope: &str) -> Value {
    for _ in 0..150 {
        let view = send(
            scope,
            json!({"op":"discoverProjects","action":"poll","generation":""}),
        )
        .await
        .unwrap();
        if view["discovery"]["state"] != "running" {
            return view["discovery"].clone();
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("scan never completed");
}

#[tokio::test]
async fn deliberate_backfill_is_review_only_until_one_atomic_confirmation() {
    let _home = TestHome::new("decider-backfill");
    let (server, mock, scope, who, p) = setup().await;
    // The name is deliberately absent. The purpose of the manual project is
    // sufficient for a semantic match without exposing its private brief.
    mock.default_data(
        "get_session_entries",
        entries("Check the spring map layouts"),
    );
    allow(&scope).await;
    let request = json!({"op":"discoverProjects","action":"restart","generation":"","projectId":p["id"],"projectRevision":1});
    choose(&server, 1, Some(0));
    send(&scope, request).await.unwrap();
    let result = wait(&scope).await;
    assert_eq!(result["targetId"], p["id"]);
    assert_eq!(result["state"], "ready", "{result}");
    let group = &result["groups"][0];
    assert_eq!(group["projectId"], p["id"]);
    assert_eq!(group["sessions"][0]["id"], "s");
    let requests = calls(&server);
    assert_eq!(requests.len(), 1);
    assert!(requests[0].to_string().contains("Publish spring maps"));
    assert!(!requests[0].to_string().contains("private brief"));
    let mut db = open(&who.path).unwrap();
    mutate(&mut db, |tx| {
        crate::council::discovery::organize::configure(tx, true)
    })
    .unwrap();
    crate::council::discovery::organize::tick(&who)
        .await
        .unwrap();
    assert_eq!(
        ledger::membership(&db).unwrap()["projects"][0]["sessionIds"],
        json!([])
    );
    assert_eq!(calls(&server).len(), 1);
    let join = json!({"op":"createFromSessions","requestId":"reviewed","name":"Atlas","projectId":p["id"],"projectRevision":1,"generation":result["generation"],"sessions":[{"id":"s","stamp":group["sessions"][0]["submitStamp"]}]});
    let mut bad = join.clone();
    bad.as_object_mut().unwrap().remove("projectId");
    bad.as_object_mut().unwrap().remove("projectRevision");
    bad["name"] = "New".into();
    assert_eq!(send(&scope, bad).await.unwrap_err(), CONFLICT);
    for _ in 0..2 {
        let view = send(&scope, join.clone()).await.unwrap();
        assert_eq!(view["projects"][0]["sessionIds"], json!(["s"]));
    }
    assert_eq!(calls(&server).len(), 1);
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn optional_service_abstains_and_a_later_revision_can_join_a_manual_project() {
    let _home = TestHome::new("decider-follow");
    let (server, mock, scope, who, p) = setup().await;
    let mut db = open(&who.path).unwrap();
    allow(&scope).await;
    db.execute_batch(
        "UPDATE council_discovery SET state='ready';UPDATE council_organizer SET enabled=1",
    )
    .unwrap();
    let due = |db: &Connection| {
        db.execute("UPDATE council_organizer SET started=0", [])
            .unwrap();
    };
    let presence = |rev| json!({"databaseId":"test-agent-database","restoreGeneration":"test-generation","sessions":[{"sessionId":"s","status":"present","revision":rev}]});
    mock.default_data("get_session_entries", entries("Compare papers"));
    choose(&server, 1, None);
    crate::council::discovery::organize::tick(&who)
        .await
        .unwrap();
    due(&db);
    crate::council::discovery::organize::tick(&who)
        .await
        .unwrap();
    assert_eq!(calls(&server).len(), 1);
    assert_eq!(
        ledger::membership(&db).unwrap()["projects"][0]["sessionIds"],
        json!([])
    );
    mock.default_data("get_session_presence", presence(8));
    let page = entries("Prepare spring map proofs");
    mock.default_data("get_session_entries", page.clone());
    due(&db);
    server.push(URL, 500, json!({}));
    assert!(crate::council::discovery::organize::tick(&who)
        .await
        .is_err());
    assert_eq!(
        ledger::membership(&db).unwrap()["projects"][0]["sessionIds"],
        json!([])
    );
    let fresh = || {
        mock.push_data("get_session_entries", page.clone());
        mock.push_data(
            "get_session_entries",
            json!({"entries":[],"total":1,"nextOffset":1}),
        );
        mock.push_data("get_session_entries", page.clone());
    };
    fresh();
    due(&db);
    choose(&server, 1, Some(0));
    crate::council::discovery::organize::tick(&who)
        .await
        .unwrap();
    assert_eq!(
        ledger::membership(&db).unwrap()["projects"][0]["sessionIds"],
        json!(["s"])
    );
    mutate(&mut db,|tx|workstreams::apply(tx,&json!({"op":"workstream","action":"create","requestId":"test","name":"Print","revision":1,"projectId":p["id"]}))).unwrap();
    fresh();
    due(&db);
    mock.default_data("get_session_presence", presence(9));
    choose(&server, 1, Some(0));
    crate::council::discovery::organize::tick(&who)
        .await
        .unwrap();
    let mut view = ledger::membership(&db).unwrap();
    workstreams::enrich(&db, &mut view).unwrap();
    assert_eq!(
        view["projects"][0]["workstreams"][0]["sessionIds"],
        json!(["s"])
    );
    assert_eq!(calls(&server).len(), 4);
    sign_out().await;
}

#[tokio::test]
async fn advisor_never_dispatches_and_an_outage_keeps_local_routing() {
    let _home = TestHome::new("decider-route");
    let (server, mock, scope, _who, p) = setup().await;
    let req = json!({"op":"suggest","text":"Please check map proofs","phase":"review","intent":"delegate"});
    let before = send(&scope, req.clone()).await.unwrap();
    assert_eq!(before["suggestion"]["reason"], "none");
    assert!(calls(&server).is_empty());
    allow(&scope).await;
    choose(&server, 1, Some(0));
    let after = send(&scope, req.clone()).await.unwrap();
    assert_eq!(after["suggestion"]["projectId"], p["id"]);
    assert_eq!(after["suggestion"]["decider"], true);
    server.push(URL, 500, json!({}));
    assert_eq!(
        send(&scope, req).await.unwrap()["suggestion"],
        before["suggestion"]
    );
    assert!(mock.requests_of("new_session").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn offline_search_survives_a_memory_record_and_wont_offer_an_ambiguous_destination() {
    let _home = TestHome::new("council-find-local");
    let (server, mock, scope, who, p) = setup().await;
    let db = open(&who.path).unwrap();
    db.execute(
        "INSERT INTO council_memory_projects VALUES(?,1,0)",
        [p["id"].as_str().unwrap()],
    )
    .unwrap();
    mock.default_data("get_session_entries", entries("Atlas spring proofs"));
    send(&scope,json!({"op":"discoverProjects","action":"restart","generation":"","projectId":p["id"],"projectRevision":1})).await.unwrap();
    let results = wait(&scope).await;
    assert_eq!(results["groups"][0]["projectId"], p["id"]);
    db.execute_batch(
        "INSERT INTO council_projects VALUES('twin',1,'Atlas','','','','decisions',0)",
    )
    .unwrap();
    let stale = wait(&scope).await;
    assert_eq!(stale["stale"], 1);
    assert_eq!(stale["groups"], json!([]));
    assert!(calls(&server).is_empty());
    sign_out().await;
}

#[tokio::test]
async fn discovery_uses_the_work_computers_default_once_after_confirmation() {
    let _home = TestHome::new("flash-discovery");
    let (server, mock, scope, who, p) = setup().await;
    mock.default_data("get_session_entries", entries("Update the spring maps"));
    let request =
        json!({"op":"discoverProjects","action":"start","generation":"","discoveryRevision":2});
    assert_eq!(send(&scope, request.clone()).await.unwrap_err(), CONFLICT);
    allow(&scope).await;
    for bad in [
        json!({"action":"poll"}),
        json!({"action":"skip"}),
        json!({"page":1}),
        json!({"discoveryRevision":null}),
        json!({"flashRevision":2}),
        json!({"action":"restart","projectId":p["id"],"projectRevision":1}),
    ] {
        let mut invalid = request.clone();
        invalid
            .as_object_mut()
            .unwrap()
            .extend(bad.as_object().unwrap().clone());
        assert!(send(&scope, invalid).await.is_err());
    }
    let endpoint = "/api/v1/chat/completions";
    let answer = json!({"projects":[["Atlas","maps"]],"by_id":{"1":1}});
    server.push(endpoint,200,json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":answer.to_string()}}]}));
    send(&scope, request.clone()).await.unwrap();
    let result = wait(&scope).await;
    assert_eq!(result["method"], "defaultModel", "{result}");
    assert_eq!(result["groups"][0]["projectId"], p["id"]);
    assert_eq!(result["groups"][0]["sessions"][0]["id"], "s");
    send(&scope, request).await.unwrap();
    assert_eq!(wait(&scope).await["generation"], result["generation"]);
    // An explicit rescan is a new generation, unlike replay of the same
    // request. Do read history again, but don't buy a second classification.
    let reads = mock.requests_of("get_session_entries").len();
    send(&scope, json!({"op":"discoverProjects","action":"restart","generation":result["generation"],"discoveryRevision":2})).await.unwrap();
    let repeated = wait(&scope).await;
    assert_eq!(repeated["method"], "reused", "{repeated}");
    assert_ne!(repeated["generation"], result["generation"]);
    assert_eq!(repeated["groups"][0]["generation"], repeated["generation"]);
    assert_eq!(
        repeated["groups"][0]["sessions"],
        result["groups"][0]["sessions"]
    );
    assert_eq!(repeated["groups"][0]["projectId"], p["id"]);
    assert!(mock.requests_of("get_session_entries").len() > reads);
    assert!(calls(&server).is_empty());
    let posts: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|(_, path, _)| path == endpoint)
        .collect();
    assert_eq!(posts.len(), 1);
    let body: Value = serde_json::from_str(&posts[0].2).unwrap();
    assert_eq!(body["model"], "test", "Agent default is future/test");
    assert!(!posts[0].2.contains("private brief"));
    assert!(mock.requests_of("prompt").is_empty());
    assert_eq!(
        ledger::membership(&open(&who.path).unwrap()).unwrap()["projects"][0]["sessionIds"],
        json!([])
    );
    sign_out().await;
}

#[tokio::test]
async fn unavailable_classifier_preserves_new_review_candidates_not_automatic_writes() {
    let _home = TestHome::new("council-discovery-offline");
    let (server, mock, scope, who, p) = setup().await;
    let db = open(&who.path).unwrap();
    mock.default_data(
        "get_session_entries",
        entries("Project MeadowLark: prepare the spring exhibition."),
    );
    allow(&scope).await;
    server.push(URL, 503, json!({}));
    send(
        &scope,
        json!({"op":"discoverProjects","action":"restart","generation":""}),
    )
    .await
    .unwrap();
    let d = wait(&scope).await;
    assert_eq!(d["state"], "ready");
    assert_eq!(d["groups"][0]["name"], "MeadowLark");
    assert_eq!(calls(&server).len(), 1);
    server.push(URL, 503, json!({}));
    send(&scope,json!({"op":"discoverProjects","action":"restart","generation":d["generation"],"projectId":p["id"],"projectRevision":1})).await.unwrap();
    assert_eq!(wait(&scope).await["state"], "error");
    assert_eq!(calls(&server).len(), 2);
    assert_eq!(
        ledger::membership(&db).unwrap()["projects"][0]["sessionIds"],
        json!([])
    );
    sign_out().await;
}

#[tokio::test]
async fn empty_catalog_uses_local_seed_and_new_work_is_only_proposed_in_review() {
    let _home = TestHome::new("decider-seed");
    let (server, mock, scope, who, _p) = setup().await;
    let db = open(&who.path).unwrap();
    db.execute("DELETE FROM council_projects", []).unwrap();
    mock.default_data(
        "get_session_entries",
        entries("Project MeadowLark: prepare the spring exhibition."),
    );
    allow(&scope).await;
    // No blind assignment: a weak semantic vote can still yield a new local
    // suggestion for the user to review, without changing membership.
    choose(&server, 1, None);
    send(
        &scope,
        json!({"op":"discoverProjects","action":"restart","generation":""}),
    )
    .await
    .unwrap();
    let results = wait(&scope).await;
    assert_eq!(results["state"], "ready", "{results}");
    assert_eq!(calls(&server).len(), 1);
    assert_eq!(results["groups"][0]["name"], "MeadowLark");
    assert_eq!(ledger::membership(&db).unwrap()["projects"], json!([]));
    db.execute_batch("UPDATE council_organizer SET enabled=1")
        .unwrap();
    crate::council::discovery::organize::tick(&who)
        .await
        .unwrap();
    assert_eq!(ledger::membership(&db).unwrap()["projects"], json!([]));
    assert_eq!(calls(&server).len(), 1);
    db.execute_batch("DELETE FROM council_suggestions;UPDATE council_discovery SET generation='later',state='ready',counters='{}';UPDATE council_organizer SET started=0").unwrap();
    let page = entries("Project MeadowLark: prepare the spring exhibition.");
    mock.push_data("get_session_entries", page.clone());
    mock.push_data(
        "get_session_entries",
        json!({"entries":[],"total":1,"nextOffset":1}),
    );
    mock.push_data("get_session_entries", page);
    crate::council::discovery::organize::tick(&who)
        .await
        .unwrap();
    assert_eq!(
        ledger::membership(&db).unwrap()["projects"][0]["name"],
        "MeadowLark"
    );
    sign_out().await;
}

#[tokio::test]
async fn desktop_intake_distinguishes_a_new_project_from_abstention_and_never_upgrades_a_grant() {
    let _home = TestHome::new("council-intake");
    let (server, mock, scope, _who, p) = setup().await;
    let mut req = json!({"op":"suggest","scopeId":scope,"automatic":true,"intake":"rules","phase":"implement","intent":"delegate","text":"Compare the Atlas covers"});
    let local = request(req.clone(), true).await.unwrap();
    assert_eq!(local["suggestion"]["projectId"], p["id"]);
    assert_eq!(local["suggestion"]["intake"], "rules");
    allow(&scope).await;
    assert!(request(req.clone(), true).await.is_err());
    req["intake"] = "decider".into();
    req["deciderRevision"] = 2.into();
    assert!(request(req.clone(), false).await.is_err());
    assert!(calls(&server).is_empty());
    for (existing, new, abstain) in [(1, 0, 0), (0, 1, 0), (0, 0, 1)] {
        server.push(URL,200,json!({"answers":{"q0":{"probabilities":{"o0":0,"o1":1,"o2":0,"abstain":0}},"q1":{"probabilities":{"o0":existing,"o1":new,"abstain":abstain}}}}));
        let reply = request(req.clone(), true).await.unwrap();
        let choice = &reply["suggestion"];
        assert_eq!(
            choice["intent"].as_str(),
            (abstain == 0).then_some("explore")
        );
        assert_eq!(
            choice["projectId"].as_str(),
            (existing == 1).then(|| p["id"].as_str().unwrap())
        );
    }
    let sent = calls(&server);
    assert_eq!(sent.len(), 3);
    assert!(sent
        .iter()
        .all(|body| !body.to_string().contains("private brief")));
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn automatic_intent_is_a_single_bounded_read_not_a_dispatch() {
    let _home = TestHome::new("council-auto-intent");
    let (server, mock, scope, _who, p) = setup().await;
    let mut req = json!({"op":"suggest","automatic":true,"deciderRevision":1,"phase":"implement","intent":"delegate","text":"Just discuss map proofs"});
    assert_eq!(send(&scope, req.clone()).await.unwrap_err(), SCOPE);
    allow(&scope).await;
    assert_eq!(send(&scope, req.clone()).await.unwrap_err(), SCOPE);
    assert!(calls(&server).is_empty());
    req["deciderRevision"] = 2.into();
    server.push(URL,200,json!({"answers":{"q0":{"probabilities":{"o0":0,"o1":1,"o2":0,"abstain":0}},"q1":{"probabilities":{"o0":1,"abstain":0}}}}));
    let reply = send(&scope, req.clone()).await.unwrap();
    assert_eq!(reply["autoIntent"], true);
    assert_eq!(reply["suggestion"]["intent"], "explore");
    assert_eq!(reply["suggestion"]["projectId"], p["id"]);
    let first = calls(&server);
    assert_eq!(first.len(), 1);
    assert!(!first[0].to_string().contains("private brief"));
    assert_eq!(first[0]["questions"].as_object().unwrap().len(), 2);
    req["projectId"] = p["id"].clone();
    for (vote, mode) in [(Some(0), "delegate"), (Some(2), "idea"), (None, "")] {
        choose(&server, 3, vote);
        let next = send(&scope, req.clone()).await.unwrap();
        assert_eq!(
            next["suggestion"]["intent"].as_str().unwrap_or_default(),
            mode
        );
        assert_eq!(next["suggestion"]["projectId"], p["id"]);
    }
    server.push(URL, 500, json!({}));
    assert!(send(&scope, req.clone()).await.unwrap()["suggestion"]["intent"].is_null());
    req["text"] = "继续".into();
    assert!(send(&scope, req.clone()).await.unwrap()["suggestion"]["intent"].is_null());
    req["sessionId"] = "s".into();
    assert_eq!(send(&scope, req).await.unwrap_err(), INVALID);
    assert_eq!(calls(&server).len(), 5);
    assert!(mock.requests_of("new_session").is_empty());
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}
