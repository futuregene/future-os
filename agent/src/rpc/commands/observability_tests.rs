//! Tests for the read-only observability / export command handlers.

use std::sync::Arc;

use crate::rpc::{SseBroadcaster, SseEvent};

use crate::rpc::commands::observability::{
    page_events_tail, ExportDirGuard, EVENTS_PAGE_BYTE_BUDGET, EVENT_WIRE_OVERHEAD,
    EXPORT_TEST_LOCK,
};
use crate::rpc::commands::test_support::*;
use crate::rpc::handle_command_internal;

#[test]
fn get_state_returns_session_info() {
    let state = make_app_state();
    state
        .get_session("default")
        .unwrap()
        .read()
        .scheduler
        .accept(
            "queued-request",
            Some("queued-run"),
            crate::runtime::BusyPolicy::EnqueueIfBusy,
            serde_json::json!({"message":"later"}),
        )
        .unwrap();
    let cmd = make_cmd("get_state");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert!(resp["data"]["sessionId"].is_string());
    assert_eq!(resp["data"]["agentInstanceId"], "agent-test-instance");
    assert_eq!(resp["data"]["queuedCount"], 1);
    assert_eq!(resp["data"]["queuedRuns"][0]["runId"], "queued-run");
    assert_eq!(resp["data"]["queuedRuns"][0]["displayText"], "later");
}

#[test]
fn get_state_reports_a_queued_prompts_files_with_their_size() {
    // A waiting message is still editable, and a client cannot offer to take a
    // photo off one it cannot see. The size is measured here so the row can be
    // drawn (and its upload budget accounted for) without a second question.
    let state = make_app_state();
    let path = std::env::temp_dir().join(format!(
        "futureos-queued-attachment-{}.txt",
        crate::utils::generate_id()
    ));
    std::fs::write(&path, b"hello queue").expect("write attachment");
    state
        .get_session("default")
        .unwrap()
        .read()
        .scheduler
        .accept(
            "queued-with-files",
            Some("queued-files"),
            crate::runtime::BusyPolicy::EnqueueCoalescing,
            serde_json::json!({
                "message": "look at this",
                "attachments": [{
                    "path": path.display().to_string(),
                    "kind": "image",
                    "name": "photo.png",
                }],
            }),
        )
        .unwrap();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("get_state")));
    let rows = &resp["data"]["queuedRuns"];
    assert_eq!(rows[0]["attachments"][0]["name"], "photo.png");
    assert_eq!(rows[0]["attachments"][0]["kind"], "image");
    assert_eq!(
        rows[0]["attachments"][0]["path"],
        path.display().to_string()
    );
    assert_eq!(rows[0]["attachments"][0]["size"], 11);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn get_state_reports_no_files_for_a_text_only_queued_prompt() {
    // The older row shape (and every text-only send): an empty list, not a
    // missing field a client would have to guess about.
    let state = make_app_state();
    state
        .get_session("default")
        .unwrap()
        .read()
        .scheduler
        .accept(
            "queued-text",
            Some("queued-text"),
            crate::runtime::BusyPolicy::EnqueueIfBusy,
            serde_json::json!({"message": "later"}),
        )
        .unwrap();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("get_state")));
    assert_eq!(
        resp["data"]["queuedRuns"][0]["attachments"]
            .as_array()
            .expect("a list")
            .len(),
        0
    );
}

#[test]
fn get_state_reports_manual_compaction_in_progress() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .compaction_in_progress
        .store(true, std::sync::atomic::Ordering::Release);

    let resp = parse_response(&handle_command_internal(&state, make_cmd("get_state")));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["isCompacting"], true);
}

#[test]
fn get_state_reports_pending_approvals_for_owning_session() {
    let state = make_app_state();
    state
        .approval_gate
        .insert_pending_for_test("approval_req1", "default");
    state
        .approval_gate
        .insert_pending_for_test("approval_req2", "other-session");

    let resp = parse_response(&handle_command_internal(&state, make_cmd("get_state")));
    assert_eq!(resp["success"], true);
    // Only the session's own pending requests surface — never another
    // session's (ownership rule, same as approval decisions).
    let pending = resp["data"]["pendingApprovals"].as_array().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0]["approval_request_id"], "approval_req1");
    assert_eq!(pending[0]["session_id"], "default");
}

#[test]
fn get_state_pending_approvals_empty_when_none() {
    let state = make_app_state();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("get_state")));
    assert_eq!(resp["success"], true);
    assert_eq!(
        resp["data"]["pendingApprovals"].as_array().unwrap().len(),
        0
    );
}

