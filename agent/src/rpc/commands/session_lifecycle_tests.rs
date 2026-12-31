//! Tests for the session lifecycle command handlers.

use crate::test_support::TestHome;

use std::sync::Arc;

use crate::rpc::{ServerSession, SseBroadcaster};
use crate::{agent::Loop, rpc::ApprovalGate};

use crate::rpc::commands::test_support::*;
use crate::rpc::handle_command_internal;

#[test]
fn switch_session_reports_an_unreadable_store_as_retryable() {
    // `agent.db` is a directory, so the store cannot be opened: switching must
    // fail with the retryable storage code rather than a bare "not found".
    let dir = test_session_dir();
    std::fs::create_dir_all(dir.join("agent.db")).unwrap();
    let state = make_app_state_with(dir, Arc::new(crate::runtime::GlobalQueueBudget::defaults()));

    let mut cmd = make_cmd("switch_session");
    cmd.session_id = "damaged-store".into();
    let response = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(response["success"], false, "{response}");
    assert_eq!(response["error_code"], "session_storage_unavailable");
    assert_eq!(response["error_data"]["retryable"], true);
    assert!(response["error"]
        .as_str()
        .unwrap()
        .contains("unable to load session"));
}

#[test]
fn delete_session_refuses_while_compaction_holds_the_session() {
    // Deletion reaches the Fusion store through `future_home()`, so this test
    // has to hold the home lock: another test that replaces the ambient home
    // (see `TestHome`) would otherwise decide which `fusion.db` it opens.
    let _home = TestHome::new();
    let state = make_app_state();
    let session = state.sessions.read().get("default").cloned().unwrap();
    session
        .read()
        .compaction_in_progress
        .store(true, std::sync::atomic::Ordering::Release);

    let mut cmd = make_cmd("delete_session");
    cmd.session_id = "default".into();
    let response = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(response["success"], false, "{response}");
    assert_eq!(response["error_code"], "session_busy");
    assert_eq!(response["error_data"]["busy_reason"], "compaction");
    assert_eq!(response["error_data"]["retryable"], true);
    // The session survives the refusal — nothing was deleted or cancelled.
    assert!(state.sessions.read().contains_key("default"));
    assert!(!session.read().deleting);

    // Once compaction finishes the same request is accepted.
    session
        .read()
        .compaction_in_progress
        .store(false, std::sync::atomic::Ordering::Release);
    let mut cmd = make_cmd("delete_session");
    cmd.session_id = "default".into();
    let response = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(response["success"], true, "{response}");
    assert!(!state.sessions.read().contains_key("default"));
}

#[test]
fn history_cli_reads_persisted_sessions_without_loading_a_runtime() {
    let state = make_app_state();
    state.session_manager.storage().unwrap().replace("history-only",vec![serde_json::json!({"id":"entry-1","type":"user","role":"user","timestamp":"2026-01-01T00:00:00Z","content":"saved history 中文"})]).unwrap();
    let before = state
        .session_manager
        .session_revision("history-only")
        .unwrap();
    assert!(!state.sessions.read().contains_key("history-only"));
    let mut search = make_cmd("search_session_history");
    search.session_id = "history-only".into();
    search.message = "中文".into();
    let response = parse_response(&handle_command_internal(&state, search));
    assert_eq!(response["success"], true);
    assert_eq!(response["data"]["matches"][0]["entryId"], "entry-1");
    let mut get = make_cmd("get_session_history_entry");
    get.session_id = "history-only".into();
    get.entry_id = "entry-1".into();
    let response = parse_response(&handle_command_internal(&state, get));
    assert_eq!(response["success"], true);
    assert_eq!(response["data"]["chunks"][0]["text"], "saved history 中文");
    assert!(!state.sessions.read().contains_key("history-only"));
    assert!(
        before
            == state
                .session_manager
                .session_revision("history-only")
                .unwrap()
    );
    let mut wrong = make_cmd("get_session_history_entry");
    wrong.entry_id = "entry-1".into();
    assert_eq!(
        parse_response(&handle_command_internal(&state, wrong))["success"],
        false
    );
    let mut empty = make_cmd("search_session_history");
    empty.session_id.clear();
    empty.message = "saved".into();
    assert_eq!(
        parse_response(&handle_command_internal(&state, empty))["success"],
        false
    );
}

#[test]
fn cross_session_history_search_dispatches_without_a_session() {
    let state = make_app_state();
    for (session, entry, timestamp) in [
        ("older", "e1", "2026-01-01T00:00:00Z"),
        ("newer", "e2", "2026-01-02T00:00:00Z"),
    ] {
        state
            .session_manager
            .storage()
            .unwrap()
            .replace(
                session,
                vec![serde_json::json!({
                    "id": entry, "type": "user", "role": "user",
                    "timestamp": timestamp, "content": format!("needle in {session}")
                })],
            )
            .unwrap();
    }
    // No session id at all: the command must be dispatched before session
    // resolution, exactly like the other history reads.
    let mut search = make_cmd("search_all_session_history");
    search.message = "needle".into();
    let response = parse_response(&handle_command_internal(&state, search));
    assert_eq!(response["success"], true, "{response}");
    let matches = response["data"]["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 2, "{response}");
    // Newest first, and every match says which session it came from.
    assert_eq!(matches[0]["sessionId"], "newer");
    assert_eq!(matches[0]["entryId"], "e2");
    assert_eq!(matches[1]["sessionId"], "older");
    assert!(response["data"]["scannedSessions"].as_i64().unwrap() >= 2);
    assert_eq!(response["data"]["truncated"], false);

    // The scan bound is applied, and the cut is reported rather than hidden.
    let mut bounded = make_cmd("search_all_session_history");
    bounded.message = "needle".into();
    bounded.max_sessions = Some(1);
    let response = parse_response(&handle_command_internal(&state, bounded));
    assert_eq!(response["success"], true, "{response}");
    assert_eq!(response["data"]["scannedSessions"], 1);
    assert_eq!(response["data"]["truncated"], true);

    // Out-of-range bounds are refused before any storage work.
    let mut too_many = make_cmd("search_all_session_history");
    too_many.message = "needle".into();
    too_many.max_sessions = Some(0);
    assert_eq!(
        parse_response(&handle_command_internal(&state, too_many))["success"],
        false
    );
}

#[test]
fn delete_session_fences_admission_and_reclaims_queued_snapshots() {
    let _home = TestHome::new();
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .runtime
        .begin(Some("run-active"), Some("request-active"))
        .unwrap();

    let mut queued = make_cmd("prompt");
    queued.message = "must be reclaimed".to_string();
    queued.busy_policy = "enqueue_if_busy".to_string();
    queued.requested_run_id = "run-queued".to_string();
    queued.client_request_id = "request-queued".to_string();
    assert_eq!(
        parse_response(&handle_command_internal(&state, queued))["success"],
        true
    );
    assert!(session
        .read()
        .scheduled_setting_summary("run-queued")
        .is_some());

    let deleting = parse_response(&handle_command_internal(&state, make_cmd("delete_session")));
    assert_eq!(deleting["success"], false);
    assert_eq!(deleting["error_code"], "deleting");
    assert_eq!(deleting["error_data"]["queued_cancelled"], 1);
    assert!(session.read().deleting);
    assert!(session.read().scheduler.queued().is_empty());
    assert!(session
        .read()
        .scheduled_setting_summary("run-queued")
        .is_none());

    let mut rejected = make_cmd("prompt");
    rejected.message = "too late".to_string();
    rejected.client_request_id = "request-too-late".to_string();
    let rejected = parse_response(&handle_command_internal(&state, rejected));
    assert_eq!(rejected["success"], false);
    assert_eq!(rejected["error_code"], "deleting");
}

#[test]
fn delete_idle_session_removes_the_live_runtime() {
    let _home = TestHome::new();
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    assert!(state.sessions.read().contains_key("default"));

    let response = parse_response(&handle_command_internal(&state, make_cmd("delete_session")));

    assert_eq!(response["success"], true);
    assert_eq!(response["data"]["deleted"], true);
    assert!(!state.sessions.read().contains_key("default"));
    assert!(session
        .read()
        .persistence
        .append(vec![crate::session::SessionEntry::new_assistant(
            serde_json::json!("late write"),
            vec![],
        )])
        .is_err());
}

/// Usage already recorded for a session must survive its deletion: the
/// cumulative ledger keeps the cost after the live session row is gone.
#[test]
fn deleted_session_usage_stays_in_the_cumulative_ledger() {
    let _home = TestHome::new();
    let state = make_app_state();
    let before = state.session_manager.storage_health().unwrap()["cumulativeCost"]
        .as_f64()
        .unwrap();
    state
        .session_manager
        .storage()
        .unwrap()
        .replace(
            "spend-then-delete",
            vec![
                serde_json::json!({
                    "id": "info",
                    "type": "session_info",
                    "timestamp": "2026-12-29T00:00:00Z",
                    "content": {"cwd": "/tmp", "model": "mock", "total_cost": 0.25}
                }),
                serde_json::json!({
                    "id": "user",
                    "type": "user",
                    "role": "user",
                    "timestamp": "2026-12-29T00:00:01Z",
                    "content": "charged"
                }),
            ],
        )
        .unwrap();
    let charged = state.session_manager.storage_health().unwrap()["cumulativeCost"]
        .as_f64()
        .unwrap();
    assert!(
        (charged - (before + 0.25)).abs() < 1e-9,
        "the recorded session cost enters the ledger: before={before}, charged={charged}"
    );

    let response = parse_response(&handle_command_internal(
        &state,
        make_cmd_for("delete_session", "spend-then-delete"),
    ));
    assert_eq!(response["success"], true, "{response}");
    assert!(!state.session_manager.contains("spend-then-delete").unwrap());

    let after = state.session_manager.storage_health().unwrap()["cumulativeCost"]
        .as_f64()
        .unwrap();
    assert!(
        (after - (before + 0.25)).abs() < 1e-9,
        "cumulative usage keeps a deleted session's cost: before={before}, after={after}"
    );
}

/// Deleting a session announces it on the global control-plane stream, so
/// clients mirroring the session list (desktop, paired phone) drop their copy
/// instead of showing a conversation the Agent can no longer load.
#[test]
fn delete_session_publishes_global_session_deleted() {
    let _home = TestHome::new();
    let state = make_app_state();
    let mut rx = state.control_plane.global_events_broadcaster().subscribe();

    let response = parse_response(&handle_command_internal(&state, make_cmd("delete_session")));
    assert_eq!(response["success"], true);

    // The instance owns this stream; inspect its session announcement. drain
    // until THIS session's announcement arrives.
    for _ in 0..64 {
        match rx.try_recv() {
            Ok(event)
                if event.event_type == "session_deleted" && event.data.contains("default") =>
            {
                let data: serde_json::Value = serde_json::from_str(&event.data).unwrap();
                assert_eq!(data["sessionId"], "default");
                return;
            }
            Ok(_) => continue,
            Err(tokio::sync::broadcast::error::TryRecvError::Empty) => {
                panic!("session_deleted was not published: delete_session must announce removals")
            }
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::TryRecvError::Closed) => {
                panic!("global broadcaster channel closed before session_deleted arrived")
            }
        }
    }
    panic!("session_deleted for default never arrived on the global stream");
}

/// A refused deletion (an active run is still draining) must NOT announce the
/// session as gone — clients would drop a conversation that still exists.
#[test]
fn refused_delete_session_does_not_announce_removal() {
    let state = make_app_state();
    // A session id unique to this test: the global stream is process-wide and
    // other tests broadcast their own announcements concurrently, so only an
    // event carrying THIS id could be ours.
    const ID: &str = "refuse-delete-announce";
    let created = parse_response(&handle_command_internal(
        &state,
        make_cmd_for("new_session", ID),
    ));
    assert_eq!(created["success"], true);
    let session = state.get_session(ID).unwrap();
    session
        .read()
        .runtime
        .begin(Some("run-active"), Some("request-active"))
        .unwrap();
    let mut rx = state.control_plane.global_events_broadcaster().subscribe();

    let response = parse_response(&handle_command_internal(
        &state,
        make_cmd_for("delete_session", ID),
    ));
    assert_eq!(response["success"], false);
    assert!(state.sessions.read().contains_key(ID));

    while let Ok(event) = rx.try_recv() {
        if event.event_type == "session_deleted" {
            assert!(
                !event.data.contains(ID),
                "a refused deletion announced the session as deleted"
            );
        }
    }
}

#[test]
fn delete_reclaims_taskless_persistence_degraded_session() {
    let _home = TestHome::new();
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    let lease = session
        .read()
        .runtime
        .begin(Some("run-degraded"), Some("request-degraded"))
        .unwrap();
    assert!(session
        .read()
        .runtime
        .mark_persistence_degraded(&lease, "disk full"));
    assert!(!session.read().runtime.has_owned_task());

    let response = parse_response(&handle_command_internal(&state, make_cmd("delete_session")));

    assert_eq!(response["success"], true);
    assert_eq!(response["data"]["deleted"], true);
    assert!(!state.sessions.read().contains_key("default"));
}

#[test]
fn shutdown_sets_flag() {
    let state = make_app_state();
    let cmd = make_cmd("shutdown");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert!(state
        .shutting_down
        .load(std::sync::atomic::Ordering::SeqCst));
}

#[test]
fn create_session_retains_the_constructor_owned_broadcaster() {
    let state = make_app_state();
    let session_id = "journal-rebind".to_string();

    let broadcaster = Arc::new(SseBroadcaster::new());
    let new_sess = ServerSession::new_with_queue_budget(
        session_id.clone(),
        Arc::new(tokio::sync::RwLock::new(Loop::new(
            Arc::new(EmptyProvider),
            "mock",
        ))),
        state.session_manager.clone(),
        &test_workspace(),
        broadcaster.clone(),
        ApprovalGate::default(),
        state.model_registry.clone(),
        state.queue_budget.clone(),
    );
    state.create_session(new_sess);

    let session_arc = {
        let sessions = state.sessions.read();
        sessions.get(&session_id).unwrap().clone()
    };
    let live_broadcaster = session_arc.read().broadcaster.clone();
    assert!(Arc::ptr_eq(&broadcaster, &live_broadcaster));
    live_broadcaster.start_run("run-j".to_string(), 1);
    live_broadcaster.broadcast(crate::rpc::SseEvent::new(
        "text_chunk",
        serde_json::json!({"text": "hello"}),
    ));
    live_broadcaster.broadcast(crate::rpc::SseEvent::new(
        "agent_end",
        serde_json::json!({}),
    ));

    assert!(state
        .session_manager
        .storage()
        .unwrap()
        .has_events(&session_id, "run-j")
        .unwrap());
}

