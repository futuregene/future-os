use super::{
    super::{badge, sessions_for},
    discover, BATCH,
};
use crate::council::{account, open, sign_out};
use crate::remote::test_support::MockPlatform;
use crate::test_support::agent::{get_state_payload, mock_agent, MockAgentGuard, Reply, TestHome};
use serde_json::{json, Value};

fn id(n: usize) -> String {
    format!("session-{n:03}")
}

fn summaries() -> Vec<Value> {
    (0..838)
        .map(|n| {
            let updated = match n {
                700 => 300,
                701 => 200,
                _ => 0,
            };
            json!({"id": id(n), "cwd": ".", "model": "future/test", "queryCount": 1,
                "isStreaming": false, "updatedAtMs": updated})
        })
        .collect()
}

// Only #700 has a history tail. This fixture scripts the real wire batches
// independently of the discovery algorithm; extra/missing rows fail presence.
fn reads(mock: &MockAgentGuard, first: usize, extra: &[usize], gone: bool) {
    let numbers: Vec<_> = (0..first).chain(extra.iter().copied()).collect();
    for batch in numbers.chunks(BATCH) {
        let sessions: Vec<_> = batch
            .iter()
            .map(|&n| {
                let status = if gone && n == 701 {
                    "deleted"
                } else {
                    "present"
                };
                json!({"sessionId": id(n), "status": status, "revision": 7})
            })
            .collect();
        mock.push_data("get_session_presence", json!({"databaseId":"test-agent-database", "restoreGeneration":"test-generation", "sessions":sessions}));
    }
    states(mock, numbers, gone);
}

fn states(mock: &MockAgentGuard, numbers: Vec<usize>, gone: bool) {
    for n in numbers {
        if gone && n == 701 {
            continue;
        }
        let mut state = get_state_payload(&id(n), n != 700);
        if n == 701 {
            state["pendingApprovals"] = json!([{}]);
        }
        state["permissionLevel"] = "workspace".into();
        state["sandboxTier"] = "manual".into();
        let reply = if gone && n == 700 {
            Reply::Reject("unavailable".into())
        } else {
            Reply::Data(state.to_string())
        };
        mock.push_state_for_session(&id(n), reply);
    }
    mock.default_data("get_session_entries", json!({"total":1,"nextOffset":1,"hasMore":false,"entries":[{
        "id":"entry","kind":"assistant","role":"assistant","runId":"run-700","run":{"status":"completed"},"createdAtMs":1,
        "blocks":[{"kind":"text","text":"```futureos-choice\ntitle: Which?\noption: a | One\noption: b | Two\n```"}]
    }]}));
}

#[tokio::test]
async fn archived_rows_remain_listed_but_a_missing_presence_is_an_incomplete_read() {
    use crate::test_support::agent::{seed_thread, seed_workspace};
    let home = TestHome::new("council-archived-presence");
    let mock = mock_agent();
    let workspace = seed_workspace(home.path(), "archive");
    let archived = seed_thread(&workspace.id, Some(&id(0)));
    crate::store::archive_thread(&archived.id).unwrap();
    mock.default_data("list_sessions", json!({"sessions":[summaries()[0]]}));
    states(&mock, vec![0], false);
    let (rows, read_incomplete) = discover(&[], 0).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], id(0));
    assert!(!read_incomplete);
    assert_eq!(mock.requests_of("get_state").len(), 1);

    mock.push_data(
        "get_session_presence",
        json!({"databaseId":"test-agent-database", "restoreGeneration":"test-generation",
            "sessions":[{"sessionId":id(0), "status":"missing"}]}),
    );
    let (rows, read_incomplete) = discover(&[], 0).await.unwrap();
    assert!(rows.is_empty() && read_incomplete);
    assert_eq!(mock.requests_of("get_state").len(), 1);
}