#[test]
fn get_state_reports_interrupted_run_when_journal_unterminated() {
    let state = make_app_state();
    // Each make_app_state() now gets an isolated temp session dir (see
    // test_session_dir), so this test no longer shares a file with other
    // tests; the explicit id just names the session under test. get_state
    // hydrates the session from disk on demand.
    let session_id = "gi-interrupted";
    let info = crate::session::SessionEntry::session_info(
        serde_json::json!({"cwd": state.welcome_cwd, "model": "mock", "session_name": "n"}),
        "mock".to_string(),
        "low".to_string(),
    );
    let session = crate::session::Session::snapshot(
        session_id.to_string(),
        state.welcome_cwd.clone(),
        "mock".to_string(),
        "n".to_string(),
        String::new(),
        vec![
            info,
            crate::session::SessionEntry::new_user("user", serde_json::json!("hi")),
            crate::session::SessionEntry::run_started("run-interrupted", 3),
        ],
    );
    state.session_manager.save(&session).unwrap();

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd_for("get_state", session_id),
    ));
    assert_eq!(resp["success"], true);
    // No live run, so activeRun is null and the unterminated run is surfaced
    // as interrupted_by_restart for the GUI's startup reconcile to consume.
    assert!(resp["data"]["activeRun"].is_null());
    assert_eq!(resp["data"]["interruptedRun"]["runId"], "run-interrupted");
    assert_eq!(
        resp["data"]["interruptedRun"]["state"],
        crate::session::RUN_STATE_INTERRUPTED_BY_RESTART
    );
    let _ = state.session_manager.delete(session_id);
}

#[test]
fn get_state_omits_interrupted_run_once_terminal_present() {
    let state = make_app_state();
    let session_id = "gi-terminal";
    let info = crate::session::SessionEntry::session_info(
        serde_json::json!({"cwd": state.welcome_cwd, "model": "mock", "session_name": "n"}),
        "mock".to_string(),
        "low".to_string(),
    );
    let session = crate::session::Session::snapshot(
        session_id.to_string(),
        state.welcome_cwd.clone(),
        "mock".to_string(),
        "n".to_string(),
        String::new(),
        vec![
            info,
            crate::session::SessionEntry::new_user("user", serde_json::json!("hi")),
            crate::session::SessionEntry::run_started("run-done", 1),
            crate::session::SessionEntry::run_terminal(
                "run-done",
                crate::session::RUN_STATE_COMPLETED,
                5,
                50,
                None,
            ),
        ],
    );
    state.session_manager.save(&session).unwrap();

    let mut command = make_cmd_for("get_state", session_id);
    command.run_id = "run-done".to_string();
    let resp = parse_response(&handle_command_internal(&state, command));
    assert_eq!(resp["success"], true);
    assert!(resp["data"]["activeRun"].is_null());
    assert!(resp["data"]["interruptedRun"].is_null());
    assert_eq!(resp["data"]["requestedRun"]["runId"], "run-done");
    assert_eq!(
        resp["data"]["requestedRun"]["status"],
        crate::session::RUN_STATE_COMPLETED
    );
    let _ = state.session_manager.delete(session_id);
}

#[test]
fn get_state_preserves_markerless_legacy_history_without_reporting_interruption() {
    // Backward compatibility: sessions written before run lifecycle markers
    // (run_started/run_terminal) existed carry no run identity in their
    // JSONL. They must never be misclassified as an interrupted run, and
    // the compatibility read must not rewrite or discard their history
    // (no run_id backfill is performed on legacy data).
    let state = make_app_state();
    let session_id = "gi-legacy";
    let info = crate::session::SessionEntry::session_info(
        serde_json::json!({"cwd": state.welcome_cwd, "model": "mock", "session_name": "n"}),
        "mock".to_string(),
        "low".to_string(),
    );
    let session = crate::session::Session::snapshot(
        session_id.to_string(),
        state.welcome_cwd.clone(),
        "mock".to_string(),
        "n".to_string(),
        String::new(),
        vec![
            info,
            crate::session::SessionEntry::new_user("user", serde_json::json!("legacy message")),
            crate::session::SessionEntry::new_assistant(serde_json::json!("legacy reply"), vec![]),
        ],
    );
    state.session_manager.save(&session).unwrap();

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd_for("get_state", session_id),
    ));
    assert_eq!(resp["success"], true);
    assert!(resp["data"]["activeRun"].is_null());
    // No run_started marker → nothing unterminated → not interrupted.
    assert!(resp["data"]["interruptedRun"].is_null());
    let loaded = state.session_manager.load(session_id).unwrap();
    assert!(loaded.entries.iter().any(|entry| entry
        .content
        .as_ref()
        .and_then(|content| content.as_array())
        .and_then(|blocks| blocks.first())
        .and_then(|block| block.get("text"))
        .and_then(|text| text.as_str())
        == Some("legacy message")));
    assert!(loaded.entries.iter().any(|entry| entry
        .content
        .as_ref()
        .and_then(|content| content.as_array())
        .and_then(|blocks| blocks.first())
        .and_then(|block| block.get("text"))
        .and_then(|text| text.as_str())
        == Some("legacy reply")));
    assert!(loaded
        .entries
        .iter()
        .all(|entry| { !is_lifecycle_marker(entry.entry_type.as_str()) }));
    let _ = state.session_manager.delete(session_id);
}