#[test]
fn create_session_rejects_a_foreign_broadcaster_without_rebinding_it() {
    let state = make_app_state();
    let parent_broadcaster = state
        .get_session("default")
        .unwrap()
        .read()
        .broadcaster
        .clone();
    let child = ServerSession::new_with_queue_budget(
        "foreign-child".to_string(),
        Arc::new(tokio::sync::RwLock::new(Loop::new(
            Arc::new(EmptyProvider),
            "mock",
        ))),
        state.session_manager.clone(),
        &test_workspace(),
        parent_broadcaster.clone(),
        ApprovalGate::default(),
        state.model_registry.clone(),
        state.queue_budget.clone(),
    );
    state.create_session(child);

    let child_broadcaster = state
        .get_session("foreign-child")
        .unwrap()
        .read()
        .broadcaster
        .clone();
    assert!(!Arc::ptr_eq(&parent_broadcaster, &child_broadcaster));
    parent_broadcaster.broadcast(crate::rpc::SseEvent::new(
        "session_name_changed",
        serde_json::json!({"name": "parent"}),
    ));
    assert_eq!(
        parent_broadcaster
            .session_events_since(-1)
            .unwrap()
            .last()
            .unwrap()
            .session_id,
        "default"
    );
}

#[test]
fn list_sessions_returns_array() {
    let state = make_app_state();
    let cmd = make_cmd("list_sessions");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert!(resp["data"]["sessions"].is_array());
}

#[test]
fn list_session_ids_reports_all_files_including_corrupt() {
    let state = make_app_state();
    // Persist one real session.
    let mut session = crate::session::Session::new("/tmp", "mock");
    session
        .entries
        .push(crate::session::SessionEntry::session_info(
            serde_json::json!({"cwd": "/tmp", "model": "mock"}),
            "mock".to_string(),
            "low".to_string(),
        ));
    state.session_manager.save(&session).unwrap();
    // Drop a corrupt JSONL next to it — must STILL be reported as a live
    // session id (orphan cleanup depends on filename-only enumeration).
    let corrupt_id = "corrupt-session";
    state.session_manager.test_execute("INSERT INTO legacy_imports(session_id,status,fingerprint,error_kind) VALUES ('corrupt-session','skipped','synthetic','invalid_json');");

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("list_session_ids"),
    ));
    assert_eq!(resp["success"], true);
    let mut ids: Vec<String> = resp["data"]["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    ids.sort();
    let mut expected = vec![session.id.clone(), corrupt_id.to_string()];
    expected.sort();
    assert_eq!(ids, expected);
}

/// Audit item 1 contract: list_sessions rows carry canonical camelCase
/// keys AND the legacy snake_case spellings, with identical values, so
/// pre-migration clients keep working.
#[test]
fn list_sessions_emits_canonical_keys() {
    let state = make_app_state();
    // list_sessions reads persisted session summaries, so persist one —
    // the summary fields come from the session_info entry.
    let mut session = crate::session::Session::new("/tmp", "mock");
    session.name = "My session".to_string();
    session
        .entries
        .push(crate::session::SessionEntry::session_info(
            serde_json::json!({"cwd": "/tmp", "model": "mock", "session_name": "My session"}),
            "mock".to_string(),
            "low".to_string(),
        ));
    session.entries.push(crate::session::SessionEntry::new_user(
        "user",
        serde_json::json!("hello"),
    ));
    state.session_manager.save(&session).unwrap();

    let resp = parse_response(&handle_command_internal(&state, make_cmd("list_sessions")));
    assert_eq!(resp["success"], true);
    let sessions = resp["data"]["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    let entry = &sessions[0];
    assert!(!entry["id"].as_str().unwrap().is_empty());
    assert_eq!(entry["sessionName"], "My session");
    assert_eq!(entry["firstMessage"], "hello");
    for canonical in [
        "sessionName",
        "updatedAtMs",
        "createdAtMs",
        "parentSessionId",
        "firstMessage",
        "queryCount",
        "isStreaming",
    ] {
        assert!(entry.get(canonical).is_some(), "missing `{canonical}`");
    }
    // Creation is a real stamp, not a zero filler: the rail's order depends on it.
    assert!(
        entry["createdAtMs"].as_i64().unwrap() > 0,
        "createdAtMs must carry the session's creation time"
    );
    // Canonical only — no legacy snake_case aliases.
    for legacy in [
        "session_name",
        "updated_at",
        "created_at",
        "parent_session_id",
        "first_message",
        "query_count",
        "is_streaming",
    ] {
        assert!(
            entry.get(legacy).is_none(),
            "legacy `{legacy}` must be absent"
        );
    }
}

/// Audit item 1 contract: get_state carries canonical camelCase keys; the
/// one key whose spelling changed (`sessionName`) is additionally emitted
/// under its legacy `session_name` name for pre-migration clients.
#[test]
fn list_streaming_sessions_reports_only_streaming() {
    let state = make_app_state();
    let cmd = make_cmd("list_streaming_sessions");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(
        resp["data"]["sessionIds"].as_array().unwrap().len(),
        0,
        "nothing streams at startup"
    );

    state.sessions.read()["default"]
        .read()
        .is_streaming
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("list_streaming_sessions"),
    ));
    let ids = resp["data"]["sessionIds"].as_array().unwrap();
    assert_eq!(ids.len(), 1);
    assert_eq!(ids[0], "default");
}

#[test]
fn switch_session_validates_and_succeeds() {
    let state = make_app_state();

    let cmd = make_cmd_for("switch_session", "");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("No session selected"));

    let cmd = make_cmd_for("switch_session", "ghost");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"].as_str().unwrap().contains("not found"));

    let cmd = make_cmd_for("switch_session", "default");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["cancelled"], false);
}

#[test]
fn delete_session_requires_session_id() {
    let _home = TestHome::new();
    let state = make_app_state();
    let cmd = make_cmd_for("delete_session", "");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("No session selected to delete"));
}

#[test]
fn delete_session_reports_unremovable_disk_file() {
    let _home = TestHome::new();
    let state = make_app_state();
    save_via(
        &state,
        "ghost",
        "mock",
        vec![crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!("x"),
        )],
    );
    // Replace the JSONL file with a directory so remove_file fails.
    state.session_manager.test_execute("CREATE TRIGGER fail_delete BEFORE DELETE ON sessions BEGIN SELECT RAISE(ABORT, 'injected delete failure'); END;");

    let cmd = make_cmd_for("delete_session", "ghost");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "delete_failed");
}

// ── coverage batch 1: get_fork_messages ─────────────────────────────────

#[test]
fn get_fork_messages_unknown_session_returns_empty() {
    let state = make_app_state();
    let cmd = make_cmd_for("get_fork_messages", "ghost");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["messages"], serde_json::json!([]));
}

#[test]
fn get_fork_messages_extracts_first_text_block_only() {
    let state = make_app_state();
    let user_plain = crate::session::SessionEntry::new_user("user", serde_json::json!("plain"));
    let user_blocks = crate::session::SessionEntry::new_user(
        "user",
        serde_json::json!([
            {"type": "text", "text": "visible question"},
            {"type": "text", "text": "agent-injected attachment list"},
        ]),
    );
    let assistant =
        crate::session::SessionEntry::new_assistant(serde_json::json!("answer"), vec![]);
    save_via(
        &state,
        "fork-src",
        "mock",
        vec![user_plain, user_blocks, assistant],
    );

    let cmd = make_cmd_for("get_fork_messages", "fork-src");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let messages = resp["data"]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2, "only user entries are fork points");
    assert_eq!(messages[0]["blocks"][0]["text"], "plain");
    assert_eq!(messages[1]["blocks"][0]["text"], "visible question");
    assert!(messages[0]["createdAtMs"].is_i64());
}

#[test]
fn paged_history_reports_a_skipped_migration_as_unreadable() {
    // `contains` succeeds (the row exists) but the paged read refuses: the
    // session was recorded as a skipped legacy migration, so serving a page
    // would present an incomplete history as complete. Deterministic: the
    // marker row is written directly, the same way the importer writes it.
    let state = make_app_state();
    save_via(
        &state,
        "migrated-skip",
        "mock",
        vec![crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!("imported"),
        )],
    );
    state
        .session_manager
        .test_execute("INSERT INTO legacy_imports(session_id,status,fingerprint) VALUES('migrated-skip','skipped','hash')");

    let mut cmd = make_cmd("get_session_entries");
    cmd.session_id = "migrated-skip".into();
    cmd.offset = Some(0);
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false, "{resp}");
    assert_eq!(resp["error_code"], "session_history_unreadable");
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("Unable to load session history"));
    assert_eq!(resp["error_data"]["sessionId"], "migrated-skip");

    // Canonical history also rejects the unbounded compatibility read; it
    // cannot bypass the skipped-source protection with a whole-history call.
    let cmd = make_cmd_for("get_session_entries", "migrated-skip");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false, "{resp}");
    assert_eq!(resp["error_code"], "history_paging_required");
}

#[test]
fn repeated_paged_entry_reads_reuse_the_materialized_page() {
    // Repeating a bounded page returns identical values with fewer reader
    // handoffs, proving its bodies were served from the materialized cache.
    let state = make_app_state();
    save_via(
        &state,
        "cache-me",
        "mock",
        vec![
            crate::session::SessionEntry::new_user("user", serde_json::json!("缓存我")),
            crate::session::SessionEntry::new_assistant(serde_json::json!("cached"), vec![]),
        ],
    );

    let mut cmd = make_cmd_for("get_session_entries", "cache-me");
    cmd.offset = Some(0);
    let store = state.session_manager.storage().unwrap();
    let before = store.db.metrics()["readerJob"]["count"].as_u64().unwrap();
    let first = parse_response(&handle_command_internal(&state, cmd.clone()));
    let first_jobs = store.db.metrics()["readerJob"]["count"].as_u64().unwrap() - before;
    assert_eq!(first["success"], true, "{first}");
    assert!(!first["data"]["entries"].as_array().unwrap().is_empty());
    let before = store.db.metrics()["readerJob"]["count"].as_u64().unwrap();
    let second = parse_response(&handle_command_internal(&state, cmd));
    let repeated_jobs = store.db.metrics()["readerJob"]["count"].as_u64().unwrap() - before;
    assert_eq!(second["data"], first["data"]);
    assert!(
        repeated_jobs < first_jobs,
        "a repeated page must avoid body materialization ({first_jobs} -> {repeated_jobs})"
    );
}

#[test]
fn get_fork_messages_handles_legacy_bare_string_content() {
    let state = make_app_state();
    // A pre-block-array journal stored user content as a bare string. The
    // save path canonicalizes string content to a block array, so this legacy
    // shape is written directly to disk to exercise the fallback branch.
    state.session_manager.storage().unwrap().replace("legacy-src", vec![serde_json::json!({"id":"legacy-user-1","type":"user","role":"user","content":"plain legacy text","timestamp":"2024-01-01T00:00:00Z"})]).unwrap();

    let cmd = make_cmd_for("get_fork_messages", "legacy-src");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let messages = resp["data"]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["blocks"][0]["text"], "plain legacy text");
}

// ── coverage batch 1: get_fork_entries ─────────────────────────────────