#[tokio::test]
async fn newest_pending_crosses_the_838_member_page_but_direct_preflights_stay_bounded() {
    let _home = TestHome::new("council-inbox-838");
    let mock = mock_agent();
    let tracked: Vec<_> = (0..838).map(id).collect();
    let mut rows = summaries();
    rows[702]["updatedAtMs"] = 100.into();
    mock.default_data("list_sessions", json!({"sessions":rows}));
    reads(&mock, 64, &[700, 701, 702], false);
    let (sessions, read_incomplete) = discover(&tracked, 0).await.unwrap();
    assert!(!read_incomplete);
    assert_eq!(sessions.len(), 66);
    assert!(sessions.iter().any(|s| s["id"] == id(700)
        && s["status"] == "waiting"
        && s["question"]["title"] == "Which?"));
    assert!(sessions
        .iter()
        .any(|s| s["id"] == id(701) && s["status"] == "approval"));
    assert!(!sessions.iter().any(|s| s["id"] == id(702)));
    assert_eq!(mock.requests_of("get_state").len(), 67);
    assert_eq!(mock.requests_of("get_session_entries").len(), 2);
    reads(&mock, 64, &[], false);
    let exact = sessions_for(&tracked).await.unwrap();
    assert_eq!(exact.len(), 64);
    assert_eq!(mock.requests_of("get_state").len(), 67 + 64);
    assert!(mock
        .requests_of("get_session_presence")
        .iter()
        .all(|req| req.session_ids.len() <= BATCH));
    assert!(mock.requests_of("prompt").is_empty());
}

#[tokio::test]
async fn startup_monitor_seeds_today_and_neither_replays_unavailable_or_deleted_rows() {
    let _home = TestHome::new("council-inbox-startup");
    let mock = mock_agent();
    let server = MockPlatform::start().await;
    crate::auth_store::set_future_login("inbox-test", &format!("{}/api", server.url())).unwrap();
    server.push(
        "/client/v1/account/profile",
        200,
        json!({"user_id":"inbox","email":""}),
    );
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    let db = open(&who.path).unwrap();
    db.execute("UPDATE council_settings SET enabled=1", [])
        .unwrap();
    let tracked: Vec<_> = (0..838).map(id).collect();
    let mut rows = summaries();
    rows[701]["isStreaming"] = true.into();
    mock.default_data("list_sessions", json!({"sessions":rows}));
    reads(&mock, 32, &[700, 701], false);
    let mut index = badge::Index::default();
    let cards = index.refresh(&who).await.unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].0["id"], id(700));
    assert!(cards[0].0.get("cwd").is_none());
    assert_eq!(mock.requests_of("get_state").len(), 34);
    let keys = badge::read(&db, &who.scope).unwrap().unwrap();
    assert_eq!(keys.len(), 1);
    // Neither row is recent anymore. The monitor must have retained both,
    // including the approval that does not contribute to the badge or review.
    for row in &mut rows {
        row["updatedAtMs"] = 0.into();
        row["isStreaming"] = false.into();
    }
    mock.default_data("list_sessions", json!({"sessions":rows}));
    reads(&mock, 64, &[700, 701], false);
    let (mut sessions, read_incomplete, more) = badge::discover(&who, &tracked, 0).await.unwrap();
    assert!(more);
    assert!(!read_incomplete);
    badge::attach_keys(&who.scope, &mut sessions);
    assert!(sessions
        .iter()
        .any(|s| s["id"] == id(700) && s["briefKey"] == keys[0]));
    assert!(sessions
        .iter()
        .any(|s| s["id"] == id(701) && s["status"] == "approval"));
    reads(&mock, 64, &[700, 701], true);
    let (sessions, read_incomplete, more) = badge::discover(&who, &tracked, 0).await.unwrap();
    assert!(more && read_incomplete);
    assert_eq!(sessions.len(), 64);
    assert!(sessions.iter().all(|s| s["status"] == "running"));
    assert_eq!(mock.requests_of("get_session_entries").len(), 4);
    mock.push("list_sessions", Reply::Reject("offline".into()));
    assert!(index.refresh(&who).await.is_err());
    assert!(badge::read(&db, &who.scope).unwrap().is_none());
    badge::publish(
        &who.scope,
        crate::council::page_epoch(&db).unwrap(),
        std::time::Instant::now(),
        keys,
    );
    mock.push("list_sessions", Reply::Reject("offline".into()));
    assert!(badge::discover(&who, &tracked, 0).await.is_err());
    assert!(badge::read(&db, &who.scope).unwrap().is_none());
    assert!(mock.requests_of("prompt").is_empty());
    drop(db);
    sign_out().await;
}