#[test]
fn get_messages_returns_empty() {
    let state = make_app_state();
    let cmd = make_cmd("get_messages");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert!(resp["data"]["messages"].is_array());
}

/// A paged `get_messages` answers from the transcript alone: it resolves the
/// offset against `entries`, hydrates only that page, and reports the page and
/// the conversation's message count. The whole branch used to be unexecuted —
/// the only `get_messages` tests either sent no page (the in-memory list) or
/// failed before the handler (unknown session, unloaded history), so nothing
/// pinned the offset/limit arithmetic that keeps a 25,000-entry conversation
/// from being serialised into one reply.
#[test]
fn paged_get_messages_answers_only_the_requested_slice() {
    let state = make_app_state();
    let session_id = "gi-paged";
    let info = crate::session::SessionEntry::session_info(
        serde_json::json!({"cwd": state.welcome_cwd, "model": "mock", "session_name": "n"}),
        "mock".to_string(),
        "low".to_string(),
    );
    let session = crate::session::Session::snapshot(
        session_id.to_string(),
        state.welcome_cwd.clone(),
        "mock".to_string(),
        "n".to_string(),
        String::new(),
        vec![
            info,
            crate::session::SessionEntry::new_user("user", serde_json::json!("first")),
            crate::session::SessionEntry::new_assistant(serde_json::json!("second"), vec![]),
            crate::session::SessionEntry::new_user("user", serde_json::json!("third")),
        ],
    );
    state.session_manager.save(&session).unwrap();

    let mut cmd = make_cmd_for("get_messages", session_id);
    cmd.offset = Some(1);
    cmd.limit = Some(1);
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(resp["data"]["total"], 3, "{resp}");
    assert_eq!(resp["data"]["offset"], 1, "{resp}");
    assert_eq!(resp["data"]["nextOffset"], 2, "{resp}");
    assert_eq!(resp["data"]["hasMore"], true, "{resp}");
    let messages = resp["data"]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1, "{resp}");
    assert_eq!(messages[0]["role"], "assistant", "{resp}");
    assert_eq!(messages[0]["blocks"][0]["text"], "second", "{resp}");

    // A page past the end is empty rather than an error, and reports no more.
    let mut cmd = make_cmd_for("get_messages", session_id);
    cmd.offset = Some(3);
    cmd.limit = Some(2);
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(resp["data"]["total"], 3, "{resp}");
    assert_eq!(resp["data"]["hasMore"], false, "{resp}");
    assert!(resp["data"]["messages"].as_array().unwrap().is_empty());
    let _ = state.session_manager.delete(session_id);
}

/// A paged read whose storage is unopenable reports the read failure as the
/// command's error, not as an empty page: a client paging a conversation must be
/// able to tell "no more messages" from "the store could not be read".
#[test]
fn paged_get_messages_reports_a_storage_failure_instead_of_an_empty_page() {
    let dir = test_session_dir();
    // A directory where the database file belongs makes every open fail.
    std::fs::create_dir_all(dir.join("agent.db")).unwrap();
    let state = make_app_state_with(
        dir,
        std::sync::Arc::new(crate::runtime::GlobalQueueBudget::defaults()),
    );
    let mut cmd = make_cmd("get_messages");
    cmd.offset = Some(0);
    cmd.limit = Some(5);
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false, "{resp}");
    assert!(
        resp["error"]
            .as_str()
            .unwrap_or_default()
            .contains("Unable to read conversation messages"),
        "{resp}"
    );
}

#[test]
fn get_session_stats_works() {
    let state = make_app_state();
    let cmd = make_cmd("get_session_stats");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert!(resp["data"]["sessionId"].is_string());
}

#[test]
fn get_runtime_metrics_exposes_five_observability_values() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    let (runtime, broadcaster) = {
        let session = session.read();
        (session.runtime.clone(), session.broadcaster.clone())
    };
    let lease = runtime.begin(Some("run-metrics"), None).unwrap();
    broadcaster.record_lag();

    let cmd = make_cmd("get_runtime_metrics");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert!(resp["data"]["sessionId"].is_string());
    assert_eq!(resp["data"]["activeRunGauge"], 1);
    assert_eq!(resp["data"]["activeRunId"], "run-metrics");
    assert_eq!(resp["data"]["broadcastLag"], 1);
    for field in ["staleEpochDrops", "persistenceDegraded", "ringTruncations"] {
        assert_eq!(resp["data"][field], 0, "unexpected {field}");
    }

    assert!(runtime.begin_finalizing(&lease));
    assert!(runtime.finish(&lease));
}