/// The picker's own list: every question *and* every answer, in transcript
/// order, with the role the surface labels the row by.
#[test]
fn get_fork_entries_lists_questions_and_answers() {
    let state = make_app_state();
    let user = crate::session::SessionEntry::new_user(
        "user",
        serde_json::json!([
            {"type": "text", "text": "why does it fail?"},
            {"type": "text", "text": "agent-injected attachment list"},
        ]),
    );
    let assistant = crate::session::SessionEntry::new_assistant(
        serde_json::json!("because the loop advanced first"),
        vec![],
    );
    // A tool result and a report-less assistant step are steps of a reply, not
    // messages a reader branches at: neither is listed.
    let tool = crate::session::SessionEntry::new_tool("call-1", "file body");
    let tool_only = crate::session::SessionEntry::new_assistant(serde_json::json!([]), vec![]);
    save_via(
        &state,
        "pick-src",
        "mock",
        vec![user, assistant, tool, tool_only],
    );

    let cmd = make_cmd_for("get_fork_entries", "pick-src");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true, "{resp}");
    let entries = resp["data"]["entries"].as_array().unwrap();
    let listed: Vec<_> = entries
        .iter()
        .map(|entry| {
            (
                entry["role"].as_str().unwrap().to_string(),
                entry["blocks"][0]["text"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        vec![
            ("user".to_string(), "why does it fail?".to_string()),
            (
                "assistant".to_string(),
                "because the loop advanced first".to_string()
            ),
        ]
    );
    assert!(!entries[0]["id"].as_str().unwrap().is_empty());
    assert!(entries[0]["createdAtMs"].is_i64());
}

#[test]
fn get_fork_entries_unknown_session_returns_empty() {
    let state = make_app_state();
    let cmd = make_cmd_for("get_fork_entries", "ghost");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["entries"], serde_json::json!([]));
}

/// A run that is still writing is not a fork point: its entries have no answer
/// to stop at yet, so the newest message the picker offers is the prompt that
/// started it. Settling the run puts its reply back on the list.
#[test]
fn get_fork_entries_stops_before_the_run_that_is_still_writing() {
    let state = make_app_state();
    let question = crate::session::SessionEntry::new_user("user", serde_json::json!("first"));
    let answer = crate::session::SessionEntry::new_assistant(serde_json::json!("done"), vec![]);
    let live_prompt = crate::session::SessionEntry::new_user("user", serde_json::json!("and now?"));
    let live_start = crate::session::SessionEntry::run_started("run-2", 1);
    let half_written =
        crate::session::SessionEntry::new_assistant(serde_json::json!("half an ans"), vec![]);
    save_via(
        &state,
        "live-src",
        "mock",
        vec![
            question,
            answer,
            live_prompt,
            live_start,
            half_written.clone(),
        ],
    );

    let texts = |state: &crate::rpc::AppState| -> Vec<String> {
        let cmd = make_cmd_for("get_fork_entries", "live-src");
        let resp = parse_response(&handle_command_internal(state, cmd));
        resp["data"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["blocks"][0]["text"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(texts(&state), vec!["first", "done", "and now?"]);

    // The run's terminal marker settles it, and the answer joins the list.
    let mut settled = vec![half_written];
    settled.push(crate::session::SessionEntry::run_terminal(
        "run-2",
        "completed",
        10,
        20,
        None,
    ));
    let existing = state.session_manager.load("live-src").unwrap().entries;
    let mut entries = existing;
    entries.extend(settled);
    save_via(&state, "live-src", "mock", entries);
    assert_eq!(
        texts(&state),
        vec!["first", "done", "and now?", "half an ans"]
    );
}

// ── coverage batch 1: new_session variants ──────────────────────────────

#[test]
fn new_session_generates_id_and_registers() {
    let state = make_app_state();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("new_session")));
    assert_eq!(resp["success"], true);
    let new_id = resp["data"]["sessionId"].as_str().unwrap();
    assert!(!new_id.is_empty());
    assert!(state.get_session(new_id).is_some());
}

#[test]
fn new_session_is_present_and_reloadable_before_its_first_prompt() {
    let state = make_app_state();
    // The level is validated against the model's declared list: register one
    // that offers `low` so this test exercises an explicit non-default level.
    state
        .model_registry
        .write()
        .test_insert(crate::models::Model {
            id: "levels-ok".into(),
            provider: "test".into(),
            api: "openai-completions".into(),
            thinking_levels: vec!["low".to_string()],
            ..Default::default()
        });
    let mut command = make_cmd_for("new_session", "first-hello");
    command.cwd = state.welcome_cwd.clone();
    command.created_by = "desktop".into();
    command.creator_id = "desktop-device".into();
    command.model_id = "test/levels-ok".into();
    command.level = "low".into();
    command.system_prompt = "Keep answers brief.".into();
    let response = parse_response(&handle_command_internal(&state, command));
    assert_eq!(response["success"], true, "{response}");

    let mut presence = make_cmd("get_session_presence");
    presence.session_ids = vec!["first-hello".into()];
    let response = parse_response(&handle_command_internal(&state, presence));
    assert_eq!(response["success"], true, "{response}");
    assert_eq!(response["data"]["sessions"][0]["status"], "present");

    // Read through a new manager, without relying on the live session map.
    let manager = crate::session::Manager::new(state.session_manager.dir.clone());
    let saved = manager.load("first-hello").unwrap();
    assert_eq!(saved.entries.len(), 1);
    assert_eq!(saved.entries[0].entry_type, "session_info");
    let info = saved.get_session_info().unwrap();
    assert_eq!(info["cwd"], state.welcome_cwd);
    assert_eq!(info["thinking_level"], "low");
    assert_eq!(info["created_by"], "desktop");
    assert_eq!(info["creator_id"], "desktop-device");
    assert_eq!(info["append_system_prompt"], "Keep answers brief.");
}

#[test]
fn new_session_does_not_register_or_announce_a_failed_save() {
    let state = make_app_state();
    let mut events = state.control_plane.global_events_broadcaster().subscribe();
    state
        .session_manager
        .fail_saves_remaining
        .store(1, std::sync::atomic::Ordering::Release);
    let response = parse_response(&handle_command_internal(
        &state,
        make_cmd_for("new_session", "failed-creation"),
    ));
    assert_eq!(response["success"], false, "{response}");
    assert_eq!(response["error_code"], "session_storage_unavailable");
    assert!(!state.sessions.read().contains_key("failed-creation"));
    assert!(!state.session_manager.contains("failed-creation").unwrap());
    assert!(matches!(
        events.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
}

#[test]
fn new_session_cannot_recreate_an_explicitly_deleted_identity() {
    let state = make_app_state();
    state.session_manager.delete("deleted-creation").unwrap();
    let response = parse_response(&handle_command_internal(
        &state,
        make_cmd_for("new_session", "deleted-creation"),
    ));
    assert_eq!(response["success"], false, "{response}");
    assert!(!state.sessions.read().contains_key("deleted-creation"));
    let presence = state
        .session_manager
        .session_presence(&["deleted-creation".into()])
        .unwrap();
    assert_eq!(presence["sessions"][0]["status"], "deleted");
}

#[test]
fn new_session_reports_a_model_the_protocol_layer_cannot_build() {
    // `set_model` validates a *resolvable* model's protocol shape before it
    // publishes the identity, so a model the registry knows but the protocol
    // layer cannot build makes it fail — the only way to reach the two "could
    // not sync … loop model" warnings. Both are non-fatal by design: the session
    // is still created, which is what the assertions below check.
    let state = make_app_state();
    *state.model_registry.write() = crate::models::Registry::from_models_and_auth(
        vec![crate::models::Model {
            id: "bad".to_string(),
            provider: "test".to_string(),
            api: "no-such-protocol".to_string(),
            api_key: "sk-test".to_string(),
            output: vec!["text".into()],
            context_window: 32_000,
            max_tokens: 1_000,
            ..Default::default()
        }],
        "{}",
    );
    // Precondition: the model resolves, so `set_model` gets far enough to
    // validate the protocol rather than stopping at "unknown model" (the other
    // failure arm, which is already covered).
    assert!(state.model_registry.read().resolve("test/bad").is_some());

    let mut cmd = make_cmd_for("new_session", "ns-bad-protocol");
    cmd.model_id = "test/bad".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(
        resp["success"], true,
        "an unusable model must not block creation"
    );
    assert_eq!(resp["data"]["sessionId"], "ns-bad-protocol");
    let session = state.get_session("ns-bad-protocol").unwrap();
    assert_eq!(
        session.read().model,
        "test/bad",
        "the requested identity is recorded even when its client cannot be built"
    );
}

#[test]
fn new_session_honors_explicit_id_cwd_model_level_and_provenance() {
    let state = make_app_state();
    let mut cmd = make_cmd_for("new_session", "ns-explicit");
    cmd.cwd = "/tmp/some-workspace/ ".to_string();
    cmd.model_id = "explicit/model".to_string();
    cmd.level = "low".to_string();
    cmd.created_by = "gui".to_string();
    cmd.creator_id = "desktop-creator-1".to_string();
    cmd.source_meta = "{\"thread\":\"t1\"}".to_string();
    cmd.parent_session = "parent-1".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["sessionId"], "ns-explicit");
    let session = state.get_session("ns-explicit").unwrap();
    let sess = session.read();
    assert_eq!(sess.created_by, "gui");
    assert_eq!(sess.creator_id, "desktop-creator-1");
    assert_eq!(sess.source_meta, serde_json::json!({"thread": "t1"}));
    assert_eq!(sess.parent_session_id, "parent-1");
    assert_eq!(sess.model, "explicit/model");
    assert_eq!(sess.thinking_level, "low");
    assert_eq!(sess.cwd, "/tmp/some-workspace");
}

/// A sub-session must not outrank the session that created it.
///
/// The settings default for a fresh session is `all`, so before this a parent
/// running approval-gated (`workspace`) or with its tools denied (`none`) that
/// delegated minted a child with full tool access — the user's gate bypassed by
/// the act of splitting the work. Measured on this machine: a supervisor at
/// `workspace` had workers at `all`.
#[test]
fn a_sub_session_inherits_its_parents_tool_permission() {
    let state = make_app_state();

    for level in ["workspace", "none"] {
        let root_id = format!("perm-root-{level}");
        let child_id = format!("perm-child-{level}");
        let resp = parse_response(&handle_command_internal(
            &state,
            make_cmd_for("new_session", &root_id),
        ));
        assert_eq!(resp["success"], true, "{resp}");
        state
            .get_session(&root_id)
            .unwrap()
            .write()
            .set_permission_level(level);

        let mut child = make_cmd_for("new_session", &child_id);
        child.parent_session = root_id.clone();
        let resp = parse_response(&handle_command_internal(&state, child));
        assert_eq!(resp["success"], true, "{resp}");
        assert_eq!(
            state
                .get_session(&child_id)
                .unwrap()
                .read()
                .get_permission_level(),
            level,
            "a child of a {level}-level session must not start with more access"
        );

        // A root keeps the settings default: inheritance is lineage only.
        let sibling_id = format!("perm-sibling-{level}");
        let resp = parse_response(&handle_command_internal(
            &state,
            make_cmd_for("new_session", &sibling_id),
        ));
        assert_eq!(resp["success"], true, "{resp}");
        assert_eq!(
            state
                .get_session(&sibling_id)
                .unwrap()
                .read()
                .get_permission_level(),
            "all"
        );
    }
}

/// Permission is runtime state, not part of `session_info`: a parent that is
/// only on disk has no level to hand down, so the child keeps the settings
/// default instead of the inheritance inventing one.
#[test]
fn a_sub_session_of_a_disk_only_parent_keeps_the_default_permission() {
    let state = make_app_state();
    let info = crate::session::SessionEntry::session_info(
        serde_json::json!({
            "cwd": state.welcome_cwd,
            "model": "mock",
        }),
        "mock".to_string(),
        "low".to_string(),
    );
    let snapshot = crate::session::Session::snapshot(
        "disk-parent".to_string(),
        state.welcome_cwd.clone(),
        "mock".to_string(),
        String::new(),
        String::new(),
        vec![info],
    );
    state.session_manager.save(&snapshot).unwrap();
    assert!(
        !state.sessions.read().contains_key("disk-parent"),
        "the test is only meaningful while the parent is not live"
    );

    let mut cmd = make_cmd_for("new_session", "disk-parent-child");
    cmd.parent_session = "disk-parent".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(
        state
            .get_session("disk-parent-child")
            .unwrap()
            .read()
            .get_permission_level(),
        "all"
    );
}

/// Delegation is one jump deep: a session that already has a parent cannot
/// become a parent. Without this an agent can spawn an agent that spawns an
/// agent, and each level re-summarises the level below until the top session can
/// no longer tell what was actually done.
#[test]
fn a_session_at_the_lineage_limit_cannot_be_a_parent() {
    let state = make_app_state();

    // root -> child is the allowed jump (the root has no parent).
    let mut child = make_cmd_for("new_session", "lineage-child");
    child.parent_session = "lineage-root".to_string();
    let resp = parse_response(&handle_command_internal(&state, child));
    assert_eq!(resp["success"], true, "{resp}");

    // child -> grandchild is not.
    let mut grandchild = make_cmd_for("new_session", "lineage-grandchild");
    grandchild.parent_session = "lineage-child".to_string();
    let resp = parse_response(&handle_command_internal(&state, grandchild));
    assert_eq!(resp["success"], false, "{resp}");
    assert!(
        resp["error"].as_str().unwrap_or_default().contains("depth"),
        "the refusal must name the reason: {resp}"
    );
    assert!(
        state.get_session("lineage-grandchild").is_none(),
        "a refused child must not be left behind as a session"
    );
}

/// The limit is a lineage fact, not a live-session fact: after a restart the
/// parent is only on disk, and the chain must still be refused.
#[test]
fn the_lineage_limit_reads_a_parent_that_is_only_on_disk() {
    let state = make_app_state();
    let info = crate::session::SessionEntry::session_info(
        serde_json::json!({
            "cwd": state.welcome_cwd,
            "model": "mock",
            "parent_session_id": "disk-root",
        }),
        "mock".to_string(),
        "low".to_string(),
    );
    let snapshot = crate::session::Session::snapshot(
        "disk-child".to_string(),
        state.welcome_cwd.clone(),
        "mock".to_string(),
        String::new(),
        "disk-root".to_string(),
        vec![info],
    );
    state.session_manager.save(&snapshot).unwrap();
    assert!(
        !state.sessions.read().contains_key("disk-child"),
        "the test is only meaningful while the parent is not live"
    );

    let mut cmd = make_cmd_for("new_session", "disk-grandchild");
    cmd.parent_session = "disk-child".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false, "{resp}");
}

#[test]
fn new_session_accepts_an_initial_system_prompt_append() {
    let state = make_app_state();
    let mut cmd = make_cmd_for("new_session", "ns-append");
    cmd.system_prompt = "Always answer in haiku.".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let session = state.get_session("ns-append").unwrap();
    assert_eq!(
        session.read().append_system_prompt,
        "Always answer in haiku."
    );

    // The created session's rules are live before its first run: the prompt a
    // run would build already carries them.
    assert!(session
        .read()
        .current_system_prompt()
        .contains("Always answer in haiku."));

    // No value → no append (not an empty-string rule that would add a blank
    // section to every prompt).
    let cmd2 = make_cmd_for("new_session", "ns-no-append");
    parse_response(&handle_command_internal(&state, cmd2));
    let sess2 = state.get_session("ns-no-append").unwrap();
    assert_eq!(sess2.read().append_system_prompt, "");
}

#[test]
fn new_session_accepts_initial_human_readable_title() {
    let state = make_app_state();
    let mut cmd = make_cmd_for("new_session", "ns-titled");
    cmd.name = "把 readme 更新成中文".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let session = state.get_session("ns-titled").unwrap();
    assert_eq!(session.read().session_name(), "把 readme 更新成中文");

    // No name → default empty (clients derive a display name later).
    let cmd2 = make_cmd_for("new_session", "ns-untitled");
    let resp2 = parse_response(&handle_command_internal(&state, cmd2));
    assert_eq!(resp2["success"], true);
    let sess2 = state.get_session("ns-untitled").unwrap();
    assert_eq!(sess2.read().session_name(), "");
}

#[test]
fn new_session_legacy_provenance_via_custom_instructions() {
    let state = make_app_state();
    let mut cmd = make_cmd_for("new_session", "ns-legacy");
    cmd.custom_instructions = r#"{"createdBy":"mobile","sourceMeta":{"chat":"c1"}}"#.to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let session = state.get_session("ns-legacy").unwrap();
    let sess = session.read();
    assert_eq!(sess.created_by, "mobile");
    assert_eq!(sess.source_meta, serde_json::json!({"chat": "c1"}));
}

#[test]
fn new_session_restores_entries_from_disk() {
    let state = make_app_state();
    save_via(
        &state,
        "ns-restore",
        "mock",
        vec![
            crate::session::SessionEntry::session_info(
                serde_json::json!({"cwd": state.welcome_cwd, "model": "disk/model-x"}),
                "disk/model-x".to_string(),
                "low".to_string(),
            ),
            crate::session::SessionEntry::new_user("user", serde_json::json!("restored hi")),
            crate::session::SessionEntry::new_assistant(
                serde_json::json!("restored reply"),
                vec![],
            ),
        ],
    );
    let cmd = make_cmd_for("new_session", "ns-restore");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let session = state.get_session("ns-restore").unwrap();
    let sess = session.read();
    assert_eq!(sess.model, "disk/model-x");
    assert_eq!(sess.messages.read().len(), 2);
}

// ── coverage batch 1: get_session_entries ───────────────────────────────

#[test]
fn get_session_entries_empty_for_unknown_live_session() {
    let state = make_app_state();
    // "default" is live but has nothing on disk.
    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("get_session_entries"),
    ));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["entries"], serde_json::json!([]));
}

