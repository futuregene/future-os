use super::*;

fn offer(mock: &MockAgentGuard, number: i64) {
    mock.default_data("get_session_presence",json!({"databaseId":"test-agent-database","restoreGeneration":"test-generation","sessions":[{"sessionId":"s","status":"present","revision":number}]}));
    mock.default_data("get_session_entries",json!({"total":1,"nextOffset":1,"hasMore":false,"entries":[{
        "id":"turn","kind":"assistant","role":"assistant","runId":format!("r{number}"),"run":{"status":"completed"},"createdAtMs":1,
        "blocks":[{"kind":"text","text":"```futureos-choice\ntitle: Private decision?\noption: a | Amber\noption: b | Indigo\n```"}]
    }]}));
}

#[tokio::test]
async fn a_closed_reader_receives_opaque_versions_not_titles_and_a_snooze_suppresses_them() {
    let _home = TestHome::new("council-badge");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    let who = account::verified().await.unwrap().unwrap();
    let enabled = enable(&scope).await;
    assert_eq!(enabled["briefKeys"], json!([]));
    let mut index = gateway::badge::Index::default();
    index.refresh(&who).await.unwrap();
    let before = mock.requests_of("get_session_entries").len();
    index.refresh(&who).await.unwrap();
    assert_eq!(mock.requests_of("get_session_entries").len(), before);
    offer(&mock, 8);
    index.refresh(&who).await.unwrap();
    let count = mock.requests_of("get_state").len();
    let pulse = remote(json!({"op":"status"})).await.unwrap();
    assert_eq!(pulse["briefKeys"].as_array().unwrap().len(), 1);
    assert_eq!(pulse["sessions"], json!([]));
    assert!(!pulse.to_string().contains("Private decision"));
    assert_eq!(mock.requests_of("get_state").len(), count);
    let board = send(&scope, json!({"op":"snapshot"})).await.unwrap();
    assert_eq!(board["briefKeys"], pulse["briefKeys"]);
    let snoozed=send(&scope,json!({"op":"snooze","requestId":"later","sessionId":"s","questionId":board["sessions"][0]["question"]["id"],"untilMs":now()+60000})).await.unwrap();
    assert_eq!(snoozed["briefKeys"], json!([]));
    index.refresh(&who).await.unwrap();
    assert_eq!(
        local(json!({"op":"status"})).await.unwrap()["briefKeys"],
        json!([])
    );
    offer(&mock, 9);
    index.refresh(&who).await.unwrap();
    let revised = local(json!({"op":"status"})).await.unwrap();
    assert_eq!(revised["briefKeys"].as_array().unwrap().len(), 1);
    assert_ne!(revised["briefKeys"], pulse["briefKeys"]);
    mock.push_data("get_state", get_state_payload("s", true));
    index.refresh(&who).await.unwrap();
    assert_eq!(
        local(json!({"op":"status"})).await.unwrap()["briefKeys"],
        json!([])
    );
    mock.push("get_state", Reply::Reject("offline".into()));
    index.refresh(&who).await.unwrap();
    assert!(mock.requests_of("prompt").is_empty());
    assert!(mock.requests_of("new_session").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn organizing_only_starts_with_explicit_consent_and_replaying_an_old_toggle_does_not_reenable_it(
) {
    let _home = TestHome::new("council-auto");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    assert_eq!(enable(&scope).await["autoOrganize"], false);
    let change = json!({"op":"setAutoOrganize","enabled":true,"requestId":"organize"});
    let saved = send(&scope, change.clone()).await.unwrap();
    assert_eq!(saved["autoOrganize"], true);
    assert_eq!(saved["receipt"]["status"], "saved");
    assert_eq!(
        send(
            &scope,
            json!({"op":"setAutoOrganize","requestId":"invalid"})
        )
        .await
        .unwrap_err(),
        INVALID
    );
    let off = send(
        &scope,
        json!({"op":"setAutoOrganize","enabled":false,"requestId":"disable"}),
    )
    .await
    .unwrap();
    assert_eq!(off["autoOrganize"], false);
    assert_eq!(send(&scope, change).await.unwrap()["autoOrganize"], false);
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}

#[tokio::test]
async fn late_catalogue_cannot_revive_a_dot_after_visibility_changes() {
    let _home = TestHome::new("council-pulse-late");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    enable(&scope).await;
    let who = account::verified().await.unwrap().unwrap();
    offer(&mock, 8);
    let (entered, started) = tokio::sync::oneshot::channel();
    let (reply, data) = tokio::sync::oneshot::channel();
    mock.push("get_state", Reply::Deferred { entered, data });
    let change = async {
        tokio::time::timeout(Duration::from_secs(3), started)
            .await
            .unwrap()
            .unwrap();
        database(&who, |db| {
            db.execute(
                "UPDATE council_page_epoch SET token=hex(randomblob(16))",
                [],
            )
            .map_err(storage)
        })
        .await
        .unwrap();
        reply.send(idle()).unwrap();
    };
    let mut index = gateway::badge::Index::default();
    let (result, ()) = tokio::join!(index.refresh(&who), change);
    result.unwrap();
    assert!(local(json!({"op":"status"}))
        .await
        .unwrap()
        .get("briefKeys")
        .is_none());
    sign_out().await;
}

#[tokio::test]
async fn a_failed_organizer_pass_does_not_take_the_unread_signal_with_it() {
    let _home = TestHome::new("council-pulse-independent");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    enable(&scope).await;
    let who = account::verified().await.unwrap().unwrap();
    send(
        &scope,
        json!({"op":"setAutoOrganize","enabled":true,"requestId":"file"}),
    )
    .await
    .unwrap();
    database(&who, |db| {
        db.execute(
            "UPDATE council_discovery SET state='ready',generation='g'",
            [],
        )
        .map_err(storage)
    })
    .await
    .unwrap();
    offer(&mock, 9);
    mock.push_data("list_sessions",json!({"sessions":[{"id":"s","cwd":".","model":"future/test","queryCount":1,"isStreaming":false,"updatedAtMs":123}]}));
    mock.push("list_sessions", Reply::Reject("offline".into()));
    watch::wake(&mut gateway::badge::Index::default()).await;
    let pulse = local(json!({"op":"status"})).await.unwrap();
    assert_eq!(pulse["briefKeys"].as_array().unwrap().len(), 1);
    assert!(mock.requests_of("prompt").is_empty());
    sign_out().await;
}