#[test]
fn get_state_emits_canonical_session_name() {
    let state = make_app_state();
    state.sessions.read()["default"]
        .write()
        .set_session_name("My session");
    let resp = parse_response(&handle_command_internal(&state, make_cmd("get_state")));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["sessionName"], "My session");
    // Canonical only — no legacy snake_case alias.
    assert!(resp["data"].get("session_name").is_none());
    // Spot-check canonical camelCase keys around it.
    assert!(resp["data"].get("agentInstanceId").is_some());
    assert!(resp["data"].get("autoCompactionEnabled").is_some());
    assert!(resp["data"].get("queuedCount").is_some());
}

#[test]
fn get_events_since_rejects_unknown_run() {
    let state = make_app_state();
    let mut cmd = make_cmd("get_events_since");
    cmd.run_id = "run_1".to_string();
    cmd.since_idx = -1;
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .is_some_and(|error| error.contains("not configured") || error.contains("not known")));
}

#[test]
fn get_events_since_accepts_a_settled_run_whose_token_stream_was_retired() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    let broadcaster = session.read().broadcaster.clone();
    broadcaster.start_run("retired-run".into(), 1);
    broadcaster.broadcast(SseEvent::new("agent_start", serde_json::json!({})));
    broadcaster.broadcast(SseEvent::new("agent_end", serde_json::json!({})));
    broadcaster.flush_journal().unwrap();
    // A settled run's transcript keeps its `runs` row after the token journal
    // that replayed it is retired. Clients still ask for that historical run's
    // events, so the session must recognise it even with no stream left.
    state.session_manager.test_execute(
        "INSERT INTO runs(session_id,run_id,status,started_at_ms,completed_at_ms) \
         VALUES ('default','retired-run','completed',1,2)",
    );
    let retired = state
        .session_manager
        .storage()
        .unwrap()
        .auto_retire_settled_streams()
        .unwrap();
    assert_eq!(retired, 1, "the settled stream must have been retired");
    broadcaster.start_run("current-run".into(), 2);

    let mut cmd = make_cmd("get_events_since");
    cmd.run_id = "retired-run".into();
    cmd.since_idx = -1;
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true, "retired run must replay: {resp}");
    assert_eq!(resp["data"]["runId"], "retired-run");
    assert!(resp["data"]["events"].as_array().unwrap().is_empty());
    assert!(!resp["data"]["hasMore"].as_bool().unwrap_or(false));

    // A snapshot bootstrap falls back to that same empty replay instead of
    // failing as an unknown run.
    let mut snapshot = make_cmd("get_run_snapshot");
    snapshot.run_id = "retired-run".into();
    let snapshot = parse_response(&handle_command_internal(&state, snapshot));
    assert_eq!(snapshot["success"], false);
    assert_eq!(snapshot["error_code"], "run_snapshot_unavailable");
}

#[test]
fn get_run_snapshot_reuses_active_projection_and_folds_completed_journal() {
    assert_live_and_historical_snapshot(false);
}

#[test]
fn canonical_snapshots_keep_the_same_payload_and_content_ranges_as_live() {
    assert_live_and_historical_snapshot(true);
}