#[test]
fn get_session_entries_renders_roles_and_run_stats() {
    let state = make_app_state();
    let info_old = crate::session::SessionEntry::session_info(
        serde_json::json!({"cwd": "old", "model": "mock", "session_name": "old"}),
        "mock".to_string(),
        "low".to_string(),
    );
    let mut user = crate::session::SessionEntry::new_user(
        "user",
        serde_json::json!([
            {"type": "text", "text": "question"},
            {"type": "text", "text": "attachment paths"},
        ]),
    );
    user.meta = Some(serde_json::json!({"run_id": "run-1"}));
    let mut assistant = crate::session::SessionEntry::new_assistant(
        serde_json::json!([{"type": "text", "text": "answer"}]),
        vec![],
    );
    assistant.thinking = "deep thought".to_string();
    let mut tool = crate::session::SessionEntry::new_tool("call-1", "tool output");
    tool.content = Some(serde_json::json!( [{
        "type": "tool_result",
        "tool_call_id": "call-1",
        "content": "tool output",
        "is_error": false
    }]));
    // A failing call alongside it: `is_error: true` is the only value that says
    // anything, so it must survive where `false` is omitted. Without this the
    // success assertion below would also pass if the flag were dropped always.
    let mut failing_tool = crate::session::SessionEntry::new_tool("call-2", "boom");
    failing_tool.content = Some(serde_json::json!( [{
        "type": "tool_result",
        "tool_call_id": "call-2",
        "content": "boom",
        "is_error": true
    }]));
    let terminal = crate::session::SessionEntry::run_terminal(
        "run-1",
        crate::session::RUN_STATE_COMPLETED,
        42,
        1500,
        None,
    );
    let info_new = crate::session::SessionEntry::session_info(
        serde_json::json!({"cwd": "new", "model": "mock", "session_name": "fresh"}),
        "mock".to_string(),
        "xhigh".to_string(),
    );
    save_via(
        &state,
        "default",
        "mock",
        vec![
            info_old,
            user,
            assistant,
            tool,
            failing_tool,
            terminal,
            info_new,
        ],
    );

    let resp = parse_response(&handle_command_internal(&state, {
        let mut command = make_cmd("get_session_entries");
        command.offset = Some(0);
        command
    }));
    assert_eq!(resp["success"], true);
    let entries = resp["data"]["entries"].as_array().unwrap();
    // session_info (deduped to one), user, assistant, tool, failing tool.
    assert_eq!(entries.len(), 5);
    let info = &entries[0];
    assert_eq!(info["session"]["sessionName"], "fresh");
    let user_entry = &entries[1];
    assert_eq!(user_entry["blocks"][0]["text"], "question");
    assert_eq!(user_entry["run"]["status"], "completed");
    assert_eq!(user_entry["run"]["durationMs"], 1500);
    let assistant_entry = &entries[2];
    assert_eq!(assistant_entry["blocks"][1]["text"], "answer");
    assert_eq!(assistant_entry["blocks"][0]["text"], "deep thought");
    assert_eq!(assistant_entry["usage"]["outputTokens"], 42);
    assert_eq!(assistant_entry["run"]["durationMs"], 1500);
    let tool_entry = &entries[3];
    assert_eq!(tool_entry["blocks"][0]["text"], "tool output");
    assert_eq!(tool_entry["blocks"][0]["toolCallId"], "call-1");
    // A successful result carries no flag: every consumer reads an absent
    // `isError` as "not an error", so writing `false` on each of them was dead
    // weight. The failing call below is what keeps that from being vacuous.
    assert!(
        tool_entry["blocks"][0].get("isError").is_none(),
        "a successful tool result sends no isError: {}",
        tool_entry["blocks"][0]
    );
    let failing_entry = &entries[4];
    assert_eq!(failing_entry["blocks"][0]["toolCallId"], "call-2");
    assert_eq!(failing_entry["blocks"][0]["isError"], true);
}

#[test]
fn get_session_entries_projects_replyless_failure_onto_canonical_user_entry() {
    let state = make_app_state();
    let mut user = crate::session::SessionEntry::new_user("user", serde_json::json!("question"));
    user.meta = Some(serde_json::json!({"run_id": "run-failed"}));
    let terminal = crate::session::SessionEntry::run_terminal(
        "run-failed",
        crate::session::RUN_STATE_ERROR,
        0,
        25,
        Some("authentication failed"),
    );
    save_via(&state, "default", "mock", vec![user, terminal]);

    let resp = parse_response(&handle_command_internal(&state, {
        let mut command = make_cmd("get_session_entries");
        command.offset = Some(0);
        command
    }));
    let entry = &resp["data"]["entries"][0];
    assert_eq!(entry["runId"], "run-failed");
    assert_eq!(entry["run"]["status"], "failed");
    assert_eq!(entry["run"]["error"], "authentication failed");
    assert_eq!(entry["run"]["durationMs"], 25);
}

#[test]
fn get_session_entries_reports_a_corrupt_persisted_history() {
    let state = make_app_state();
    save_via(
        &state,
        "default",
        "mock",
        vec![crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!("question"),
        )],
    );
    state
        .session_manager
        .test_execute("UPDATE entries SET metadata_json='{\"timestamp\":false}'; UPDATE sessions SET revision=revision+1;");

    let response = parse_response(&handle_command_internal(&state, {
        let mut command = make_cmd("get_session_entries");
        command.offset = Some(0);
        command
    }));
    assert_eq!(response["success"], false);
    assert_eq!(response["error_code"], "session_history_unreadable");
    assert!(response["error"]
        .as_str()
        .is_some_and(|error| error.contains("Unable to load session history")));
}

#[test]
fn get_session_entries_covers_compaction_billed_deltas_and_empty_info() {
    let state = make_app_state();
    // A session_info with no content exercises the `if let Some(content)`
    // false branch in the run-stats scan (a corrupted/legacy metadata entry).
    let mut info_no_content = crate::session::SessionEntry::session_info(
        serde_json::json!({}),
        "mock".to_string(),
        "low".to_string(),
    );
    info_no_content.content = None;
    // A billed-usage snapshot: tokens_in / tokens_cache_r feed the per-run
    // deltas surfaced on the final assistant entry.
    let info_billed = crate::session::SessionEntry::session_info(
        serde_json::json!({"tokens_in": 100, "tokens_cache_r": 50}),
        "mock".to_string(),
        "low".to_string(),
    );
    let assistant = crate::session::SessionEntry::new_assistant(
        serde_json::json!([{"type": "text", "text": "answer"}]),
        vec![],
    );
    let terminal = crate::session::SessionEntry::run_terminal(
        "run-1",
        crate::session::RUN_STATE_COMPLETED,
        42,
        1500,
        None,
    );
    let mut compaction = crate::session::SessionEntry::new_user("user", serde_json::json!(null));
    compaction.entry_type = crate::session::ENTRY_TYPE_COMPACTION.to_string();
    compaction.role = "system".to_string();
    compaction.content = Some(serde_json::json!({"checkpoint_id": "cp-1"}));

    save_via(
        &state,
        "default",
        "mock",
        vec![
            info_no_content,
            info_billed,
            assistant,
            terminal,
            compaction,
        ],
    );

    let resp = parse_response(&handle_command_internal(&state, {
        let mut command = make_cmd("get_session_entries");
        command.offset = Some(0);
        command
    }));
    assert_eq!(resp["success"], true);
    let entries = resp["data"]["entries"].as_array().unwrap();

    // The assistant entry carries the billed-usage deltas (100 in / 50 cache)
    // derived from the session_info counters.
    let assistant_entry = entries.iter().find(|e| e["kind"] == "assistant").unwrap();
    assert_eq!(assistant_entry["usage"]["outputTokens"], 42);
    assert_eq!(assistant_entry["run"]["durationMs"], 1500);
    assert_eq!(assistant_entry["usage"]["inputTokens"], 100);
    assert_eq!(assistant_entry["usage"]["cacheReadTokens"], 50);

    // The compaction entry keeps its raw checkpoint content and clears the
    // display text.
    let compaction_entry = entries
        .iter()
        .find(|e| e["kind"] == crate::session::ENTRY_TYPE_COMPACTION)
        .unwrap();
    assert_eq!(compaction_entry["blocks"], serde_json::json!([]));
    assert_eq!(compaction_entry["checkpoint"]["checkpointId"], "cp-1");
}

#[test]
fn get_session_entries_marks_failed_tool_result_is_error() {
    let state = make_app_state();
    let info = crate::session::SessionEntry::session_info(
        serde_json::json!({"cwd": "ws", "model": "mock", "session_name": "failed tool"}),
        "mock".to_string(),
        "low".to_string(),
    );
    let assistant = crate::session::agent_message_to_entry(&crate::types::AgentMessage {
        role: "assistant".into(),
        content: vec![crate::types::ContentBlock::tool_call(
            "call-1",
            "shell",
            serde_json::json!({"command": "cargo build"}),
            Default::default(),
        )],
        ..Default::default()
    });
    let failed = crate::session::agent_message_to_entry(&crate::types::AgentMessage {
        role: "tool".into(),
        content: vec![crate::types::ContentBlock::tool_result(
            "call-1",
            "error[E0308]: mismatched types\n[exit: 101]",
            true,
        )],
        name: "shell".into(),
        ..Default::default()
    });
    save_via(&state, "default", "mock", vec![info, assistant, failed]);

    let resp = parse_response(&handle_command_internal(&state, {
        let mut command = make_cmd("get_session_entries");
        command.offset = Some(0);
        command
    }));
    assert_eq!(resp["success"], true);
    let entries = resp["data"]["entries"].as_array().unwrap();
    let tool = entries.iter().find(|e| e["kind"] == "tool").unwrap();
    assert_eq!(tool["blocks"][0]["kind"], "tool_result");
    assert_eq!(tool["blocks"][0]["toolCallId"], "call-1");
    assert_eq!(tool["blocks"][0]["isError"], true);
}

#[test]
fn canonical_session_entries_require_a_page_cursor() {
    let state = make_legacy_app_state();
    let entries = (0..5)
        .map(|i| crate::session::SessionEntry::new_user("user", serde_json::json!(format!("q{i}"))))
        .collect();
    save_via(&state, "default", "mock", entries);

    let mut first_cmd = make_cmd("get_session_entries");
    first_cmd.offset = Some(0);
    first_cmd.limit = Some(2);
    let first = parse_response(&handle_command_internal(&state, first_cmd));
    assert_eq!(first["data"]["entries"].as_array().unwrap().len(), 2);
    assert_eq!(first["data"]["hasMore"], true);
    assert_eq!(first["data"]["nextOffset"], 2);
    let version = state
        .session_manager
        .session_revision("default")
        .expect("session version");
    assert!(
        state
            .session_manager
            .cached_display_projection("default", &version)
            .is_none(),
        "paged reads must not populate the full-history cache"
    );

    let mut second_cmd = make_cmd("get_session_entries");
    second_cmd.offset = Some(2);
    second_cmd.limit = Some(2);
    let second = parse_response(&handle_command_internal(&state, second_cmd));
    assert_eq!(second["data"]["entries"].as_array().unwrap().len(), 2);
    assert_eq!(second["data"]["nextOffset"], 4);
    assert!(state
        .session_manager
        .cached_display_projection("default", &version)
        .is_none());

    let legacy = parse_response(&handle_command_internal(
        &state,
        make_cmd("get_session_entries"),
    ));
    assert_eq!(legacy["success"], false);
    assert_eq!(legacy["error_code"], "history_paging_required");
    let mut tail = make_cmd("get_session_entries");
    tail.offset = Some(4);
    tail.limit = Some(2);
    let tail = parse_response(&handle_command_internal(&state, tail));
    assert_eq!(tail["data"]["entries"].as_array().unwrap().len(), 1);
    assert_eq!(tail["data"]["hasMore"], false);

    save_via(
        &state,
        "default",
        "mock",
        vec![crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!("replacement"),
        )],
    );
    assert!(state
        .session_manager
        .cached_display_projection("default", &version)
        .is_none());
}

#[test]
fn cold_history_and_state_do_not_restore_model_context() {
    let state = make_app_state();
    save_via(
        &state,
        "cold-indexed",
        "mock",
        vec![
            crate::session::SessionEntry::new_user("user", serde_json::json!("older")),
            crate::session::SessionEntry::new_assistant(
                serde_json::json!("large synthetic body"),
                Vec::new(),
            ),
            crate::session::SessionEntry::new_user("user", serde_json::json!("latest")),
        ],
    );
    state.sessions.write().remove("cold-indexed");
    state.session_manager.test_execute(
        "UPDATE entries SET metadata_json='{\"timestamp\":false}' WHERE session_id='cold-indexed' AND position=1",
    );
    let mut cmd = make_cmd("get_session_entries");
    cmd.session_id = "cold-indexed".into();
    cmd.before = Some(i64::MAX);
    cmd.limit = Some(1);
    let response = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(response["success"], true);
    assert!(!state.sessions.read().contains_key("cold-indexed"));
    let mut cmd = make_cmd("get_state");
    cmd.session_id = "cold-indexed".into();
    let response = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(response["success"], true);
    let session = state.get_session("cold-indexed").unwrap();
    assert!(!session.read().history_loaded);
    // Context-dependent operations must fail truthfully on corruption, never
    // continue with the empty vector from metadata-only initialization.
    assert!(session.write().ensure_history_loaded().is_err());
    assert!(!session.read().history_loaded);
}

