use super::*;

#[tokio::test]
async fn first_activation_defaults_are_atomic_replayable_and_never_regrant() {
    let _home = TestHome::new("council-first-grant");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    assert_eq!(
        request(json!({"op":"status"}), true).await.unwrap()["automationDefaults"],
        true
    );
    let grant = json!({"op":"enable","enabled":true,"automationDefaults":true,"requestId":"first"});
    for _ in 0..2 {
        let view = send(&scope, grant.clone()).await.unwrap();
        assert_eq!(view["reviewPolicy"]["mode"], "execute");
        assert_eq!(view["reviewPolicy"]["model"], "future/test");
        assert_eq!(view["reviewPolicy"]["global"], true);
        assert_eq!(view["reviewPolicy"]["dailyLimit"], 5);
        assert_eq!(view["reviewPolicy"]["revision"], 2);
        assert_eq!(view["decider"], json!({"enabled":true,"revision":2}));
        assert_eq!(view["autoOrganize"], true);
        assert_eq!(view["organizeLocalOnly"], false);
    }
    let mut late = grant.clone();
    late["requestId"] = "second".into();
    assert_eq!(send(&scope, late.clone()).await.unwrap_err(), CONFLICT);
    send(
        &scope,
        json!({"op":"enable","enabled":false,"requestId":"off"}),
    )
    .await
    .unwrap();
    assert!(request(json!({"op":"status"}), true)
        .await
        .unwrap()
        .get("automationDefaults")
        .is_none());
    assert_eq!(send(&scope, late).await.unwrap_err(), CONFLICT);
    assert_eq!(send(&scope, grant).await.unwrap()["enabled"], false);
    let view = enable(&scope).await;
    assert_eq!(view["reviewPolicy"]["mode"], "off");
    assert_eq!(view["decider"]["enabled"], false);
    assert_eq!(view["autoOrganize"], false);
    sign_out().await;
}

#[tokio::test]
async fn first_start_skips_unavailable_critics_and_respects_local_only_start() {
    let _home = TestHome::new("council-no-critic");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    let catalog = |ids: &[&str]| json!({"models":ids.iter().map(|id|json!({"provider":"future","id":id,"label":"Example","supportsImages":false,"thinkingLevel":"default","contextWindow":1000,"isDefault":false,"recommended":false})).collect::<Vec<_>>(),"defaultModel":"future/test","isScoped":false});
    mock.push_data("list_models", catalog(&["other", "gpt-6.3-astra", "test"]));
    assert_eq!(
        reviewer::pick_default().await.as_deref(),
        Some("future/test")
    );
    mock.default_data(
        "list_models",
        catalog(&["decider", "image-generator", "embedding-a", "cli"]),
    );
    let view=send(&scope,json!({"op":"enable","enabled":true,"requestId":"on","automationDefaults":true,"model":"future/not-listed"})).await.unwrap();
    assert_eq!(view["reviewPolicy"]["mode"], "off");
    assert_eq!(view["decider"]["enabled"], true);
    assert_eq!(view["organizeLocalOnly"], false);
    sign_out().await;
    let mut db = open(Path::new(":memory:")).unwrap();
    let local = json!({"op":"enable","enabled":true,"requestId":"local","nowMs":now()});
    store(&mut db, &local, true).unwrap();
    assert!(crate::council::discovery::organize::local_only(&db).unwrap());
    assert!(consent(&db).unwrap().is_none());
    let late = json!({"op":"enable","enabled":true,"requestId":"late","automationDefaults":true,"nowMs":now()});
    assert_eq!(
        store_with_reviewer(&mut db, &late, false, None, &[], Some("future/test")).unwrap_err(),
        CONFLICT
    );
    assert!(ledger::lookup(&db, "late").unwrap().is_none());
}