fn assert_live_and_historical_snapshot(canonical: bool) {
    // The data carrier is JSON text; object key order may differ when a
    // canonical range is hydrated. Compare every envelope/payload field.
    let normalize = |mut data: serde_json::Value| {
        for event in data["projection"]["events"].as_array_mut().unwrap() {
            event["data"] = serde_json::from_str(event["data"].as_str().unwrap()).unwrap();
        }
        data
    };
    let state = if canonical {
        make_app_state()
    } else {
        make_legacy_app_state()
    };
    let session = state.get_session("default").unwrap();
    let b = session.read().broadcaster.clone();
    b.start_run("snapshot-run".into(), 1);
    b.broadcast(SseEvent::new(
        "agent_start",
        serde_json::json!({"started_at_ms":1}),
    ));
    for _ in 0..3000 {
        b.broadcast(SseEvent::new("text_chunk", serde_json::json!({"text":"x"})));
    }
    let read = || {
        let mut cmd = make_cmd("get_run_snapshot");
        cmd.run_id = "snapshot-run".into();
        parse_response(&handle_command_internal(&state, cmd))
    };
    let active = read();
    assert_eq!(active["success"], true);
    assert_eq!(active["data"]["watermark"], 3000);
    assert_eq!(active["data"]["runSnapshot"], true);
    assert_eq!(
        active["data"]["projection"]["events"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    // Switch the live run: the same historical bootstrap is now folded from
    // the real journal, not a partial ring or a different run's projection.
    b.start_run("next".into(), 2);
    let historical = read();
    assert_eq!(historical["success"], true);
    assert_json_eq(
        &normalize(historical["data"].clone()),
        &normalize(active["data"].clone()),
    );

    // The same equivalence must hold for a run full of tool calls, where the
    // live projection and the journal fold reach the argument de-duplication
    // from opposite directions (in-memory entries vs. re-folded journal rows).
    b.start_run("tools".into(), 4);
    b.broadcast(SseEvent::new(
        "agent_start",
        serde_json::json!({"started_at_ms":1}),
    ));
    for tool in 0..3 {
        let args = format!("{{\"command\":\"echo {tool}\"}}");
        b.broadcast(SseEvent::new(
            "tool_start",
            serde_json::json!({"tool_id": format!("call-{tool}"), "phase": "input", "tool_args": ""}),
        ));
        for character in args.chars() {
            b.broadcast(SseEvent::new(
                "tool_delta",
                serde_json::json!({"tool_id": format!("call-{tool}"), "text": character.to_string()}),
            ));
        }
        b.broadcast(SseEvent::new(
            "tool_start",
            serde_json::json!({"tool_id": format!("call-{tool}"), "phase": "execution",
                               "tool_args": serde_json::from_str::<serde_json::Value>(&args).unwrap()}),
        ));
        b.broadcast(SseEvent::new(
            "tool_end",
            serde_json::json!({"tool_id": format!("call-{tool}"), "text": "ok"}),
        ));
    }
    b.broadcast(SseEvent::new(
        "agent_end",
        serde_json::json!({"duration_ms": 1}),
    ));
    let mut live_tools = make_cmd("get_run_snapshot");
    live_tools.run_id = "tools".into();
    let live = parse_response(&handle_command_internal(&state, live_tools));
    assert_eq!(live["success"], true);
    b.start_run("next-again".into(), 5);
    let mut folded_tools = make_cmd("get_run_snapshot");
    folded_tools.run_id = "tools".into();
    let folded = parse_response(&handle_command_internal(&state, folded_tools));
    assert_eq!(folded["success"], true);
    assert_json_eq(
        &normalize(folded["data"].clone()),
        &normalize(live["data"].clone()),
    );
    // The duplicate argument fragments are gone, and each call keeps exactly
    // the two starts that describe it (input, then execution).
    let events = folded["data"]["projection"]["events"].as_array().unwrap();
    if canonical {
        let deltas = events
            .iter()
            .filter(|event| event["type"] == "tool_delta")
            .collect::<Vec<_>>();
        assert_eq!(
            deltas.len(),
            3,
            "canonical snapshots retain one coalesced range for each tool"
        );
        for event in deltas {
            let payload: serde_json::Value =
                serde_json::from_str(event["data"].as_str().unwrap()).unwrap();
            assert!(payload["content_key"].is_string());
            assert_eq!(
                payload["content_bytes"].as_u64().unwrap() as usize,
                payload["text"].as_str().unwrap().len()
            );
        }
    } else {
        assert!(events.iter().all(|event| event["type"] != "tool_delta"));
    }
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "tool_start")
            .count(),
        6
    );
    if canonical {
        return;
    } // Raw-row corruption applies only to the legacy layout.
      // A missing interior journal event must not become a trusted snapshot.
    state
        .session_manager
        .test_execute("DELETE FROM run_events WHERE run_id='snapshot-run' AND idx=10");
    assert_eq!(read()["success"], false);
    b.start_run("snapshot-run".into(), 3);
    assert_eq!(
        read()["success"],
        false,
        "recovered live projection must not hide a journal gap"
    );
}

#[test]
fn get_run_snapshot_rejects_unknown_and_explicitly_falls_back_for_empty_or_oversize() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    let b = session.read().broadcaster.clone();
    let read = |run: &str| {
        let mut cmd = make_cmd("get_run_snapshot");
        cmd.run_id = run.into();
        parse_response(&handle_command_internal(&state, cmd))
    };
    assert_eq!(read("absent")["success"], false);
    b.start_run("empty".into(), 1);
    assert_eq!(read("empty")["error_code"], "run_snapshot_unavailable");
    // Memory-only avoids writing this intentionally oversized fixture to disk.
    let b = Arc::new(SseBroadcaster::new());
    session.write().broadcaster = b.clone();
    b.start_run("large".into(), 1);
    b.broadcast(SseEvent::new(
        "text_chunk",
        serde_json::json!({"text":"x".repeat(EVENTS_PAGE_BYTE_BUDGET)}),
    ));
    let response = read("large");
    assert_eq!(response["success"], false);
    assert_eq!(response["error_code"], "run_snapshot_too_large");
}

#[test]
fn page_events_tail_unlimited_without_max_events() {
    let events = vec![chunk_event(10); 3];
    for max_events in [0, -1] {
        let (page, has_more) = page_events_tail(events.clone(), max_events);
        assert_eq!(page.len(), 3);
        assert!(!has_more);
    }
}