#[test]
fn get_session_entries_pages_backward_by_user_exchange() {
    let state = make_app_state();
    let mut entries = Vec::new();
    for i in 0..5 {
        entries.push(crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!(format!("q{i}")),
        ));
        entries.push(crate::session::SessionEntry::new_assistant(
            serde_json::json!(format!("a{i}")),
            vec![],
        ));
    }
    save_via(&state, "default", "mock", entries);

    let mut latest_cmd = make_cmd("get_session_entries");
    latest_cmd.before = Some(i64::MAX);
    latest_cmd.limit = Some(2);
    let latest = parse_response(&handle_command_internal(&state, latest_cmd));
    let latest_entries = latest["data"]["entries"].as_array().unwrap();
    assert_eq!(latest_entries.len(), 4);
    assert_eq!(latest_entries[0]["blocks"][0]["text"], "q3");
    assert_eq!(latest_entries[3]["blocks"][0]["text"], "a4");
    assert_eq!(latest["data"]["hasMore"], true);
    assert_eq!(latest["data"]["nextOffset"], 6);

    let mut older_cmd = make_cmd("get_session_entries");
    older_cmd.before = Some(6);
    older_cmd.limit = Some(2);
    let older = parse_response(&handle_command_internal(&state, older_cmd));
    let older_entries = older["data"]["entries"].as_array().unwrap();
    assert_eq!(older_entries.len(), 4);
    assert_eq!(older_entries[0]["blocks"][0]["text"], "q1");
    assert_eq!(older_entries[3]["blocks"][0]["text"], "a2");
    assert_eq!(older["data"]["nextOffset"], 2);
}

// ── coverage batch 1: fork / clone ──────────────────────────────────────

#[test]
fn fork_requires_entry_id() {
    let state = make_app_state();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("fork")));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("No message selected"));
}

#[test]
fn fork_fails_when_parent_not_on_disk() {
    let state = make_app_state();
    let mut cmd = make_cmd("fork");
    cmd.entry_id = "entry-1".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("not found on disk"));
}

#[test]
fn fork_creates_new_session_from_entry_point() {
    let state = make_app_state();
    let user = crate::session::SessionEntry::new_user("user", serde_json::json!("fork here"));
    let entry_id = user.id.clone();
    save_via(
        &state,
        "default",
        "mock",
        vec![
            user,
            crate::session::SessionEntry::new_assistant(serde_json::json!("reply"), vec![]),
        ],
    );

    let before = state.sessions.read().len();
    let mut invalid = make_cmd("fork");
    invalid.entry_id = "missing-point".into();
    let rejected = parse_response(&handle_command_internal(&state, invalid));
    assert_eq!(rejected["success"], false);
    assert!(rejected["error"]
        .as_str()
        .unwrap()
        .contains("Fork point not found"));
    assert_eq!(state.sessions.read().len(), before);
    let mut cmd = make_cmd("fork");
    cmd.entry_id = entry_id;
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let fork_id = resp["data"]["sessionId"].as_str().unwrap().to_string();
    assert!(!fork_id.is_empty());
    assert!(state.get_session(&fork_id).is_some());
    // Fork activation follows the same lazy hydration path as restart.
    let session = state.get_session(&fork_id).unwrap();
    assert!(!session.read().history_loaded);
    session.write().ensure_history_loaded().unwrap();
    assert!(!session.read().messages.read().is_empty());
}

#[test]
fn fork_rpc_retry_returns_the_committed_child() {
    let state = make_app_state();
    let user = crate::session::SessionEntry::new_user("user", serde_json::json!("fork once"));
    let entry_id = user.id.clone();
    save_via(&state, "default", "mock", vec![user]);

    let request = || {
        let mut cmd = make_cmd("fork");
        cmd.entry_id = entry_id.clone();
        cmd.client_request_id = "stable-fork-request".to_string();
        cmd
    };
    let first = parse_response(&handle_command_internal(&state, request()));
    let repeated = parse_response(&handle_command_internal(&state, request()));

    assert_eq!(first["success"], true);
    assert_eq!(repeated["success"], true);
    assert_eq!(first["data"]["sessionId"], repeated["data"]["sessionId"]);
    assert_eq!(first["data"]["created"], true);
    assert_eq!(repeated["data"]["created"], false);
}

#[test]
fn fork_keeps_parent_event_journal_bound_to_parent_session() {
    let state = make_app_state();
    let user = crate::session::SessionEntry::new_user("user", serde_json::json!("fork here"));
    let entry_id = user.id.clone();
    save_via(&state, "default", "mock", vec![user]);
    let parent_broadcaster = state
        .get_session("default")
        .unwrap()
        .read()
        .broadcaster
        .clone();

    let mut cmd = make_cmd("fork");
    cmd.entry_id = entry_id;
    let response = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(response["success"], true);

    parent_broadcaster.broadcast(crate::rpc::SseEvent::new(
        "session_name_changed",
        serde_json::json!({"name": "parent renamed"}),
    ));
    let events = parent_broadcaster.session_events_since(-1).unwrap();
    assert_eq!(events.last().unwrap().session_id, "default");
}

#[test]
fn fork_from_explicit_parent_session() {
    let state = make_app_state();
    let user = crate::session::SessionEntry::new_user("user", serde_json::json!("parent msg"));
    let entry_id = user.id.clone();
    save_via(&state, "parent-disk", "mock", vec![user]);

    let mut cmd = make_cmd("fork");
    cmd.entry_id = entry_id;
    cmd.parent_session = "parent-disk".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let fork_id = resp["data"]["sessionId"].as_str().unwrap();
    assert!(state.get_session(fork_id).is_some());
}

#[test]
fn fork_propagates_created_by_from_the_forking_client() {
    let state = make_app_state();
    let user = crate::session::SessionEntry::new_user("user", serde_json::json!("fork me"));
    let entry_id = user.id.clone();
    save_via(&state, "default", "mock", vec![user]);
    // The parent is a desktop-created session. Category provenance may be
    // inherited by an old client, but creator identity never is.
    state.get_session("default").unwrap().write().created_by = "desktop".to_string();
    state.get_session("default").unwrap().write().creator_id = "desktop-parent".to_string();

    // Inheritance when the command carries no provenance.
    let mut cmd = make_cmd("fork");
    cmd.entry_id = entry_id.clone();
    cmd.client_request_id = "inherit-provenance".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let fork_id = resp["data"]["sessionId"].as_str().unwrap();
    assert_eq!(
        state.get_session(fork_id).unwrap().read().created_by,
        "desktop"
    );
    assert!(state
        .get_session(fork_id)
        .unwrap()
        .read()
        .creator_id
        .is_empty());

    // The command's explicit provenance wins (e.g. a CLI forking a GUI session).
    let mut cmd = make_cmd("fork");
    cmd.entry_id = entry_id;
    cmd.created_by = "cli".to_string();
    cmd.creator_id = "cli-creator".to_string();
    cmd.client_request_id = "explicit-provenance".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let fork_id = resp["data"]["sessionId"].as_str().unwrap();
    assert_eq!(state.get_session(fork_id).unwrap().read().created_by, "cli");
    assert_eq!(
        state.get_session(fork_id).unwrap().read().creator_id,
        "cli-creator"
    );
    let persisted = state.session_manager.load(fork_id).expect("persisted fork");
    let info = persisted.get_session_info().expect("fork session_info");
    assert_eq!(info["created_by"], "cli");
    assert_eq!(info["creator_id"], "cli-creator");
}

#[test]
fn clone_uses_the_requesting_clients_provenance_when_it_is_supplied() {
    // `child_created_by` and the idempotency key both prefer the client's own
    // values over the parent's / the RPC id; the clone must be attributable.
    let state = make_app_state();
    let user = crate::session::SessionEntry::new_user("user", serde_json::json!("clone me"));
    save_via(&state, "default", "mock", vec![user]);
    {
        let session = state.get_session("default").unwrap();
        session
            .read()
            .messages
            .write()
            .push(crate::types::AgentMessage::new_user(
                "user",
                serde_json::json!("clone me"),
            ));
        session.write().created_by = "tui".to_string();
    }

    let mut cmd = make_cmd("clone");
    cmd.created_by = "desktop".to_string();
    cmd.creator_id = "desktop-creator".to_string();
    cmd.client_request_id = "desktop-request-1".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true, "{resp}");
    let clone_id = resp["data"]["sessionId"].as_str().unwrap();
    assert_ne!(clone_id, "default");

    // The recorded provenance is the client's, not the parent's.
    let recorded = state.sessions.read().get(clone_id).cloned().unwrap();
    let recorded = recorded.read();
    assert_eq!(recorded.created_by, "desktop");
    assert_eq!(recorded.creator_id, "desktop-creator");
}

#[test]
fn clone_propagates_the_parent_created_by() {
    let state = make_app_state();
    let user = crate::session::SessionEntry::new_user("user", serde_json::json!("clone me"));
    save_via(&state, "default", "mock", vec![user]);
    // cmd_clone's guard requires in-memory messages on the live session.
    {
        let session = state.get_session("default").unwrap();
        session
            .read()
            .messages
            .write()
            .push(crate::types::AgentMessage::new_user(
                "user",
                serde_json::json!("clone me"),
            ));
        session.write().created_by = "tui".to_string();
    }

    let mut cmd = make_cmd("clone");
    cmd.creator_id = "tui-creator".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["cancelled"], false);
    // The clone response carries no id — find the newly registered session
    // (make_app_state starts with only "default").
    let clone_id = state
        .sessions
        .read()
        .keys()
        .find(|id| id.as_str() != "default")
        .cloned()
        .expect("clone registered a new session");
    assert_eq!(
        state.get_session(&clone_id).unwrap().read().created_by,
        "tui"
    );
    assert_eq!(
        state.get_session(&clone_id).unwrap().read().creator_id,
        "tui-creator"
    );
}

#[test]
fn clone_keeps_parent_event_journal_bound_to_parent_session() {
    let state = make_app_state();
    let user = crate::session::SessionEntry::new_user("user", serde_json::json!("clone me"));
    save_via(&state, "default", "mock", vec![user]);
    let parent = state.get_session("default").unwrap();
    parent
        .read()
        .messages
        .write()
        .push(crate::types::AgentMessage::new_user(
            "user",
            serde_json::json!("clone me"),
        ));
    let parent_broadcaster = parent.read().broadcaster.clone();

    let response = parse_response(&handle_command_internal(&state, make_cmd("clone")));
    assert_eq!(response["success"], true);

    parent_broadcaster.broadcast(crate::rpc::SseEvent::new(
        "session_name_changed",
        serde_json::json!({"name": "parent renamed"}),
    ));
    let events = parent_broadcaster.session_events_since(-1).unwrap();
    assert_eq!(events.last().unwrap().session_id, "default");
}

#[test]
fn clone_rejects_empty_session() {
    let state = make_app_state();
    save_via(
        &state,
        "default",
        "mock",
        vec![crate::session::SessionEntry::session_info(
            serde_json::json!({"cwd": state.welcome_cwd, "model": "mock"}),
            "mock".to_string(),
            "high".to_string(),
        )],
    );
    let resp = parse_response(&handle_command_internal(&state, make_cmd("clone")));
    assert_eq!(resp["success"], false);
    assert!(resp["error"].as_str().unwrap().contains("Nothing to clone"));
}

#[test]
fn clone_fails_when_disk_session_missing() {
    let state = make_app_state();
    {
        let session = state.get_session("default").unwrap();
        session
            .read()
            .messages
            .write()
            .push(crate::types::AgentMessage::new_user(
                "user",
                serde_json::json!("in-memory only"),
            ));
    }
    let resp = parse_response(&handle_command_internal(&state, make_cmd("clone")));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("not found on disk"));
}

#[test]
fn clone_rejects_disk_session_with_idless_last_entry() {
    let state = make_legacy_app_state();
    {
        let session = state.get_session("default").unwrap();
        session
            .read()
            .messages
            .write()
            .push(crate::types::AgentMessage::new_user(
                "user",
                serde_json::json!("in-memory only"),
            ));
    }
    // A disk session whose last entry carries no id -> the clone leaf id
    // resolves empty and hits the "no messages found" arm.
    let mut entry = crate::session::SessionEntry::new_user("user", serde_json::json!("legacy"));
    entry.id = "valid-before-corruption".into();
    state
        .session_manager
        .seed_legacy_fixture(&crate::session::Session::snapshot(
            "default".into(),
            state.welcome_cwd.clone(),
            "mock".into(),
            String::new(),
            String::new(),
            vec![entry],
        ))
        .unwrap();
    state
        .session_manager
        .test_execute("UPDATE entries SET entry_id=''");
    let resp = parse_response(&handle_command_internal(&state, make_cmd("clone")));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("without a persisted identity"));
}

#[test]
fn clone_succeeds_from_leaf_entry() {
    let state = make_app_state();
    {
        let session = state.get_session("default").unwrap();
        session
            .read()
            .messages
            .write()
            .push(crate::types::AgentMessage::new_user(
                "user",
                serde_json::json!("clone me"),
            ));
    }
    save_via(
        &state,
        "default",
        "mock",
        vec![
            // A session_info entry with a model makes the forked model
            // non-empty, so clone also syncs it into the new session's
            // agent loop.
            crate::session::SessionEntry::session_info(
                serde_json::json!({"cwd": "/tmp", "model": "mock"}),
                "mock".to_string(),
                "high".to_string(),
            ),
            crate::session::SessionEntry::new_user("user", serde_json::json!("clone me")),
            crate::session::SessionEntry::new_assistant(serde_json::json!("reply"), vec![]),
        ],
    );
    let resp = parse_response(&handle_command_internal(&state, make_cmd("clone")));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["cancelled"], false);
    assert!(!resp["data"]["sessionId"].as_str().unwrap().is_empty());
}

// ── coverage batch 1: reload_config ─────────────────────────────────────

#[test]
fn session_scoped_command_requires_known_session() {
    let state = make_app_state();
    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd_for("get_messages", "ghost"),
    ));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("session not found"));
    // Definitive, not transient: clients holding a row for a session the Agent
    // never created settle that row instead of retrying the command forever.
    assert_eq!(
        resp["error_code"],
        future_rpc::session_errors::SESSION_NOT_FOUND_CODE
    );
}

#[test]
fn list_sessions_reports_enumeration_error() {
    // A regular file where the session dir should be breaks read_dir.
    let dir = test_session_dir();
    std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
    std::fs::write(&dir, "not a dir").unwrap();
    let state = make_app_state_with(dir, Arc::new(crate::runtime::GlobalQueueBudget::defaults()));

    let resp = parse_response(&handle_command_internal(&state, make_cmd("list_sessions")));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("enumerate sessions"));

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("list_session_ids"),
    ));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("enumerate session files"));
}