#[tokio::test]
async fn monitor_carries_idle_revisions_across_rotation_but_never_caches_filtered_sessions() {
    let _home = TestHome::new("council-rolling-quiet");
    let mock = mock_agent();
    let server = MockPlatform::start().await;
    crate::auth_store::set_future_login("inbox-quiet", &format!("{}/api", server.url())).unwrap();
    server.push(
        "/client/v1/account/profile",
        200,
        json!({"user_id":"quiet","email":""}),
    );
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    let db = open(&who.path).unwrap();
    db.execute("UPDATE council_settings SET enabled=1", [])
        .unwrap();
    let mut index = badge::Index::default();
    // One more row than fits in a sweep: #700 rotates out on the second
    // pass, then returns with the same revision before changing on pass four.
    let numbers: Vec<_> = (0..BATCH - 1).chain([700, 701]).collect();
    let rows: Vec<_> = numbers
        .iter()
        .map(|&n| {
            json!({"id":id(n),"cwd":".",
        "model":"future/test","queryCount":1,"isStreaming":false,"updatedAtMs":1})
        })
        .collect();
    mock.default_data("list_sessions", json!({"sessions":rows}));
    let mut filtered = get_state_payload(&id(0), false);
    filtered["createdBy"] = "task".into();
    mock.push_state_for_session(
        &id(700),
        Reply::Data(get_state_payload(&id(700), false).to_string()),
    );
    mock.default_data(
        "get_session_entries",
        json!({"entries":[],"total":0,"nextOffset":0,"hasMore":false}),
    );
    for turn in 0..4 {
        let sessions: Vec<_> = numbers
            .iter()
            .enumerate()
            .filter(|(pos, _)| *pos != BATCH - turn)
            .map(|(_, &n)| {
                let status = if n == 0 || n == 700 {
                    "present"
                } else {
                    "missing"
                };
                let revision = if n == 700 && turn == 3 { 8 } else { 7 };
                json!({"sessionId":id(n),"status":status,"revision":revision})
            })
            .collect();
        mock.push_data("get_session_presence",json!({"databaseId":"test-agent-database","restoreGeneration":"test-generation","sessions":sessions}));
        mock.push_state_for_session(&id(0), Reply::Data(filtered.to_string()));
        if turn == 3 {
            states(&mock, vec![700], false);
        }
        let cards = index.refresh(&who).await.unwrap();
        let keys = badge::read(&db, &who.scope).unwrap().unwrap();
        if turn == 3 {
            assert_eq!(cards.len(), 1);
            assert_eq!(cards[0].0["id"], id(700));
            assert_eq!(keys.len(), 1);
        } else {
            assert!(cards.is_empty() && keys.is_empty());
        }
        let probes = mock.requests_of("get_state");
        assert_eq!(
            probes.iter().filter(|req| req.session_id == id(0)).count(),
            turn + 1
        );
        assert_eq!(
            probes
                .iter()
                .filter(|req| req.session_id == id(700))
                .count(),
            if turn == 3 { 2 } else { 1 }
        );
        assert_eq!(
            mock.requests_of("get_session_entries").len(),
            if turn == 3 { 3 } else { 1 }
        );
    }
    assert!(mock.requests_of("prompt").is_empty());
    drop(db);
    sign_out().await;
}