#[test]
fn page_events_tail_count_cap_sets_has_more() {
    let events = vec![chunk_event(10); 5];
    let (page, has_more) = page_events_tail(events, 2);
    assert_eq!(page.len(), 2);
    assert!(has_more);

    // Exact fit: no tail remains, has_more stays false.
    let events = vec![chunk_event(10); 2];
    let (page, has_more) = page_events_tail(events, 2);
    assert_eq!(page.len(), 2);
    assert!(!has_more);
}

#[test]
fn page_events_tail_byte_budget_cuts_before_count_cap() {
    // Events sized to exactly a quarter of the budget (data = text plus
    // the 11-byte `{"text":""}` JSON envelope): four fit, the fifth is
    // cut even though the count cap allows more.
    let quarter = EVENTS_PAGE_BYTE_BUDGET / 4 - EVENT_WIRE_OVERHEAD - 11;
    let events = vec![chunk_event(quarter); 5];
    let (page, has_more) = page_events_tail(events, 10);
    assert_eq!(page.len(), 4);
    assert!(has_more);
}

#[test]
fn page_events_tail_oversized_first_event_still_progresses() {
    // A single event larger than the budget must still go out alone —
    // otherwise the caller's cursor never advances and paging deadlocks.
    let events = vec![chunk_event(EVENTS_PAGE_BYTE_BUDGET + 1), chunk_event(10)];
    let (page, has_more) = page_events_tail(events, 10);
    assert_eq!(page.len(), 1);
    assert!(has_more);
}

#[test]
fn get_events_since_flags_a_window_whose_head_the_journal_lost() {
    let state = make_legacy_app_state();
    let session = state.get_session("default").expect("default session");
    session
        .read()
        .broadcaster
        .configure_legacy_journal("default", &state.session_manager)
        .expect("bind the session journal");
    // The journal keeps idx 100..=104 only — a reclaimed prefix. A consumer
    // holding 0..0 asks for a window whose start no longer exists.
    let store = state.session_manager.storage().expect("session storage");
    let rows: Vec<serde_json::Value> = (100..=104)
        .map(|idx| {
            serde_json::json!({
                "event_type": "text_chunk",
                "data": serde_json::json!({"text": format!("chunk-{idx}")}).to_string(),
                "run_id": "run-gap",
                "epoch": 1,
                "idx": idx,
                "session_id": "default",
                "event_id": format!("default:run-gap:1:{idx}"),
                "timestamp": "2026-01-01T00:00:00Z",
                "session_idx": -1,
                "run_sequence": 1,
            })
        })
        .collect();
    store
        .db
        .call(move |db| {
            let tx = db.transaction()?;
            for row in rows {
                crate::session::sqlite_store::insert_event_record(&tx, "default", row)?;
            }
            tx.commit()?;
            Ok(())
        })
        .expect("seed the journal");

    let mut cmd = make_cmd("get_events_since");
    cmd.run_id = "run-gap".to_string();
    cmd.since_idx = 0;
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let data = &resp["data"];
    assert_eq!(
        data["events"].as_array().expect("events").len(),
        5,
        "the window itself is still served"
    );
    assert_eq!(
        data["truncated"], true,
        "a window that starts above the requested cursor must say so"
    );

    // The cursor the journal still honours is a plain continuation.
    let mut cmd = make_cmd("get_events_since");
    cmd.run_id = "run-gap".to_string();
    cmd.since_idx = 100;
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(
        resp["data"]["events"].as_array().expect("events").len(),
        4,
        "the tail after the cursor"
    );
    assert_eq!(resp["data"]["truncated"], false);
}