#[test]
fn delete_session_with_active_run_returns_deleting() {
    let _home = TestHome::new();
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .runtime
        .begin(Some("run-active"), Some("request-active"))
        .unwrap();

    let resp = parse_response(&handle_command_internal(&state, make_cmd("delete_session")));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "deleting");
    assert_eq!(resp["error_data"]["active_run_id"], "run-active");
    assert_eq!(resp["error_data"]["retryable"], true);
    // The session stays live behind the deletion fence.
    assert!(state.get_session("default").is_some());
}

#[test]
fn new_session_applies_user_settings() {
    let home = TestHome::new();
    let settings_path = home.settings_path();
    std::fs::create_dir_all(settings_path.parent().unwrap()).unwrap();
    std::fs::write(&settings_path, r#"{"defaultPermissionLevel": "workspace"}"#).unwrap();

    let state = make_app_state();
    let cmd = make_cmd_for("new_session", "ns-settings");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let session = state.get_session("ns-settings").unwrap();
    assert_eq!(session.read().get_permission_level(), "workspace");
}

#[test]
fn new_session_restores_entries_without_disk_model() {
    let state = make_app_state();
    // No session_info entry → disk model resolves empty and the effective
    // model falls back to the session's default.
    save_via(
        &state,
        "ns-nomodel",
        "mock",
        vec![crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!("hi"),
        )],
    );
    let cmd = make_cmd_for("new_session", "ns-nomodel");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let session = state.get_session("ns-nomodel").unwrap();
    assert_eq!(session.read().messages.read().len(), 1);
}

#[test]
fn get_session_entries_handles_empty_tool_and_rich_meta() {
    let state = make_app_state();
    let mut assistant = crate::session::SessionEntry::new_assistant(
        serde_json::json!("with tools"),
        vec![crate::types::ToolCall {
            id: "call-1".to_string(),
            call_type: "function".to_string(),
            function: crate::types::ToolCallFn {
                name: "read".to_string(),
                arguments: serde_json::json!({"path": "x"}),
            },
        }],
    );
    assistant.meta = Some(serde_json::json!({"attachments": []}));
    let empty_tool = crate::session::SessionEntry::new_tool("call-1", "");
    save_via(&state, "default", "mock", vec![assistant, empty_tool]);

    let resp = parse_response(&handle_command_internal(&state, {
        let mut command = make_cmd("get_session_entries");
        command.offset = Some(0);
        command
    }));
    assert_eq!(resp["success"], true);
    let entries = resp["data"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries[0]["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["kind"] == "tool_call"));
    assert!(entries[0]["metadata"].is_object());
    assert_eq!(entries[1]["blocks"][0]["text"], "");
}

#[test]
fn fork_inherits_parent_disk_model() {
    // The fork resolves its model through the registry, and `replacement_model`
    // needs an available model to fall back to: the on-disk catalog plus a
    // credential. Supply both instead of inheriting whatever the developer
    // machine has — a parallel test that redirects HOME process-wide (TestHome
    // holds that lock) otherwise leaves this one with no usable model and the
    // unwrap below fails.
    let home = crate::test_support::TestHome::new();
    let auth_path = home.auth_path();
    std::fs::create_dir_all(auth_path.parent().expect("auth dir")).expect("create auth dir");
    std::fs::write(
        &auth_path,
        r#"{"deepseek": {"type": "api_key", "key": "sk-x"}}"#,
    )
    .expect("write auth");
    let state = make_app_state();
    let user = crate::session::SessionEntry::new_user("user", serde_json::json!("fork me"));
    let entry_id = user.id.clone();
    save_via(
        &state,
        "default",
        "mock",
        vec![
            crate::session::SessionEntry::session_info(
                serde_json::json!({"cwd": state.welcome_cwd, "model": "disk/model-y"}),
                "disk/model-y".to_string(),
                "low".to_string(),
            ),
            user,
        ],
    );

    let mut cmd = make_cmd("fork");
    cmd.entry_id = entry_id;
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let fork_id = resp["data"]["sessionId"].as_str().unwrap();
    let fork = state.get_session(fork_id).unwrap();
    assert_eq!(
        fork.read().model,
        state
            .model_registry
            .read()
            .replacement_model("disk/model-y")
            .unwrap()
    );
}

#[cfg(unix)]
#[test]
fn fork_and_clone_report_save_errors() {
    let state = make_app_state();
    let user = crate::session::SessionEntry::new_user("user", serde_json::json!("fork me"));
    let entry_id = user.id.clone();
    save_via(&state, "default", "mock", vec![user]);
    {
        let session = state.get_session("default").unwrap();
        session
            .read()
            .messages
            .write()
            .push(crate::types::AgentMessage::new_user(
                "user",
                serde_json::json!("clone me"),
            ));
    }
    // Read-only session dir → the forked/clone save fails. (Windows ignores
    // the readonly bit on directories, hence cfg(unix).)
    state.session_manager.test_execute("CREATE TRIGGER fail_new_session BEFORE INSERT ON sessions BEGIN SELECT RAISE(ABORT, 'injected insert failure'); END;");

    let mut cmd = make_cmd("fork");
    cmd.entry_id = entry_id;
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("injected insert failure"));

    let resp = parse_response(&handle_command_internal(&state, make_cmd("clone")));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("injected insert failure"));
}

#[test]
fn delete_session_reports_close_failure() {
    let _home = TestHome::new();
    let state = make_app_state();
    state
        .get_session("default")
        .unwrap()
        .read()
        .persistence
        .fail_next_close();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("delete_session")));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "delete_failed");
}

#[test]
fn new_session_legacy_provenance_invalid_json() {
    let state = make_app_state();
    let mut cmd = make_cmd_for("new_session", "ns-bad-json");
    cmd.custom_instructions = "not valid json".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let session = state.get_session("ns-bad-json").unwrap();
    assert_eq!(session.read().created_by, "tui");
}

#[test]
fn new_session_legacy_provenance_with_typed_source_meta() {
    let state = make_app_state();
    let mut cmd = make_cmd_for("new_session", "ns-typed-meta");
    cmd.source_meta = "{\"chat\":\"c1\"}".to_string();
    cmd.custom_instructions = "{\"createdBy\":\"legacy\"}".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let session = state.get_session("ns-typed-meta").unwrap();
    assert_eq!(session.read().created_by, "legacy");
}

#[test]
fn get_session_entries_skips_orphan_terminal_marker() {
    let state = make_app_state();
    // A run_terminal with no preceding assistant marker (orphan terminal)
    // must not fabricate run stats.
    save_via(
        &state,
        "default",
        "mock",
        vec![
            crate::session::SessionEntry::run_terminal(
                "run-1",
                crate::session::RUN_STATE_COMPLETED,
                0,
                0,
                None,
            ),
            crate::session::SessionEntry::new_user("user", serde_json::json!("hi")),
        ],
    );
    let resp = parse_response(&handle_command_internal(&state, {
        let mut command = make_cmd("get_session_entries");
        command.offset = Some(0);
        command
    }));
    assert_eq!(resp["success"], true);
}

#[test]
fn clone_with_empty_disk_model_completes() {
    let state = make_app_state();
    {
        let session = state.get_session("default").unwrap();
        session
            .read()
            .messages
            .write()
            .push(crate::types::AgentMessage::new_user(
                "user",
                serde_json::json!("clone me"),
            ));
    }
    // A disk session with messages but no session_info/model_change → the
    // forked model resolves empty, skipping the model-sync block.
    save_via(
        &state,
        "default",
        "mock",
        vec![
            crate::session::SessionEntry::new_user("user", serde_json::json!("clone me")),
            crate::session::SessionEntry::new_assistant(serde_json::json!("reply"), vec![]),
        ],
    );
    let resp = parse_response(&handle_command_internal(&state, make_cmd("clone")));
    assert_eq!(resp["success"], true);
}

#[test]
fn new_session_with_invalid_settings_file_uses_defaults() {
    let home = TestHome::new();
    let settings_path = home.settings_path();
    std::fs::create_dir_all(settings_path.parent().unwrap()).unwrap();
    std::fs::write(&settings_path, "not valid json").unwrap();

    let state = make_app_state();
    let cmd = make_cmd_for("new_session", "ns-bad-settings");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
}

// ── post-commit activation: cold activation, and activation failing after
//    the caller's durable commit boundary ─────────────────────────────────

#[test]
fn activating_a_cold_persisted_session_announces_the_first_activation() {
    // A session committed by an earlier process is not resident yet; the first
    // activation must hydrate it, register it, and announce it exactly once.
    let state = make_app_state();
    save_via(
        &state,
        "cold-committed-child",
        "mock",
        vec![crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!("committed before the restart"),
        )],
    );
    assert!(!state.sessions.read().contains_key("cold-committed-child"));

    let mut rx = state.control_plane.global_events_broadcaster().subscribe();
    let activated = state
        .activate_persisted_session("cold-committed-child")
        .expect("a committed session activates");
    assert_eq!(activated.read().session_id, "cold-committed-child");
    assert!(state.sessions.read().contains_key("cold-committed-child"));

    // The announcement is observable on the global stream and names the session.
    let mut announced = None;
    for _ in 0..64 {
        match rx.try_recv() {
            Ok(event)
                if event.event_type == "session_created"
                    && event.data.contains("cold-committed-child") =>
            {
                announced = Some(serde_json::from_str::<serde_json::Value>(&event.data).unwrap());
                break;
            }
            Ok(_) => continue,
            Err(tokio::sync::broadcast::error::TryRecvError::Empty) => break,
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::TryRecvError::Closed) => {
                panic!("global broadcaster channel closed before session_created arrived")
            }
        }
    }
    let announced = announced.expect("activating a cold session announces it");
    assert_eq!(announced["sessionId"], "cold-committed-child");

    // Activation is idempotent: the second call sees a resident session and
    // must not announce it again.
    let again = state
        .activate_persisted_session("cold-committed-child")
        .expect("a resident session activates");
    assert!(Arc::ptr_eq(&activated, &again));
    // No SECOND announcement for this session. Assert the claim rather than "the channel is
    // empty": the broadcaster is a process-wide singleton and the rest of the suite publishes
    // to it in parallel, so emptiness is not a property of this code (that over-broad form
    // passed alone and failed in the full run). Drain a bounded number of pending events and
    // require that none of them announces this session again.
    for _ in 0..64 {
        match rx.try_recv() {
            Ok(event) => assert!(
                !(event.event_type == "session_created"
                    && event.data.contains("cold-committed-child")),
                "the second activation must not announce the session again: {event:?}"
            ),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty) => break,
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::TryRecvError::Closed) => break,
        }
    }
}

#[test]
fn activate_persisted_session_reports_a_post_commit_failure_and_keeps_the_session_readable() {
    let state = make_app_state();
    save_via(
        &state,
        "post-commit-child",
        "mock",
        vec![crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!("committed child"),
        )],
    );
    let before = state.session_manager.load("post-commit-child").unwrap();
    let revision_before = state
        .session_manager
        .session_revision("post-commit-child")
        .unwrap();
    assert!(!state.sessions.read().contains_key("post-commit-child"));

    // The commit already happened; activation fails the way a hydrate failure
    // does — reported, not swallowed.
    crate::rpc::fail_next_session_activation_for_test("post-commit-child");
    let error = match state.activate_persisted_session("post-commit-child") {
        Ok(_) => panic!("an activation failure must be reported"),
        Err(error) => error,
    };
    assert!(
        error.to_string().contains("injected activation failure"),
        "{error}"
    );

    // Nothing was advanced by the failure: no half-registered session ...
    assert!(!state.sessions.read().contains_key("post-commit-child"));
    // ... and no durable row changed (same entries, same revision).
    let after = state.session_manager.load("post-commit-child").unwrap();
    assert_eq!(after.entries.len(), before.entries.len());
    let revision_after = state
        .session_manager
        .session_revision("post-commit-child")
        .unwrap();
    assert!(
        revision_before == revision_after,
        "the failed activation must not advance the durable revision"
    );

    // A later read serves the committed session, consistently and completely.
    let resumed = state
        .activate_persisted_session("post-commit-child")
        .expect("the committed session is still activatable");
    assert_eq!(resumed.read().session_id, "post-commit-child");
    // Activation hydrates metadata; loading the history then yields exactly the
    // committed transcript, so the failed activation left no gap behind it.
    resumed.write().ensure_history_loaded().unwrap();
    let messages = resumed.read().messages.read().clone();
    assert!(
        messages
            .iter()
            .any(|message| message.text().contains("committed child")),
        "the committed transcript is readable after the failed activation"
    );
}

#[test]
fn fork_reports_a_post_commit_activation_failure_and_keeps_the_committed_child() {
    let state = make_app_state();
    let user = crate::session::SessionEntry::new_user("user", serde_json::json!("fork once"));
    let entry_id = user.id.clone();
    save_via(&state, "default", "mock", vec![user]);
    let request = || {
        let mut cmd = make_cmd("fork");
        cmd.entry_id = entry_id.clone();
        cmd.client_request_id = "post-commit-fork".to_string();
        cmd
    };

    let committed = parse_response(&handle_command_internal(&state, request()));
    assert_eq!(committed["success"], true, "{committed}");
    let fork_id = committed["data"]["sessionId"].as_str().unwrap().to_string();

    // Activation fails after the child crossed its commit boundary.
    crate::rpc::fail_next_session_activation_for_test(&fork_id);
    let refused = parse_response(&handle_command_internal(&state, request()));
    assert_eq!(refused["success"], false, "{refused}");
    let message = refused["error"].as_str().unwrap();
    assert!(
        message.contains("fork committed but could not be activated"),
        "the caller must name the commit/activation split: {message}"
    );
    assert!(message.contains("injected activation failure"), "{message}");

    // The committed child is not lost and not duplicated: its durable history
    // is intact, and the retry replays the same commit instead of making a
    // second one.
    let persisted = state
        .session_manager
        .load(&fork_id)
        .expect("child stays committed");
    assert!(persisted.entries.iter().any(|entry| entry
        .content
        .as_ref()
        .is_some_and(|content| content.to_string().contains("fork once"))));
    let resumed = parse_response(&handle_command_internal(&state, request()));
    assert_eq!(resumed["success"], true, "{resumed}");
    assert_eq!(resumed["data"]["sessionId"].as_str().unwrap(), fork_id);
    assert_eq!(resumed["data"]["created"], false);
    assert_eq!(
        state.session_manager.load(&fork_id).unwrap().entries.len(),
        persisted.entries.len()
    );
}