#[tokio::test]
async fn filing_history_never_authorizes_a_prompt_and_rechecks_before_commit() {
    let _home = TestHome::new("council-organize-default");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    enable(&scope).await;
    let mut state = idle();
    state["permissionLevel"] = "all".into();
    state["sandboxTier"] = Value::Null;
    mock.default_data("get_state", state.clone());
    mock.default_data("get_session_entries",json!({"total":1,"nextOffset":1,"entries":[{"id":"turn","kind":"user","role":"user","createdAtMs":1,"run":{"status":"completed"},"blocks":[{"kind":"text","text":"Project MeadowLark"}]}]}));
    send(
        &scope,
        json!({"op":"discoverProjects","action":"restart","generation":""}),
    )
    .await
    .unwrap();
    let value = poll(&scope).await;
    let d = &value["discovery"];
    assert_eq!(d["eligible"], 1);
    let stamp = &d["groups"][0]["sessions"][0]["submitStamp"];
    assert!(stamp.as_str().unwrap().starts_with("file_"));
    let who = account::verified().await.unwrap().unwrap();
    let db = open(&who.path).unwrap();
    assert_eq!(
        binding::submit_stamp(
            &db,
            &json!({"op":"submit","sessionId":"s","sessionStamp":stamp})
        )
        .unwrap_err(),
        "COUNCIL_STALE"
    );
    let req = json!({"op":"createFromSessions","generation":d["generation"],"name":"MeadowLark","requestId":"confirm","sessions":[{"id":"s","stamp":stamp}]});
    state["isStreaming"] = true.into();
    mock.default_data("get_state", state.clone());
    assert_eq!(
        send(&scope, req.clone()).await.unwrap_err(),
        "COUNCIL_STALE"
    );
    assert_eq!(ledger::membership(&db).unwrap()["projects"], json!([]));
    state["isStreaming"] = false.into();
    mock.default_data("get_state", state);
    let view = send(&scope, req).await.unwrap();
    assert_eq!(view["projects"][0]["sessionIds"], json!(["s"]));
    assert!(view["sessions"][0].get("submitStamp").is_none());
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn active_user_workspace_forms_a_small_project_and_can_be_filed_while_streaming() {
    let home = TestHome::new("council-discover-active-workspace");
    let mock = mock_agent();
    session(&mock);
    let workspace = crate::test_support::agent::seed_workspace(home.path(), "ferrum");
    crate::test_support::agent::seed_thread(&workspace.id, Some("s"));
    let mut active = idle();
    active["cwd"] = json!(workspace.path);
    active["isStreaming"] = json!(true);
    active["activeRun"] = json!({"runId":"r","epoch":1,"state":"running"});
    mock.default_data("get_state", active);
    mock.default_data(
        "list_sessions",
        json!({"sessions":[{"id":"s","cwd":workspace.path,"model":"future/test",
            "sessionName":"Build ferrum","queryCount":1,"isStreaming":true,"updatedAtMs":123}]}),
    );
    mock.default_data(
        "get_session_entries",
        json!({"entries":[{"id":"turn","kind":"user","role":"user","runId":"r",
            "run":{"status":"running"},"createdAtMs":1,
            "blocks":[{"kind":"text","text":"Project ferrum"}]}],
            "total":1,"nextOffset":1,"hasMore":false}),
    );
    let scope = login().await;
    enable(&scope).await;
    send(
        &scope,
        json!({"op":"discoverProjects","action":"start","generation":""}),
    )
    .await
    .unwrap();
    let result = poll(&scope).await;
    let discovery = &result["discovery"];
    assert_eq!(discovery["state"], "ready", "{discovery}");
    let group = discovery["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["name"] == "ferrum")
        .expect("active workspace project");
    assert_eq!(group["minNewSessions"], 1, "{discovery}");
    let row = &group["sessions"][0];
    assert_eq!(row["id"], "s");
    let stamp = row["assignStamp"]
        .as_str()
        .expect("active assignment stamp");
    let created = send(
        &scope,
        json!({"op":"createFromSessions","requestId":"reviewed","name":"ferrum",
            "generation":discovery["generation"],"sessions":[{"id":"s","stamp":stamp}]}),
    )
    .await
    .unwrap();
    assert_eq!(created["projects"][0]["sessionIds"], json!(["s"]));
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

async fn poll(scope: &str) -> Value {
    for _ in 0..100 {
        let view = send(
            scope,
            json!({"op":"discoverProjects","action":"poll","generation":""}),
        )
        .await
        .unwrap();
        if view["discovery"]["state"] != "running" {
            return view;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("discovery did not reach a terminal state");
}

#[tokio::test]
async fn discovers_from_body_without_a_prompt_then_checks_every_version_again() {
    let _home = TestHome::new("council-discover-body");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    let initial = enable(&scope).await;
    assert_eq!(initial["discovery"]["state"], "new");
    let text =
        "Project MeadowLark. Prepare the spring exhibition. Never forward this full sentence.";
    mock.default_data("get_session_entries",json!({"total":1,"nextOffset":1,"hasMore":false,"entries":[{
        "id":"turn","kind":"user","role":"user","runId":"r","run":{"status":"completed"},"createdAtMs":1,
        "blocks":[{"kind":"text","text":text}]
    }]}));
    let start = json!({"op":"discoverProjects","action":"restart","generation":""});
    let id = send(&scope, start.clone()).await.unwrap()["discovery"]["generation"].clone();
    let result = poll(&scope).await;
    let d = &result["discovery"];
    assert_eq!(d["state"], "ready");
    assert_eq!(d["generation"], id);
    assert_eq!(d["total"], 1);
    assert_eq!(d["processed"], 1);
    assert_eq!(d["messages"], 1);
    assert_eq!(d["count"], 1);
    assert!(
        d["groups"][0]["name"]
            .as_str()
            .unwrap()
            .contains("MeadowLark"),
        "{d}"
    );
    assert!(!result.to_string().contains("Never forward"));
    assert_eq!(result["sessions"], json!([]));
    assert!(result["_councilPageEpoch"].is_string());
    assert_eq!(
        send(&scope, start).await.unwrap()["discovery"]["generation"],
        id
    );
    let row = &d["groups"][0]["sessions"][0];
    assert_eq!(row["id"], "s");
    assert!(row["submitStamp"].is_string());
    assert_eq!(
        send(&scope, json!({"op":"snapshot"})).await.unwrap()["discovery"]["groups"],
        json!([])
    );
    let local = request(
        json!({"op":"discoverProjects","action":"poll","generation":id,"page":0,"scopeId":scope}),
        true,
    )
    .await
    .unwrap();
    assert_eq!(local["discovery"], *d);
    assert!(local.get("_councilPageEpoch").is_none());
    // The host may finish a different scan while a paired device is still
    // checking the previous page. Neither old titles nor old stamps may escape.
    let (entered, started) = tokio::sync::oneshot::channel();
    let (reply, data) = tokio::sync::oneshot::channel();
    mock.push("get_state", Reply::Deferred { entered, data });
    let query = send(
        &scope,
        json!({"op":"discoverProjects","action":"poll","generation":id}),
    );
    let change = async {
        tokio::time::timeout(Duration::from_secs(3), started)
            .await
            .unwrap()
            .unwrap();
        let account = account::verified().await.unwrap().unwrap();
        database(&account, |db| {
            db.execute("UPDATE council_discovery SET generation='replaced'", [])
                .map_err(storage)
        })
        .await
        .unwrap();
        reply.send(idle()).unwrap();
    };
    let (stale, ()) = tokio::join!(query, change);
    assert_eq!(stale.unwrap_err(), "COUNCIL_STALE");

    mock.default_data("get_session_presence",json!({"databaseId":"test-agent-database","restoreGeneration":"test-generation","sessions":[{"sessionId":"s","status":"present","revision":8}]}));
    let changed = poll(&scope).await;
    assert_eq!(changed["discovery"]["stale"], 1);
    assert_eq!(changed["discovery"]["groups"], json!([]));
    session(&mock);
    let created=send(&scope,json!({"op":"createFromSessions","requestId":"reviewed","name":"Book","sessions":[{"id":"s","stamp":row["submitStamp"]}]})).await.unwrap();
    assert_eq!(created["projects"][0]["sessionIds"], json!(["s"]));
    assert_eq!(poll(&scope).await["discovery"]["groups"], json!([]));
    assert!(mock.requests_of("prompt").is_empty());
    assert!(mock.requests_of("new_session").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn an_unrestricted_conversation_still_forms_and_joins_a_project() {
    let _home = TestHome::new("council-discover-unrestricted");
    let mock = mock_agent();
    session(&mock);
    let mut open = idle();
    open["permissionLevel"] = json!("all");
    open["sandboxTier"] = Value::Null;
    mock.default_data("get_state", open);
    mock.default_data("get_session_entries", json!({"total":1,"nextOffset":1,"hasMore":false,"entries":[{
        "id":"turn","kind":"user","role":"user","runId":"r","run":{"status":"completed"},"createdAtMs":1,
        "blocks":[{"kind":"text","text":"Project Orchard. Plan the spring exhibition."}]
    }]}));
    let scope = login().await;
    enable(&scope).await;
    send(
        &scope,
        json!({"op":"discoverProjects","action":"restart","generation":""}),
    )
    .await
    .unwrap();
    let result = poll(&scope).await;
    let discovery = &result["discovery"];
    assert_eq!(discovery["state"], "ready", "{discovery}");
    assert_eq!(discovery["count"], 1, "{discovery}");
    let group = &discovery["groups"][0];
    let row = &group["sessions"][0];
    assert_eq!(row["id"], "s");
    let stamp = row["assignStamp"].as_str().expect("assignment stamp");
    let created = send(
        &scope,
        json!({"op":"createFromSessions","requestId":"reviewed","name":group["name"],"sessions":[{"id":"s","stamp":stamp}]}),
    )
    .await
    .unwrap();
    assert_eq!(created["projects"][0]["sessionIds"], json!(["s"]));
    assert!(mock.requests_of("prompt").is_empty());
    assert!(mock.requests_of("new_session").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn a_failed_remote_start_acknowledgement_does_not_consume_the_generation() {
    let _home = TestHome::new("council-start-ack");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    enable(&scope).await;
    let who = account::verified().await.unwrap().unwrap();
    let db = open(&who.path).unwrap();
    db.execute("DELETE FROM council_page_epoch", []).unwrap();
    let start = json!({"op":"discoverProjects","action":"start","generation":""});
    assert_eq!(send(&scope, start).await.unwrap_err(), STORAGE);
    let job = crate::council::discovery::summary(&db).unwrap();
    assert_eq!(job["generation"], "");
    assert_eq!(job["state"], "new");
    drop(db);
    sign_out().await;
}

#[tokio::test]
async fn retry_after_an_unreadable_conversation_and_skip_from_other_device() {
    let _home = TestHome::new("council-discover-retry");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    enable(&scope).await;
    for bad in [
        json!({"action":"poll","generation":"","page":-1}),
        json!({"action":"start"}),
    ] {
        let mut req = bad;
        req["op"] = "discoverProjects".into();
        assert_eq!(send(&scope, req).await.unwrap_err(), INVALID);
    }
    mock.reject_default("get_session_entries", "unreadable");
    let started = send(
        &scope,
        json!({"op":"discoverProjects","action":"start","generation":""}),
    )
    .await
    .unwrap();
    assert_eq!(started["discovery"]["state"], "running");
    assert!(started["_councilPageEpoch"].is_string());
    let failed = poll(&scope).await;
    assert_eq!(
        failed["discovery"]["generation"],
        started["discovery"]["generation"]
    );
    assert_eq!(failed["discovery"]["state"], "error");
    assert_eq!(failed["discovery"]["failed"], 1);
    mock.clear_reject_defaults();
    session(&mock);
    send(&scope,json!({"op":"discoverProjects","action":"restart","generation":failed["discovery"]["generation"]})).await.unwrap();
    let empty = poll(&scope).await;
    assert_eq!(empty["discovery"]["excluded"], 1);
    assert_eq!(empty["discovery"]["state"], "ready");
    let (entered, started) = tokio::sync::oneshot::channel();
    let (reply, data) = tokio::sync::oneshot::channel();
    mock.push("list_sessions", Reply::Deferred { entered, data });
    let next=send(&scope,json!({"op":"discoverProjects","action":"restart","generation":empty["discovery"]["generation"]})).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), started)
        .await
        .unwrap()
        .unwrap();
    let cancelled=send(&scope,json!({"op":"discoverProjects","action":"skip","generation":next["discovery"]["generation"]})).await.unwrap();
    assert_eq!(cancelled["discovery"]["state"], "skipped");
    reply.send(json!({"sessions":[]})).unwrap();
    assert_eq!(poll(&scope).await["discovery"]["state"], "skipped");
    sign_out().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_replaced_account_file_cannot_be_followed_by_a_background_read() {
    let _home = TestHome::new("council-scan-link");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    enable(&scope).await;
    let account = account::verified().await.unwrap().unwrap();
    let original = account.path.with_extension("original");
    std::fs::rename(&account.path, &original).unwrap();
    std::os::unix::fs::symlink(&original, &account.path).unwrap();
    let result = send(
        &scope,
        json!({"op":"discoverProjects","action":"poll","generation":""}),
    )
    .await;
    std::fs::remove_file(&account.path).unwrap();
    std::fs::rename(&original, &account.path).unwrap();
    assert_eq!(result.unwrap_err(), STORAGE);
    sign_out().await;
}

#[tokio::test]
async fn current_project_is_offered_as_an_append_not_a_second_project() {
    let _home = TestHome::new("project-append");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    enable(&scope).await;
    mock.default_data("get_session_entries",json!({"total":1,"nextOffset":1,"entries":[{"id":"turn","kind":"user","role":"user","run":{"status":"completed"},"createdAtMs":1,"blocks":[{"kind":"text","text":"Project MeadowLark: organize the spring show"}]}]}));
    send(
        &scope,
        json!({"op":"discoverProjects","action":"restart","generation":""}),
    )
    .await
    .unwrap();
    let initial = poll(&scope).await;
    let name = &initial["discovery"]["groups"][0]["name"];
    assert!(name.as_str().unwrap().contains("MeadowLark"));
    let who = account::verified().await.unwrap().unwrap();
    let db = open(&who.path).unwrap();
    db.execute(
        "INSERT INTO council_projects VALUES('p',2,?,'','','', 'decisions',0)",
        [name.as_str().unwrap()],
    )
    .unwrap();
    let result = poll(&scope).await;
    let group = &result["discovery"]["groups"][0];
    assert_eq!(group["projectId"], "p");
    assert_eq!(group["projectRevision"], 2);
    assert!(group.get("workstreams").is_none());
    // Pre-upgrade suggestions without a review index cannot append.
    db.execute("DELETE FROM council_suggestion_members", [])
        .unwrap();
    let legacy = poll(&scope).await;
    let old = &legacy["discovery"]["groups"][0];
    assert!(old.get("generation").is_none() && old.get("projectId").is_none());
    assert!(old.get("workstreams").is_none());
    sign_out().await;
}

#[tokio::test]
async fn bundled_reactivation_requires_current_offer_and_preserves_daily_spend() {
    let _home = TestHome::new("bundled-reactivation");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    enable(&scope).await;
    let off = send(
        &scope,
        json!({"op":"enable","enabled":false,"requestId":"stop"}),
    )
    .await
    .unwrap();
    let status = request(json!({"op":"status"}), true).await.unwrap();
    assert!(status["automationRevision"].is_number());
    assert_eq!(off["automationRevision"], status["automationRevision"]);
    let who = account::verified().await.unwrap().unwrap();
    open(&who.path)
        .unwrap()
        .execute(
            "UPDATE council_review_policy SET day=?,spent=3",
            [now() / 86_400_000],
        )
        .unwrap();
    mock.default_data(
        "list_models",
        json!({"models":[],"defaultModel":"","isScoped":false}),
    );
    let mut req = json!({"op":"enable","enabled":true,"automationDefaults":true,"automationRevision":status["automationRevision"],"requestId":"again"});
    for _ in 0..2 {
        let view = send(&scope, req.clone()).await.unwrap();
        assert!(view["automationRevision"].is_number());
        assert_eq!(view["decider"]["enabled"], true);
        assert_eq!(view["organizeLocalOnly"], false);
        assert_eq!(view["autoOrganize"], true);
        assert_eq!(view["reviewPolicy"]["mode"], "execute");
        assert_eq!(view["reviewPolicy"]["managed"], true);
        assert_eq!(view["reviewPolicy"]["model"], "");
        assert_eq!(view["reviewPolicy"]["today"], 3);
        assert_eq!(view["reviewPolicy"]["dailyLimit"], 5);
    }
    session(&mock);
    let recovered = send(&scope, json!({"op":"snapshot"})).await.unwrap();
    assert_eq!(recovered["reviewPolicy"]["model"], "future/test");
    assert_eq!(recovered["reviewPolicy"]["today"], 3);
    send(
        &scope,
        json!({"op":"enable","enabled":false,"requestId":"stop-again"}),
    )
    .await
    .unwrap();
    req["requestId"] = "late".into();
    assert_eq!(send(&scope, req).await.unwrap_err(), CONFLICT);
    sign_out().await;
}
