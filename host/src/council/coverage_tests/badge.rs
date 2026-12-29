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
async fn local_filing_defaults_on_without_provider_consent_and_toggle_replay_never_reenables_it() {
    let _home = TestHome::new("council-auto");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    let original = enable(&scope).await;
    assert_eq!(original["autoOrganize"], true);
    assert_eq!(original["organizeLocalOnly"], true);
    let change = json!({"op":"setAutoOrganize","enabled":true,"requestId":"organize"});
    let saved = send(&scope, change.clone()).await.unwrap();
    assert_eq!(saved["autoOrganize"], true);
    assert_eq!(saved["organizeLocalOnly"], false);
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
    assert_eq!(
        send(&scope, change.clone()).await.unwrap()["autoOrganize"],
        false
    );
    let resumed = send(
        &scope,
        json!({"op":"resumeLocalFiling","requestId":"resume-local"}),
    )
    .await
    .unwrap();
    assert_eq!(resumed["autoOrganize"], true);
    assert_eq!(resumed["organizeLocalOnly"], true);
    assert_eq!(
        send(&scope, change).await.unwrap()["organizeLocalOnly"],
        true
    );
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

#[tokio::test]
async fn superseded_snapshot_after_commit_never_releases_the_original_dispatch_slot() {
    let _home = TestHome::new("council-reader-race");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    enable(&scope).await;
    let who = account::verified().await.unwrap().unwrap();
    let request = handoff::seen(&scope, handoff::submit("race")).await;
    let (entered, wait) = tokio::sync::oneshot::channel();
    let (answer, data) = tokio::sync::oneshot::channel();
    mock.push("prompt", Reply::Deferred { entered, data });
    let (read, reading) = tokio::sync::oneshot::channel();
    let (release, reply) = tokio::sync::oneshot::channel();
    let (received, ()) = tokio::join!(send(&scope, request.clone()), async {
        tokio::time::timeout(Duration::from_secs(60), wait)
            .await
            .unwrap()
            .unwrap();
        let run = mock.requests_of("prompt").pop().unwrap().requested_run_id;
        mock.push(
            "list_sessions",
            Reply::Deferred {
                entered: read,
                data: reply,
            },
        );
        answer
            .send(json!({"run_id":run,"accepted_state":"running","run_epoch":1}))
            .unwrap();
        tokio::time::timeout(Duration::from_secs(60), reading)
            .await
            .unwrap()
            .unwrap();
        let db = open(&who.path).unwrap();
        assert_eq!(
            ledger::lookup(&db, "race").unwrap().unwrap()["status"],
            "accepted"
        );
        db.execute(
            "UPDATE council_page_epoch SET token=hex(randomblob(16))",
            [],
        )
        .unwrap();
        release.send(json!({"sessions":[]})).unwrap();
    });
    assert_eq!(received.unwrap_err(), "COUNCIL_UNKNOWN");
    let recovered = send(&scope, request).await.unwrap();
    assert_eq!(recovered["receipt"]["status"], "accepted");
    assert_eq!(mock.requests_of("prompt").len(), 1);
    let prior = send(&scope, json!({"op":"snapshot"})).await.unwrap();
    let compact = send(
        &scope,
        json!({"op":"snapshot","ifSnapshot":prior["snapshotTag"]}),
    )
    .await
    .unwrap();
    assert_eq!(compact["unchanged"], true);
    assert_eq!(compact["entries"], json!([]));
    let empty = send(&scope, json!({"op":"snapshot","historyPage":1}))
        .await
        .unwrap();
    assert_eq!(empty["historyPage"], 1);
    assert_eq!(empty["moreHistory"], false);
    sign_out().await;
}

#[tokio::test]
async fn local_committed_snapshot_retries_a_superseded_page_epoch() {
    let _home = TestHome::new("council-local-reader-race");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    enable(&scope).await;
    let who = account::verified().await.unwrap().unwrap();
    let mut payload = handoff::seen(&scope, handoff::submit("local-race")).await;
    payload["scopeId"] = json!(scope);
    let (entered, wait) = tokio::sync::oneshot::channel();
    let (answer, data) = tokio::sync::oneshot::channel();
    mock.push("prompt", Reply::Deferred { entered, data });
    let (read, reading) = tokio::sync::oneshot::channel();
    let (release, reply) = tokio::sync::oneshot::channel();
    let (received, ()) = tokio::join!(request(payload.clone(), true), async {
        tokio::time::timeout(handoff::RPC_WAIT, wait)
            .await
            .unwrap()
            .unwrap();
        let run = mock.requests_of("prompt").pop().unwrap().requested_run_id;
        mock.push(
            "list_sessions",
            Reply::Deferred {
                entered: read,
                data: reply,
            },
        );
        answer
            .send(json!({"run_id":run,"accepted_state":"running","run_epoch":1}))
            .unwrap();
        tokio::time::timeout(handoff::RPC_WAIT, reading)
            .await
            .unwrap()
            .unwrap();
        let db = open(&who.path).unwrap();
        db.execute(
            "UPDATE council_page_epoch SET token=hex(randomblob(16))",
            [],
        )
        .unwrap();
        release.send(json!({"sessions":[]})).unwrap();
    });
    let received = received.unwrap();
    assert_eq!(received["receipt"]["status"], "accepted");
    assert_eq!(mock.requests_of("prompt").len(), 1);
    let recovered = request(payload, true).await.unwrap();
    assert_eq!(recovered["receipt"], received["receipt"]);
    assert_eq!(mock.requests_of("prompt").len(), 1);
    sign_out().await;
}

#[tokio::test]
async fn paged_snapshot_preserves_incompleteness_and_only_validates_current_tags() {
    let _home = TestHome::new("council-page-history");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    enable(&scope).await;
    let who = account::verified().await.unwrap().unwrap();
    let db = open(&who.path).unwrap();
    db.execute_batch("WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<41) INSERT INTO council_entries(id,kind,body,title,updated_at_ms) SELECT 'id'||n,'idea','body','Idea',n FROM ids").unwrap();
    let first = send(&scope, json!({"op":"snapshot"})).await.unwrap();
    assert_eq!(first["moreHistory"], true);
    assert_eq!(first["partial"], true);
    let second = send(
        &scope,
        json!({"op":"snapshot","historyPage":1,"ifSnapshot":first["snapshotTag"]}),
    )
    .await
    .unwrap();
    assert_eq!(second["moreHistory"], false);
    assert_eq!(second["entries"][0]["id"], "id1");
    let error=send(&scope,json!({"op":"confirmFiling","requestId":"stale-list","sessionId":"s","projectId":"missing","stamp":"old"})).await.unwrap_err();
    assert_eq!(error, "COUNCIL_STALE");
    assert_eq!(ledger::lookup(&db, "stale-list").unwrap(), None);
    sign_out().await;
}