#[test]
fn get_events_since_pages_a_live_run_with_max_events() {
    let state = make_app_state();
    let session = state.get_session("default").expect("default session");
    let broadcaster = {
        let sess = session.read();
        sess.broadcaster.start_run("run_page".to_string(), 1);
        sess.broadcaster.clone()
    };
    for idx in 0..5 {
        broadcaster.broadcast(SseEvent::new(
            "text_chunk",
            serde_json::json!({"text": format!("chunk-{idx}")}),
        ));
    }

    // Page 1: since the beginning, two events per page.
    let mut cmd = make_cmd("get_events_since");
    cmd.run_id = "run_page".to_string();
    cmd.since_idx = -1;
    cmd.max_events = 2;
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let data = &resp["data"];
    // The paged envelope must still encode its typed payload.
    assert!(future_rpc::encode::response_payload("get_events_since", data).is_some());
    let events = data["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(data["hasMore"], true);
    assert_eq!(events[0]["idx"], 0);
    assert_eq!(events[1]["idx"], 1);

    // Page 2 follows from the last idx; the final page reports no tail.
    let mut cursor = events.last().unwrap()["idx"].as_i64().unwrap();
    let mut seen = events.len();
    loop {
        let mut cmd = make_cmd("get_events_since");
        cmd.run_id = "run_page".to_string();
        cmd.since_idx = cursor;
        cmd.max_events = 2;
        let resp = parse_response(&handle_command_internal(&state, cmd));
        let data = &resp["data"];
        let events = data["events"].as_array().unwrap();
        seen += events.len();
        let has_more = data["hasMore"].as_bool().unwrap_or(false);
        if let Some(last) = events.last() {
            cursor = last["idx"].as_i64().unwrap();
        }
        if !has_more {
            break;
        }
        assert!(!events.is_empty(), "has_more page must not be empty");
    }
    assert_eq!(seen, 5);
    assert_eq!(cursor, 4);

    // Legacy unpaged read: the whole tail, no hasMore key on the wire.
    let mut cmd = make_cmd("get_events_since");
    cmd.run_id = "run_page".to_string();
    cmd.since_idx = -1;
    let resp = parse_response(&handle_command_internal(&state, cmd));
    let data = &resp["data"];
    assert_eq!(data["events"].as_array().unwrap().len(), 5);
    assert!(data.get("hasMore").is_none());
}

#[test]
#[cfg(not(windows))]
fn export_html_writes_file() {
    let _gate = EXPORT_TEST_LOCK.lock();
    let state = make_app_state();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("export_html")));
    assert_eq!(resp["success"], true);
    let path = resp["data"]["path"].as_str().unwrap();
    assert!(path.contains("future_agent_export_"));
    let _ = std::fs::remove_file(path);
}

#[test]
fn get_session_events_since_returns_empty_tail() {
    let state = make_app_state();
    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("get_session_events_since"),
    ));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["events"], serde_json::json!([]));
}

// ── coverage batch 1: switch/delete session ─────────────────────────────

#[test]
fn get_session_events_since_returns_events_then_journal_error() {
    let state = make_app_state();
    // Broadcast a session-level event so the journal has content.
    let mut cmd = make_cmd("set_model");
    cmd.model_id = "mock".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);

    let mut cmd = make_cmd("get_session_events_since");
    cmd.since_idx = -1;
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let events = resp["data"]["events"].as_array().unwrap();
    assert!(!events.is_empty());
    assert_eq!(events[0]["type"], "model_changed");

    // A directory where the journal file should be breaks reads.
    state
        .session_manager
        .test_execute("DROP TABLE stream_changes");
    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("get_session_events_since"),
    ));
    assert_eq!(resp["success"], false);
}

#[test]
fn get_events_since_returns_projection_over_truncated_ring() {
    let state = make_app_state();
    {
        let session = state.get_session("default").unwrap();
        let mut sess = session.write();
        // No journal configured → a cursor older than the in-memory ring
        // returns a compressed projection instead of a partial tail.
        sess.broadcaster = Arc::new(SseBroadcaster::new());
        sess.broadcaster.start_run("run-ring".to_string(), 1);
        for i in 0..2100 {
            sess.broadcaster
                .broadcast(SseEvent::new("text_chunk", serde_json::json!({"i": i})));
        }
    }
    let mut cmd = make_cmd("get_events_since");
    cmd.run_id = "run-ring".to_string();
    cmd.since_idx = 0;
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert!(!resp["data"]["projection"].is_null());
}

/// Replace the resident test session's messages with `messages`. The resident
/// session is constructed with `history_loaded = true`, so the dispatcher's
/// hydration gate is a no-op and the handler projects exactly these.
fn seed_messages(state: &crate::rpc::AppState, messages: Vec<crate::types::AgentMessage>) {
    let session = state.sessions.read().get("default").cloned().unwrap();
    *session.read().messages.write() = messages;
}

fn user_message(text: &str, metadata: serde_json::Value) -> crate::types::AgentMessage {
    crate::types::AgentMessage {
        role: "user".to_string(),
        content: vec![crate::types::ContentBlock::Text {
            text: text.to_string(),
        }],
        metadata: metadata.as_object().cloned(),
        ..Default::default()
    }
}

#[test]
fn get_messages_lifts_the_run_id_out_of_the_metadata_blob() {
    let state = make_app_state();
    seed_messages(
        &state,
        vec![user_message(
            "怎么导出？",
            serde_json::json!({"run_id": "run-7", "custom": "kept"}),
        )],
    );

    let resp = parse_response(&handle_command_internal(&state, make_cmd("get_messages")));
    assert_eq!(resp["success"], true, "{resp}");
    let messages = resp["data"]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1, "{resp}");
    assert_eq!(messages[0]["role"], "user");
    // The run id is projected into its own field...
    assert_eq!(messages[0]["runId"], "run-7");
    // ...and removed from the metadata blob, which keeps everything else so a
    // client cannot tell "no run" from "field dropped".
    let metadata = &messages[0]["metadata"];
    assert!(metadata.get("run_id").is_none(), "metadata: {metadata}");
    assert_eq!(metadata["custom"], "kept");
    // The message body arrives as typed blocks (CJK preserved byte-for-byte).
    let blocks = messages[0]["blocks"].as_array().unwrap();
    assert!(
        blocks
            .iter()
            .any(|block| block["kind"] == "text" && block["text"] == "怎么导出？"),
        "blocks: {blocks:?}"
    );
}

