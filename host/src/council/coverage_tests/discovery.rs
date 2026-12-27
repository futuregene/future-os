use super::*;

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
    send(
        &scope,
        json!({"op":"discoverProjects","action":"start","generation":""}),
    )
    .await
    .unwrap();
    let failed = poll(&scope).await;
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
    db.execute("UPDATE council_suggested_streams SET names='not JSON'", [])
        .unwrap();
    assert_eq!(
        send(
            &scope,
            json!({"op":"discoverProjects","action":"poll","generation":""})
        )
        .await
        .unwrap_err(),
        STORAGE
    );
    // Pre-upgrade suggestions do not have stream metadata and cannot append.
    db.execute("DELETE FROM council_suggested_streams", [])
        .unwrap();
    let legacy = poll(&scope).await;
    let old = &legacy["discovery"]["groups"][0];
    assert!(old.get("generation").is_none() && old.get("projectId").is_none());
    assert_eq!(old["workstreams"], json!([]));
    sign_out().await;
}