#[test]
fn clone_reports_a_post_commit_activation_failure_and_keeps_the_committed_child() {
    let state = make_app_state();
    let user = crate::session::SessionEntry::new_user("user", serde_json::json!("clone me"));
    save_via(&state, "default", "mock", vec![user]);
    {
        let session = state.get_session("default").unwrap();
        session
            .read()
            .messages
            .write()
            .push(crate::types::AgentMessage::new_user(
                "user",
                serde_json::json!("clone me"),
            ));
    }
    let request = || {
        let mut cmd = make_cmd("clone");
        cmd.client_request_id = "post-commit-clone".to_string();
        cmd
    };

    let committed = parse_response(&handle_command_internal(&state, request()));
    assert_eq!(committed["success"], true, "{committed}");
    let clone_id = committed["data"]["sessionId"].as_str().unwrap().to_string();
    assert_ne!(clone_id, "default");

    crate::rpc::fail_next_session_activation_for_test(&clone_id);
    let refused = parse_response(&handle_command_internal(&state, request()));
    assert_eq!(refused["success"], false, "{refused}");
    let message = refused["error"].as_str().unwrap();
    assert!(
        message.contains("clone committed but could not be activated"),
        "{message}"
    );
    assert!(message.contains("injected activation failure"), "{message}");

    let persisted = state
        .session_manager
        .load(&clone_id)
        .expect("child stays committed");
    assert!(persisted.entries.iter().any(|entry| entry
        .content
        .as_ref()
        .is_some_and(|content| content.to_string().contains("clone me"))));
    let resumed = parse_response(&handle_command_internal(&state, request()));
    assert_eq!(resumed["success"], true, "{resumed}");
    assert_eq!(resumed["data"]["sessionId"].as_str().unwrap(), clone_id);
    assert_eq!(resumed["data"]["created"], false);
}

#[test]
fn batch_delete_is_partial_for_busy_sessions_and_validates_before_mutation() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .compaction_in_progress
        .store(true, std::sync::atomic::Ordering::Release);
    let mut cmd = make_cmd("delete_sessions");
    cmd.session_ids = vec!["default".into(), "already-absent".into()];
    let response = parse_response(&handle_command_internal(&state, cmd.clone()));
    assert_eq!(response["success"], true, "{response}");
    let results = response["data"]["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(
        results
            .iter()
            .find(|r| r["sessionId"] == "default")
            .unwrap()["errorCode"],
        "session_busy"
    );
    assert_eq!(
        results
            .iter()
            .find(|r| r["sessionId"] == "already-absent")
            .unwrap()["deleted"],
        true
    );
    for ids in [
        vec![],
        vec!["default".into(), "default".into()],
        vec![" ".into()],
        (0..33).map(|i| format!("session-{i}")).collect(),
    ] {
        let mut invalid = cmd.clone();
        invalid.session_ids = ids;
        assert_eq!(
            parse_response(&handle_command_internal(&state, invalid))["success"],
            false
        );
        assert!(state.sessions.read().contains_key("default"));
    }
    session
        .read()
        .compaction_in_progress
        .store(false, std::sync::atomic::Ordering::Release);
    let response = parse_response(&handle_command_internal(&state, cmd));
    assert!(response["data"]["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["deleted"] == true));
    assert!(!state.sessions.read().contains_key("default"));
}
#[test]
fn canonical_history_requires_a_cursor_and_never_uses_the_whole_history_fallback() {
    let root = tempfile::tempdir().unwrap();
    let manager = crate::session::Manager::new(root.path().join("sessions"));
    let store = manager.storage().unwrap();
    store.reserve_segmented("s").unwrap();
    store.replace("s",vec![serde_json::json!({"id":"u","type":"user","role":"user","timestamp":"2026-10-26T00:00:00Z","content":"visible"})]).unwrap();
    let response = super::session_lifecycle::cmd_read_session_entries(
        &manager,
        "s",
        &make_cmd("get_session_entries"),
        "read",
    );
    let response: serde_json::Value = serde_json::from_str(&response).unwrap();
    assert_eq!(response["success"], false);
    assert_eq!(response["error_code"], "history_paging_required");
    let mut command = make_cmd("get_session_entries");
    command.offset = Some(0);
    command.limit = Some(10);
    let response =
        super::session_lifecycle::cmd_read_session_entries(&manager, "s", &command, "read");
    let response: serde_json::Value = serde_json::from_str(&response).unwrap();
    assert_eq!(response["success"], true);
    assert_eq!(
        response["data"]["entries"][0]["blocks"][0]["text"],
        "visible"
    );
}

/// Presence is a fence every remote command waits on, so it must answer while
/// the ordered writer is busy — not after it. It used to be read on that lane,
/// which is how one long writer job stalled four remote commands for 18–21 s on
/// 2026-10-29.
#[test]
fn presence_answers_while_a_writer_job_holds_the_lane() {
    let state = make_app_state();
    let mut create = make_cmd_for("new_session", "fence-presence");
    create.cwd = state.welcome_cwd.clone();
    let created = parse_response(&handle_command_internal(&state, create));
    assert_eq!(created["success"], true, "{created}");

    let db = state
        .session_manager
        .storage()
        .expect("the session store is open")
        .db
        .clone();
    let (entered_tx, entered) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        db.call(move |_| {
            let _ = entered_tx.send(());
            std::thread::sleep(std::time::Duration::from_millis(1_500));
            Ok(())
        })
        .expect("the holding job ran");
    });
    entered.recv().expect("the holding job started");

    let mut presence = make_cmd("get_session_presence");
    presence.session_ids = vec!["fence-presence".into()];
    let started = std::time::Instant::now();
    let response = parse_response(&handle_command_internal(&state, presence));
    let waited = started.elapsed();
    holder.join().expect("the holding job finished");

    assert_eq!(response["success"], true, "{response}");
    assert_eq!(response["data"]["sessions"][0]["status"], "present");
    assert!(
        waited < std::time::Duration::from_millis(500),
        "presence waited {waited:?} behind a writer job"
    );
}

// ── coverage batch: journal maintenance and an unopenable store ────────

/// A store that cannot be opened at all: `agent.db` is a directory, so every
/// sessionless surface that reaches for the database has to answer with its
/// own refusal rather than panicking or reporting empty data.
fn unopenable_store_state() -> crate::rpc::AppState {
    let dir = test_session_dir();
    std::fs::create_dir_all(dir.join("agent.db")).unwrap();
    make_app_state_with(dir, Arc::new(crate::runtime::GlobalQueueBudget::defaults()))
}

#[test]
fn reclaim_run_journals_refuses_a_mode_marker_it_cannot_interpret() {
    // The command deletes journal rows, so an unrecognised marker is refused
    // instead of guessed at — and nothing is reclaimed.
    let state = make_app_state();
    save_via(
        &state,
        "reclaim-guard",
        "mock",
        vec![crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!("keep me"),
        )],
    );

    let mut cmd = make_cmd("reclaim_run_journals");
    cmd.custom_instructions = "yes please".into();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false, "{resp}");
    assert_eq!(resp["error_code"], "invalid_request");
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("only the `dryRun` mode marker"));
    assert_eq!(resp["error_data"], serde_json::json!({}));

    // The refused request reclaimed nothing: the session still loads.
    let mut read = make_cmd_for("get_session_entries", "reclaim-guard");
    read.offset = Some(0);
    let resp = parse_response(&handle_command_internal(&state, read));
    assert_eq!(resp["success"], true, "{resp}");
}

#[test]
fn reclaim_run_journals_answers_the_dry_run_marker_with_a_plan() {
    // `dryRun` is a plan, not a loop: no run is reclaimed, there is no
    // "more work" claim to chase, and no integrity check is run for a pass
    // that wrote nothing.
    let state = make_app_state();
    let mut cmd = make_cmd("reclaim_run_journals");
    cmd.custom_instructions = "dryRun".into();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true, "{resp}");
    let data = &resp["data"];
    assert_eq!(data["dryRun"], serde_json::json!(true));
    assert_eq!(data["hasMore"], serde_json::json!(false));
    assert_eq!(data["reclaimedRuns"], serde_json::json!(0));
    assert_eq!(data["reclaimedEvents"], serde_json::json!(0));
    assert!(data["quickCheck"].is_null(), "{resp}");
    assert!(data["entries"].is_array(), "{resp}");
    assert!(data["database"]["bytesBefore"].is_i64(), "{resp}");
}

#[test]
fn journal_maintenance_surfaces_report_an_unopenable_store() {
    let state = unopenable_store_state();

    for (command, expected) in [
        ("get_journal_stats", "journal"),
        ("get_storage_health", "storage"),
        ("get_session_storage_format", "format"),
    ] {
        let mut cmd = make_cmd(command);
        cmd.session_id = "anything".into();
        let resp = parse_response(&handle_command_internal(&state, cmd));
        assert_eq!(resp["success"], false, "{command}: {resp}");
        assert_eq!(resp["command"], command, "{resp}");
        assert!(
            !resp["error"].as_str().unwrap_or("").is_empty(),
            "{command}: {resp} reports no reason ({expected})"
        );
    }

    // The reclaim sweep names its own command in the refusal, and a plan is not
    // served from a store that could not be opened.
    let mut cmd = make_cmd("reclaim_run_journals");
    cmd.custom_instructions = "dryRun".into();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false, "{resp}");
    assert_eq!(resp["command"], "reclaim_run_journals", "{resp}");
    assert!(!resp["error"].as_str().unwrap_or("").is_empty(), "{resp}");

    // Presence is answered per id from the store, so an unopenable store has no
    // presence to report.
    let mut cmd = make_cmd("get_session_presence");
    cmd.session_ids = vec!["anything".into()];
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false, "{resp}");
    assert_eq!(resp["command"], "get_session_presence", "{resp}");
    assert!(!resp["error"].as_str().unwrap_or("").is_empty(), "{resp}");
}

#[test]
fn new_session_reports_an_unopenable_store_instead_of_minting_one() {
    let state = unopenable_store_state();
    let mut cmd = make_cmd("new_session");
    cmd.session_id = "wanted".into();
    cmd.cwd = state.welcome_cwd.clone();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false, "{resp}");
    assert_eq!(resp["error_code"], "session_storage_unavailable");
    assert_eq!(resp["error_data"]["sessionId"], "wanted");
    assert!(
        resp["error"]
            .as_str()
            .unwrap()
            .contains("Unable to inspect session storage"),
        "{resp}"
    );
    // Nothing was created: the id is still free.
    assert!(!state.sessions.read().contains_key("wanted"));
}

#[test]
fn session_lists_do_not_wait_for_a_busy_session_command_lock() {
    let state = make_app_state();
    // The listed row carries an identity no other test can claim. `list_sessions`
    // drops every id the Fusion store under `future_home()` reports as a child
    // session, and `cmd_list_sessions` reads that process-wide home — while
    // `a_session_delete_through_its_fusion_cascade_...` (same file) records a
    // step whose `session_id` is the fixture's own "default". Under parallel
    // execution that write lands in the same store this test reads, so a shared
    // id makes the assertion depend on that interleaving instead of on the lock.
    let listed = format!("listed-{}", crate::utils::generate_id());
    let mut persisted = crate::session::Session::new("/tmp", "mock");
    persisted.id = listed.clone();
    persisted
        .entries
        .push(crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!("hello"),
        ));
    state.session_manager.save(&persisted).unwrap();
    // Registered so the row reports its streaming flag; the id stays out of
    // `state.sessions`, which is what `list_streaming_sessions` enumerates, so
    // that list keeps containing only the fixture's session.
    let listed_flag = Arc::new(std::sync::atomic::AtomicBool::new(true));
    state
        .control_plane
        .register_streaming(&listed, &listed_flag);
    // The guard held below is the fixture's own session: the point is that the
    // list commands return without waiting for it.
    let session = state.sessions.read()["default"].clone();
    session
        .read()
        .is_streaming
        .store(true, std::sync::atomic::Ordering::Release);
    let busy = session.write();
    let (send, receive) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let list = parse_response(&handle_command_internal(&state, make_cmd("list_sessions")));
        let streaming = parse_response(&handle_command_internal(
            &state,
            make_cmd("list_streaming_sessions"),
        ));
        send.send((list, streaming)).unwrap();
    });
    let response = receive.recv_timeout(std::time::Duration::from_secs(2));
    drop(busy);
    worker.join().unwrap();
    let (list, streaming) = response.expect("lists must not wait for a session write guard");
    assert_eq!(list["success"], true);
    assert!(
        list["data"]["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == listed.as_str() && row["isStreaming"] == true),
        "list={list} streaming={streaming}"
    );
    assert_eq!(
        streaming["data"]["sessionIds"],
        serde_json::json!(["default"])
    );
}

#[cfg(not(target_os = "windows"))]
#[test]
fn nfs_new_session_is_durable_before_it_is_announced_and_can_be_deleted() {
    if crate::test_support::reexec_env_test() {
        return;
    }
    future_rpc::storage::StorageMode::Nfs.apply();
    let state = make_app_state();
    // make_cmd targets the fixture's already reserved "default" session.
    // This case must create a fresh identity, as a real new-session caller does.
    let mut command = make_cmd("new_session");
    command.session_id = uuid::Uuid::new_v4().to_string();
    let expected_id = command.session_id.clone();
    assert!(!state.session_manager.contains(&expected_id).unwrap());
    let response = parse_response(&handle_command_internal(&state, command));
    assert_eq!(response["success"], true, "{response}");
    let id = response["data"]["sessionId"].as_str().unwrap();
    assert_eq!(id, expected_id);
    assert!(state.session_manager.contains(id).unwrap());
    let entries = state
        .session_manager
        .storage()
        .unwrap()
        .entries(id)
        .unwrap();
    assert_eq!(entries[0]["type"], "session_info");
    assert!(!state.sessions.read().get(id).unwrap().read().initializing);
    let mut delete = make_cmd("delete_session");
    delete.session_id = id.into();
    let deleted = parse_response(&handle_command_internal(&state, delete));
    assert_eq!(deleted["success"], true, "{deleted}");
    assert!(!state.session_manager.contains(id).unwrap());
}