#[test]
fn export_html_writes_the_transcript_to_the_configured_directory() {
    // `export_html_writes_file` is `cfg(not(windows))` because the production
    // base directory is `/tmp`; driving the same success path through the
    // test-only override exercises it on every platform.
    let _gate = EXPORT_TEST_LOCK.lock();
    let dir = tempfile::tempdir().unwrap();
    let _guard = ExportDirGuard::new(dir.path().to_path_buf());

    let state = make_app_state();
    seed_messages(
        &state,
        vec![
            user_message("怎么导出？", serde_json::json!({})),
            crate::types::AgentMessage {
                role: "assistant".to_string(),
                content: vec![
                    crate::types::ContentBlock::reasoning("先找导出命令", Default::default()),
                    crate::types::ContentBlock::Text {
                        text: "用 export_html".to_string(),
                    },
                    crate::types::ContentBlock::ToolCall {
                        id: "call-1".to_string(),
                        name: "shell".to_string(),
                        args: serde_json::json!({"command": "future session export s1"}),
                        provider_metadata: Default::default(),
                    },
                ],
                ..Default::default()
            },
            crate::types::AgentMessage {
                role: "tool".to_string(),
                name: "shell".to_string(),
                content: vec![crate::types::ContentBlock::ToolResult {
                    tool_call_id: "call-1".to_string(),
                    content: "/tmp/session.html".to_string(),
                    is_error: false,
                }],
                ..Default::default()
            },
        ],
    );

    let resp = parse_response(&handle_command_internal(&state, make_cmd("export_html")));
    assert_eq!(resp["success"], true, "{resp}");
    let path = std::path::PathBuf::from(resp["data"]["path"].as_str().unwrap());
    assert_eq!(
        path.parent().unwrap(),
        dir.path(),
        "export landed elsewhere"
    );
    assert!(path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("future_agent_export_default_"));
    let html = std::fs::read_to_string(&path).unwrap();
    assert!(html.contains("怎么导出？"), "user turn missing from export");
    assert!(
        html.contains("用 export_html"),
        "answer missing from export"
    );
    assert!(
        html.contains("<details class=\"fold thinking\">"),
        "thinking is not folded in the export"
    );
    assert!(
        html.contains("<details class=\"fold tool\">"),
        "tool call is not folded in the export"
    );
    assert!(
        html.contains("future session export s1") && html.contains("/tmp/session.html"),
        "the call and its result do not meet in the export"
    );
}

#[test]
fn export_html_reports_write_failure() {
    let _gate = EXPORT_TEST_LOCK.lock();
    let _guard = ExportDirGuard::new(std::path::PathBuf::from(
        "/definitely/not/a/real/export/dir",
    ));
    let state = make_app_state();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("export_html")));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("failed to write file"));
}

#[test]
fn replay_window_does_not_grow_while_following_pages() {
    let state = make_app_state();
    let broadcaster = state
        .get_session("default")
        .unwrap()
        .read()
        .broadcaster
        .clone();
    broadcaster.start_run("pinned".into(), 1);
    for _ in 0..5 {
        broadcaster.broadcast(SseEvent::new("text_chunk", serde_json::json!({"text":"x"})));
    }
    let mut first = make_cmd("get_events_since");
    first.run_id = "pinned".into();
    first.since_idx = -1;
    first.max_events = 2;
    let first = parse_response(&handle_command_internal(&state, first));
    assert_eq!(first["data"]["watermark"], 4);
    assert_eq!(first["data"]["hasMore"], true);
    for _ in 0..5 {
        broadcaster.broadcast(SseEvent::new(
            "text_chunk",
            serde_json::json!({"text":"later"}),
        ));
    }
    let mut next = make_cmd("get_events_since");
    next.run_id = "pinned".into();
    next.since_idx = 1;
    next.max_events = 100;
    next.replay_until_idx = Some(4);
    let next = parse_response(&handle_command_internal(&state, next));
    assert_eq!(next["data"]["watermark"], 4);
    assert!(next["data"]["hasMore"].is_null() || next["data"]["hasMore"] == false);
    let events = next["data"]["events"].as_array().unwrap();
    assert_eq!(
        events
            .iter()
            .map(|event| event["idx"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        vec![2, 3, 4]
    );
}