#[tokio::test]
async fn late_presence_leaves_less_than_a_row_budget_and_cancels_the_inflight_read() {
    use tokio::sync::oneshot;
    use tokio::time::{advance, pause, resume, timeout, Duration};
    let _home = TestHome::new("council-inbox-residual-deadline");
    let mock = mock_agent();
    mock.default_data("list_sessions", json!({"sessions":[summaries()[700]]}));
    let (entered, presence_started) = oneshot::channel();
    let (release, data) = oneshot::channel();
    mock.push("get_session_presence", Reply::Deferred { entered, data });
    let (entered, state_started) = oneshot::channel();
    let (hold, data) = oneshot::channel();
    mock.push_state_for_session(&id(700), Reply::Deferred { entered, data });
    let clock = async {
        timeout(Duration::from_secs(2), presence_started)
            .await
            .unwrap()
            .unwrap();
        pause();
        advance(Duration::from_millis(10_500)).await;
        resume();
        release
            .send(
                json!({"databaseId":"test-agent-database","restoreGeneration":"test-generation",
            "sessions":[{"sessionId":id(700),"status":"present","revision":7}]}),
            )
            .unwrap();
        timeout(Duration::from_secs(1), state_started)
            .await
            .unwrap()
            .unwrap();
        // The 12-second page deadline now precedes the 3-second row timer.
        pause();
        advance(Duration::from_millis(1_600)).await;
        resume();
    };
    let (result, ()) = tokio::join!(
        timeout(Duration::from_millis(12_900), discover(&[], 0)),
        clock
    );
    assert_eq!(
        result
            .expect("page must not wait for the full row timeout")
            .unwrap_err(),
        super::UNAVAILABLE
    );
    drop(hold);
    assert_eq!(mock.requests_of("get_state").len(), 1);
    assert!(mock.requests_of("get_session_entries").is_empty());
    assert!(mock.requests_of("prompt").is_empty());
}

#[tokio::test]
async fn slow_hot_streams_cannot_discard_a_fast_review_or_foreground_card() {
    use tokio::sync::oneshot;
    use tokio::time::{advance, pause, resume, timeout, Duration};

    let _home = TestHome::new("council-inbox-deadlines");
    let mock = mock_agent();
    let server = MockPlatform::start().await;
    crate::auth_store::set_future_login("inbox-deadline", &format!("{}/api", server.url()))
        .unwrap();
    server.push(
        "/client/v1/account/profile",
        200,
        json!({"user_id":"deadline","email":""}),
    );
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    let db = open(&who.path).unwrap();
    db.execute("UPDATE council_settings SET enabled=1", [])
        .unwrap();
    let mut index = badge::Index::default();
    let mut rows = summaries();
    let fast = rows.remove(700);
    rows.truncate(16);
    for row in &mut rows {
        row["isStreaming"] = true.into();
        row["updatedAtMs"] = 1000.into();
    }
    rows.push(fast);
    mock.default_data("list_sessions", json!({"sessions":rows}));
    let presence: Vec<_> = rows
        .iter()
        .map(|row| json!({"sessionId":row["id"],"status":"present","revision":7}))
        .collect();
    mock.default_data("get_session_presence",json!({"databaseId":"test-agent-database","restoreGeneration":"test-generation","sessions":presence}));

    for monitor in [true, false] {
        let mut held = Vec::new();
        let mut started = Vec::new();
        for n in 0..16 {
            let (entered, arrival) = oneshot::channel();
            let (hold, data) = oneshot::channel();
            mock.push_state_for_session(&id(n), Reply::Deferred { entered, data });
            held.push(hold);
            started.push(arrival);
        }
        states(&mock, vec![700], false);
        let load = async {
            if monitor {
                let cards = index.refresh(&who).await.unwrap();
                assert_eq!(cards.len(), 1);
                assert_eq!(cards[0].0["id"], id(700));
                assert_eq!(badge::read(&db, &who.scope).unwrap().unwrap().len(), 1);
            } else {
                let (cards, partial, more) = badge::discover(&who, &[], 0).await.unwrap();
                assert!(partial);
                assert!(!more);
                assert_eq!(cards.len(), 1);
                assert_eq!(cards[0]["id"], id(700));
                assert_eq!(cards[0]["status"], "waiting");
            }
        };
        let clock = async {
            // Advance only once the real transport has completed the fast
            // card (its released slot admits the fourth stalled request).
            for step in 0..2 {
                for arrived in started.drain(..4) {
                    timeout(Duration::from_secs(2), arrived)
                        .await
                        .unwrap()
                        .unwrap();
                }
                assert_eq!(
                    mock.requests_of("get_session_entries").len(),
                    if monitor { 2 } else { 4 }
                );
                // The first jump exercises a row timeout, the second the
                // internal cutoff. Resume for the real SQLite thread pool.
                pause();
                let millis = if step == 0 {
                    3100
                } else if monitor {
                    6000
                } else {
                    9000
                };
                advance(Duration::from_millis(millis)).await;
                resume();
            }
        };
        let outer = Duration::from_secs(if monitor { 12 } else { 14 });
        let (result, ()) = tokio::join!(timeout(outer, load), clock);
        result.expect("internal cutoff must preserve completed reads before the caller cancels");
        drop(held);
    }
    // Even a setup hang before the first projection must invalidate the hint.
    let (entered, started) = oneshot::channel();
    let (hold, data) = oneshot::channel();
    mock.push("list_sessions", Reply::Deferred { entered, data });
    let (result, ()) = tokio::join!(
        timeout(Duration::from_secs(12), index.refresh(&who)),
        async {
            timeout(Duration::from_secs(2), started)
                .await
                .unwrap()
                .unwrap();
            pause();
            advance(Duration::from_millis(11_100)).await;
            resume();
        }
    );
    drop(hold);
    assert_eq!(result.unwrap().unwrap_err(), super::UNAVAILABLE);
    assert!(badge::read(&db, &who.scope).unwrap().is_none());
    assert!(mock.requests_of("prompt").is_empty());
    drop(db);
    sign_out().await;
}