/// A storage failure during Fusion cleanup is not "the session is busy".
///
/// Measured trigger: at `ulimit -n 256` (bash lowers the hard limit too, so the
/// suite's descriptor raise cannot lift it) the full lib suite drove the process
/// to its descriptor ceiling, this deletion's cleanup could not open
/// `fusion.db`, and the old mapping answered `session_busy` — advice to retry
/// that an exhausted descriptor table cannot honour. The fixture reaches the
/// same cleanup branch deterministically instead of relying on a process-wide
/// descriptor limit: `fusion.db` exists, so cleanup is attempted, and it is not
/// a database, so opening it fails.
#[test]
fn delete_session_reports_a_fusion_cleanup_storage_failure_as_delete_failed() {
    let _home = TestHome::new();
    let fusion_dir = crate::utils::future_home().join("fusion");
    std::fs::create_dir_all(&fusion_dir).unwrap();
    std::fs::write(fusion_dir.join("fusion.db"), b"not a sqlite database").unwrap();
    let state = make_app_state();
    save_via(
        &state,
        "ghost",
        "mock",
        vec![crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!("x"),
        )],
    );

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd_for("delete_session", "ghost"),
    ));

    assert_eq!(resp["success"], false, "{resp}");
    assert_eq!(resp["error_code"], "delete_failed", "{resp}");
    assert_eq!(resp["error_data"]["session_id"], "ghost");
    // SQLITE_NOTADB: the store's own diagnosis reaches the client, so the
    // failure reads as storage rather than as a lock to wait on.
    assert_eq!(resp["error_data"]["sqlite_code"], 26, "{resp}");
    let message = resp["error"].as_str().unwrap();
    assert!(message.contains("Fusion cleanup failed"), "{resp}");
    assert!(message.contains("(sqlite code 26)"), "{resp}");
}

/// A parent whose consultation still has children cannot be deleted yet. The
/// cascade cancels each child run and deletes its child sessions first, and
/// refuses the parent when a child could not be stopped — as `session_busy`
/// with `retryable`, because nothing of the parent was destroyed and the next
/// attempt finishes the delete once the child is free. Silently deleting the
/// parent here would orphan a live consultation.
#[test]
fn delete_refuses_a_parent_while_its_fusion_children_cannot_be_stopped() {
    let _home = TestHome::new();
    let state = make_app_state();
    // The child is the live startup session, held mid-compaction: the one state
    // in which a child session cannot be stopped.
    let child = state.sessions.read().get("default").cloned().unwrap();
    child
        .read()
        .compaction_in_progress
        .store(true, std::sync::atomic::Ordering::Release);
    save_via(
        &state,
        "parent",
        "mock",
        vec![crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!("ask"),
        )],
    );
    let identity = state
        .session_manager
        .storage()
        .unwrap()
        .storage_identity()
        .unwrap();

    let store = future_fusion::Store::open(&crate::utils::future_home()).expect("open the store");
    let current = store.settings().expect("read settings");
    store
        .update_settings(future_fusion::SettingsPatch {
            expected_revision: current.revision,
            enabled: Some(true),
            configuration: None,
        })
        .expect("enable fusion");
    let (run, _) = store
        .prepare(
            future_fusion::Parent {
                database_id: format!("{}:0", identity.database_id),
                session_id: "parent".into(),
                run_id: "parent-run".into(),
                tool_call_id: "call-1".into(),
            },
            future_fusion::ConsultationInput {
                question: "Which way?".into(),
                goal: "decide".into(),
                background: "because".into(),
                constraints: vec![],
                parent_request: None,
                answer_only: false,
                legacy_options: vec![],
                evidence: vec![],
                read_scope: vec![],
            },
            &crate::utils::future_home(),
        )
        .expect("admit the consultation");
    // The step names a live child session, which is what makes the cascade have
    // something to stop.
    store
        .record_step(&future_fusion::Step {
            id: "step-1".into(),
            fusion_run_id: run.id.clone(),
            phase: "analyzing".into(),
            model: "model-a".into(),
            participant: "participant-a".into(),
            attempt: 0,
            input: "the participant's private prompt".into(),
            session_id: "default".into(),
            agent_run_id: "child-run".into(),
            status: "running".into(),
            output: String::new(),
            error: None,
            started_at: 0,
            finished_at: None,
            usage: serde_json::json!({}),
            settings: None,
            failure_kind: None,
            report_quality: None,
        })
        .expect("record the step");

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd_for("delete_session", "parent"),
    ));

    assert_eq!(resp["success"], false, "{resp}");
    assert_eq!(resp["error_code"], "session_busy", "{resp}");
    assert_eq!(resp["error_data"]["retryable"], true, "{resp}");
    assert!(
        resp["error"]
            .as_str()
            .unwrap()
            .contains("Fusion child runs are stopping"),
        "{resp}"
    );
    assert!(
        state.session_manager.load("parent").is_ok(),
        "a refused cascade leaves the parent in place: {resp}"
    );
    // The child run was cancelled on the way, so a retry finds it settled rather
    // than live: the refusal is about the child session, not about the run.
    let after = store.get(&run.id).expect("the run still exists");
    assert_ne!(after.status, "running", "the cascade cancels the child run");
    assert!(
        state.sessions.read().contains_key("default"),
        "a refused cascade deletes no child"
    );

    // Once the child is free the same request goes through, and the parent's
    // Fusion retention rows go with it rather than waiting for a later sweep.
    child
        .read()
        .compaction_in_progress
        .store(false, std::sync::atomic::Ordering::Release);
    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd_for("delete_session", "parent"),
    ));
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(resp["data"]["deleted"], true, "{resp}");
}

// ── whole-history read of a session the canonical writer never touched ──

/// A format-1 session has no pages: its whole history is read in one call, and
/// the projection is cached against the revision it was built from so a second
/// reader at the same revision does not reload the session.
#[test]
fn a_legacy_session_is_served_whole_once_and_materialized_by_that_read() {
    let state = make_app_state();
    state
        .session_manager
        .seed_legacy_fixture(&crate::session::Session::snapshot(
            "legacy-full".into(),
            state.welcome_cwd.clone(),
            "mock".into(),
            String::new(),
            String::new(),
            vec![
                crate::session::SessionEntry::new_user("user", serde_json::json!("question")),
                crate::session::SessionEntry::new_assistant(serde_json::json!("answer"), vec![]),
            ],
        ))
        .unwrap();
    let revision = state
        .session_manager
        .session_revision("legacy-full")
        .expect("a seeded session has a revision");
    assert!(
        state
            .session_manager
            .cached_display_projection("legacy-full", &revision)
            .is_none(),
        "precondition: the projection is built by the read below"
    );

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd_for("get_session_entries", "legacy-full"),
    ));
    assert_eq!(resp["success"], true, "{resp}");
    let entries = resp["data"]["entries"].as_array().unwrap();
    let texts: Vec<&str> = entries
        .iter()
        .map(|entry| entry["blocks"][0]["text"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(texts, vec!["question", "answer"]);

    // Serving that history is what materializes the session, so the read is a
    // one-shot: what comes out of it is canonical, and every later unbounded read
    // is refused instead of served from a cache that cannot exist — the revision
    // the read started at is never the revision it ends at.
    let second = parse_response(&handle_command_internal(
        &state,
        make_cmd_for("get_session_entries", "legacy-full"),
    ));
    assert_eq!(second["success"], false, "{second}");
    assert_eq!(second["error_code"], "history_paging_required", "{second}");
    let after = state
        .session_manager
        .session_revision("legacy-full")
        .expect("the materialized session has a revision");
    assert!(
        after != revision,
        "the materializing read must move the revision it started at"
    );
    assert!(
        state
            .session_manager
            .cached_display_projection("legacy-full", &after)
            .is_none(),
        "an unmaterialized revision is not cached under the materialized one"
    );
}

/// A session still bound to the legacy journal keeps its workspace, thinking
/// level and parent link out of the transcript, so a run on it records them in
/// its own `session_info` — otherwise reloading the transcript loses them.
///
/// The record it builds is committed through the canonical (format 2) store,
/// whose run metadata is a fixed allowlist (`session/content/metadata.rs::
/// run_fields`). So this scenario drives the control-plane arms and pins the
/// projection that follows them: the run-owned counters survive the commit while
/// the control-plane fields stay in the legacy transcript.
struct OneShotProvider;

#[async_trait::async_trait]
impl crate::types::LLMProvider for OneShotProvider {
    async fn stream_model(
        &self,
        _request: crate::llm::schema::ModelRequest,
    ) -> anyhow::Result<tokio_stream::wrappers::ReceiverStream<crate::llm::schema::ModelStreamEvent>>
    {
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        tx.send(crate::llm::schema::ModelStreamEvent::TextDelta {
            id: "text".into(),
            text: "ok".to_string(),
        })
        .await
        .expect("the channel is open");
        tx.send(crate::llm::schema::ModelStreamEvent::Finish {
            reason: crate::llm::schema::FinishReason::Stop,
            usage: None,
        })
        .await
        .expect("the channel is open");
        drop(tx);
        Ok(tokio_stream::wrappers::ReceiverStream::new(rx))
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_run_on_a_segmentless_session_records_its_control_plane() {
    let state = make_legacy_app_state_with_provider(std::sync::Arc::new(OneShotProvider));
    let session = state.get_session("default").unwrap();
    std::fs::create_dir_all(&session.read().cwd).unwrap();
    assert!(
        !session.read().broadcaster.uses_segmented_storage(),
        "the fixture is the legacy, segment-less shape"
    );

    // Provenance is stamped when the session is created, not by the prompt
    // command, so a legacy session carries it from its own record.
    {
        let mut live = session.write();
        live.created_by = "desktop".to_string();
        live.creator_id = "creator-1".to_string();
        live.source_meta = serde_json::json!({"threadId": "t-1"});
    }

    let mut cmd = make_cmd("prompt");
    cmd.message = "legacy prompt".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    cmd.client_request_id = "legacy-control-plane".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true, "{resp}");

    // The snapshot is written when the run settles, not when it starts.
    let mut settled = false;
    for _ in 0..200 {
        if session.read().scheduler.active().is_none() {
            settled = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(settled, "the one-shot run settles");

    let entries = state
        .session_manager
        .storage()
        .unwrap()
        .entries("default")
        .unwrap();
    let stored = entries
        .iter()
        .rfind(|entry| entry["type"] == "session_info")
        .expect("the settled run writes a session_info snapshot");
    let content = stored["content"]
        .as_object()
        .expect("run metadata is an object");
    for kept in [
        "tokens_in",
        "tokens_out",
        "total_cost",
        "cost_split_complete",
    ] {
        assert!(
            content.contains_key(kept),
            "{kept} survives the run commit: {stored}"
        );
    }
    for projected in ["cwd", "created_by", "creator_id", "source_meta"] {
        assert!(
            !content.contains_key(projected),
            "{projected} belongs to the legacy transcript, not to canonical run metadata: {stored}"
        );
    }
}

/// A session that exists on disk but cannot be re-read must fail the create —
/// never be silently replaced by an empty one.
///
/// This is the shape a fork takes when its parent's transcript is half-written:
/// the row is there, the parse is not. Dropping the reader's error would look
/// exactly like a successful create and would destroy a conversation.
#[test]
fn new_session_refuses_to_replace_an_existing_session_it_cannot_read() {
    let state = make_app_state();
    let created = parse_response(&handle_command_internal(
        &state,
        make_cmd_for("new_session", "ns-corrupt"),
    ));
    assert_eq!(created["success"], true, "{created}");

    let mut history = crate::session::Session::new(".", "mock");
    history.id = "ns-corrupt".into();
    history
        .entries
        .push(crate::session::SessionEntry::run_started("earlier", 1));
    state.session_manager.save(&history).unwrap();

    // Schema-valid JSON of the wrong shape: what a partial write leaves behind.
    // `content_json` is opaque to the reader; the entry metadata is not.
    state
        .session_manager
        .test_execute("UPDATE entries SET metadata_json='[]' WHERE session_id='ns-corrupt'");

    // The premise the guard exists for: present for `contains`, unreadable for
    // `load`.
    assert!(
        state.session_manager.contains("ns-corrupt").unwrap(),
        "the row still exists"
    );
    assert!(
        state.session_manager.load("ns-corrupt").is_err(),
        "the transcript no longer parses"
    );

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd_for("new_session", "ns-corrupt"),
    ));
    assert_eq!(resp["success"], false, "{resp}");
    assert_eq!(resp["error_code"], "session_storage_unavailable", "{resp}");
    // The side effect that must not happen: the original row is still there and
    // was not re-registered as a fresh session.
    assert!(
        state.session_manager.contains("ns-corrupt").unwrap(),
        "the unreadable session must not be dropped"
    );
    // And it must not have been overwritten by a fresh, empty one: the same
    // torn row is still what a reader sees afterwards.
    assert!(
        state.session_manager.load("ns-corrupt").is_err(),
        "a refused create must not replace the torn transcript with an empty one"
    );
}

/// An unbounded compatibility read must report an unreadable transcript as an
/// error, not as an empty history — an empty array is a valid answer, so a
/// client cannot tell "this session said nothing" from "we could not read it".
#[test]
fn an_unbounded_read_reports_a_transcript_it_cannot_load() {
    let state = make_app_state();
    state
        .session_manager
        .seed_legacy_fixture(&crate::session::Session::snapshot(
            "legacy-broken".into(),
            state.welcome_cwd.clone(),
            "mock".into(),
            String::new(),
            String::new(),
            vec![crate::session::SessionEntry::new_user(
                "user",
                serde_json::json!("question"),
            )],
        ))
        .unwrap();
    // A torn write: still valid JSON (the schema's only requirement), but no
    // longer an object, so the reader cannot reconstruct the entry.
    state
        .session_manager
        .test_execute("UPDATE entries SET metadata_json='[]' WHERE session_id='legacy-broken'");
    assert!(
        state.session_manager.load("legacy-broken").is_err(),
        "premise: the transcript cannot be reconstructed"
    );
    assert!(
        state
            .session_manager
            .storage()
            .unwrap()
            .storage_format("legacy-broken")
            .is_ok(),
        "premise: the format itself is readable, so the failure is the load"
    );

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd_for("get_session_entries", "legacy-broken"),
    ));
    assert_eq!(resp["success"], false, "{resp}");
    assert_eq!(resp["error_code"], "session_history_unreadable", "{resp}");
    assert!(
        resp["error"]
            .as_str()
            .unwrap_or_default()
            .contains("Unable to load session history"),
        "{resp}"
    );
    assert_eq!(resp["error_data"]["sessionId"], "legacy-broken");
    assert!(
        resp["data"].get("entries").is_none() || resp["data"]["entries"].is_null(),
        "an unreadable transcript must not be reported as an empty one: {resp}"
    );
}