#[tokio::test]
async fn first_board_includes_a_real_older_question_and_paging_even_with_an_empty_history() {
    let _home = TestHome::new("council-page-838");
    let server = MockPlatform::start().await;
    crate::auth_store::set_future_login("inbox-838", &format!("{}/api", server.url())).unwrap();
    server.push(
        "/client/v1/account/profile",
        200,
        json!({"user_id":"inbox-paged","email":""}),
    );
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    let db = open(&who.path).unwrap();
    db.execute_batch("UPDATE council_settings SET enabled=1;
        INSERT INTO council_projects(id,name,brief,description,goal,paused) VALUES('p','Project','','','',0);
        WITH RECURSIVE ids(n) AS (VALUES(837) UNION ALL SELECT n-1 FROM ids WHERE n>0)
        INSERT INTO council_memberships SELECT printf('session-%03d',n),'p' FROM ids;").unwrap();
    let mock = mock_agent();
    mock.default_data("list_models", json!({"models":[],"isScoped":false}));
    mock.default_data("list_sessions", json!({"sessions":summaries()}));
    reads(&mock, 64, &[700, 701], false);
    let view = crate::council::local(json!({"op":"snapshot","scopeId":who.scope}))
        .await
        .unwrap();
    assert_eq!(view["moreHistory"], true);
    assert_eq!(view["partial"], true);
    assert_eq!(view["readIncomplete"], false);
    assert_eq!(view["entries"], json!([]));
    assert_eq!(view["briefKeys"].as_array().unwrap().len(), 1);
    let old = view["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == id(700))
        .unwrap();
    assert_eq!(old["question"]["title"], "Which?");
    assert_eq!(old["briefKey"], view["briefKeys"][0]);

    // A page can have both more history and a failed read. Preserve the
    // successful rows, without losing the warning behind the paging flag.
    reads(&mock, 64, &[700, 701], true);
    let mixed = crate::council::local(json!({"op":"snapshot","scopeId":who.scope}))
        .await
        .unwrap();
    assert_eq!(mixed["sessions"].as_array().unwrap().len(), 64);
    assert_eq!(mixed["moreHistory"], true);
    assert_eq!(mixed["partial"], true);
    assert_eq!(mixed["readIncomplete"], true);

    states(&mock, (832..838).collect(), false);
    let last = crate::council::local(json!({"op":"snapshot","scopeId":who.scope,"historyPage":13}))
        .await
        .unwrap();
    assert_eq!(last["sessions"].as_array().unwrap().len(), 6);
    assert_eq!(last["moreHistory"], false);
    assert_eq!(last["partial"], true);
    assert_eq!(last["readIncomplete"], false);
    sign_out().await;
}
