//! Tests for the run-lifecycle command handlers.

use std::sync::Arc;

use crate::rpc::ApprovalDecisionStatus;

use crate::rpc::commands::test_support::*;
use crate::rpc::handle_command_internal;

#[test]
fn prompt_rejects_unknown_busy_policy_with_stable_code() {
    let state = make_app_state();
    let mut cmd = make_cmd("prompt");
    cmd.message = "hello".to_string();
    cmd.busy_policy = "frobnicate".to_string();

    let resp = parse_response(&handle_command_internal(&state, cmd));

    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "invalid_busy_policy");
    assert_eq!(resp["error_data"]["provided"], "frobnicate");
}

#[test]
fn prompt_enqueue_if_busy_returns_canonical_queued_ack() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    let active = session
        .read()
        .runtime
        .begin(Some("run-active"), Some("request-active"))
        .unwrap();
    assert_eq!(active.run_id, "run-active");

    let mut cmd = make_cmd("prompt");
    cmd.message = "queued later".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    cmd.client_request_id = "request-next".to_string();

    let resp = parse_response(&handle_command_internal(&state, cmd));

    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["accepted_state"], "queued");
    assert_eq!(resp["data"]["queue_position"], 1);
    assert_eq!(
        session.read().scheduler.queued()[0].client_request_id,
        "request-next"
    );
}

#[test]
fn cancel_queued_run_removes_only_the_requested_run() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .runtime
        .begin(Some("run-active"), Some("request-active"))
        .unwrap();
    for number in 1..=2 {
        let mut prompt = make_cmd("prompt");
        prompt.message = format!("queued {number}");
        prompt.busy_policy = "enqueue_if_busy".to_string();
        prompt.client_request_id = format!("request-{number}");
        prompt.requested_run_id = format!("run-{number}");
        assert_eq!(
            parse_response(&handle_command_internal(&state, prompt))["success"],
            true
        );
    }

    let mut cancel = make_cmd("cancel_queued_run");
    cancel.run_id = "run-1".to_string();
    let response = parse_response(&handle_command_internal(&state, cancel));
    assert_eq!(response["success"], true);
    assert_eq!(response["data"]["state"], "cancelled");
    assert!(session.read().scheduled_setting_summary("run-1").is_none());
    assert_eq!(
        session
            .read()
            .scheduler
            .queued()
            .iter()
            .map(|run| run.run_id.as_str())
            .collect::<Vec<_>>(),
        vec!["run-2"]
    );
}

#[test]
fn prompt_rejected_after_shutdown() {
    let state = make_app_state();
    let cmd = make_cmd("shutdown");
    handle_command_internal(&state, cmd);
    let mut cmd = make_cmd("prompt");
    cmd.message = "hello".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"].as_str().unwrap().contains("shutting down"));
}

#[test]
fn abort_works() {
    let state = make_app_state();
    let cmd = make_cmd("abort");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
}

/// A stop is in-memory work first and durable work second. When the journal
/// refused the `run_stop_requested` marker, the old order returned before the
/// cancellation was ever requested: the run kept going, and the client saw
/// `Could not stop the run: Timeout expired` (the store's busy timeout and the
/// client's deadline are both 5 s).
#[test]
fn a_stop_cancels_the_run_even_when_the_journal_cannot_take_the_marker() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    let mut history = crate::session::Session::new(".", "mock");
    history.id = "default".into();
    history
        .entries
        .push(crate::session::SessionEntry::run_started("live", 1));
    state.session_manager.save(&history).unwrap();
    let runtime = session.read().runtime.clone();
    let lease = runtime.begin(Some("live"), None).unwrap();
    // The flag the run task watches: true means the run is really interrupted.
    let interrupt = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (interrupt_tx, mut interrupt_rx) = tokio::sync::mpsc::channel(1);
    assert!(runtime.install_cancellation(&lease, interrupt_tx, interrupt.clone()));
    state.session_manager.test_execute(
        "CREATE TRIGGER reject_stop BEFORE INSERT ON entries BEGIN SELECT RAISE(ABORT,'disk failure'); END;",
    );

    let mut cmd = make_cmd("abort");
    cmd.run_id = "live".into();
    let reply = parse_response(&handle_command_internal(&state, cmd));

    assert_eq!(reply["success"], true, "{reply}");
    assert_eq!(
        runtime.snapshot().unwrap().phase,
        crate::runtime::RunPhase::Cancelling
    );
    assert!(
        interrupt.load(std::sync::atomic::Ordering::SeqCst),
        "the run task must be interrupted, not merely journalled"
    );
    assert!(interrupt_rx.try_recv().is_ok());
    assert!(session.read().runtime.begin_finalizing(&lease));
    assert!(session.read().runtime.finish(&lease));
}

/// The reordered stop still records the durable marker the crash-recovery pass
/// reads, for the run the cancellation actually reached.
#[test]
fn a_stop_records_the_marker_for_the_run_it_cancelled() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    let mut history = crate::session::Session::new(".", "mock");
    history.id = "default".into();
    history
        .entries
        .push(crate::session::SessionEntry::run_started("live", 1));
    state.session_manager.save(&history).unwrap();
    let runtime = session.read().runtime.clone();
    let lease = runtime.begin(Some("live"), None).unwrap();

    let mut cmd = make_cmd("abort");
    cmd.run_id = "live".into();
    let reply = parse_response(&handle_command_internal(&state, cmd));

    assert_eq!(reply["success"], true, "{reply}");
    // The marker is durable work that the stop *starts* rather than waits for:
    // `abort_run` hands the append to its own thread and waits only
    // `STOP_MARKER_GRACE`, so a contended store cannot hold the interruption.
    // What this test can assert is that the marker lands, not that it landed
    // before the reply returned — on 2026-11-02 a loaded CI lane exceeded that
    // grace and the reply came back with the write still queued. Observe the
    // marker instead of assuming one read is enough.
    let stop_markers = |state: &crate::rpc::AppState| -> Vec<String> {
        state
            .session_manager
            .load("default")
            .unwrap()
            .entries
            .iter()
            .filter(|entry| entry.entry_type == "run_stop_requested")
            .filter_map(|entry| {
                entry
                    .content
                    .as_ref()?
                    .get("run_id")?
                    .as_str()
                    .map(str::to_owned)
            })
            .collect()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut markers = stop_markers(&state);
    while markers.is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
        markers = stop_markers(&state);
    }
    assert_eq!(markers, vec!["live".to_string()]);
    assert!(session.read().runtime.begin_finalizing(&lease));
    assert!(session.read().runtime.finish(&lease));
}

#[test]
fn abort_commits_a_dead_tasks_terminal_state_and_preserves_a_committed_outcome() {
    for committed in [false, true] {
        let state = make_app_state();
        let session = state.get_session("default").unwrap();
        let mut history = crate::session::Session::new(".", "mock");
        history.id = "default".into();
        history
            .entries
            .push(crate::session::SessionEntry::run_started("dead", 1));
        if committed {
            history
                .entries
                .push(crate::session::SessionEntry::run_terminal(
                    "dead",
                    crate::session::RUN_STATE_COMPLETED,
                    0,
                    1,
                    None,
                ));
        }
        state.session_manager.save(&history).unwrap();
        let runtime = session.read().runtime.clone();
        let lease = runtime.begin(Some("dead"), None).unwrap();
        runtime.mark_stuck(&lease, "task panicked");
        let mut cmd = make_cmd("abort");
        cmd.run_id = "dead".into();
        let reply = parse_response(&handle_command_internal(&state, cmd));
        assert_eq!(reply["success"], true, "{reply}");
        assert!(runtime.snapshot().is_none());
        assert!(!session
            .read()
            .is_streaming
            .load(std::sync::atomic::Ordering::Acquire));
        let persisted = state.session_manager.load("default").unwrap();
        let terminal = crate::session::find_run_terminal(&persisted.entries, "dead").unwrap();
        assert_eq!(
            terminal["state"],
            if committed {
                crate::session::RUN_STATE_COMPLETED
            } else {
                crate::session::RUN_STATE_CANCELLED
            }
        );
    }
}

#[test]
fn failed_cancellation_persistence_retains_the_fault_until_a_successful_retry() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    let mut history = crate::session::Session::new(".", "mock");
    history.id = "default".into();
    history
        .entries
        .push(crate::session::SessionEntry::run_started("fault", 1));
    state.session_manager.save(&history).unwrap();
    let runtime = session.read().runtime.clone();
    let lease = runtime.begin(Some("fault"), None).unwrap();
    runtime.mark_stuck(&lease, "task panicked");
    state.session_manager.test_execute("CREATE TRIGGER reject_cancel BEFORE INSERT ON entries BEGIN SELECT RAISE(ABORT,'disk failure'); END;");
    let mut cmd = make_cmd("abort");
    cmd.run_id = "fault".into();
    let failed = parse_response(&handle_command_internal(&state, cmd.clone()));
    assert_eq!(failed["success"], false);
    assert_eq!(runtime.snapshot().unwrap().run_id, "fault");
    state
        .session_manager
        .test_execute("DROP TRIGGER reject_cancel;");
    let retried = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(retried["success"], true, "{retried}");
    assert!(runtime.snapshot().is_none());
}

#[test]
fn stale_run_scoped_commands_are_rejected_without_touching_current_run() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    let lease = session
        .read()
        .runtime
        .begin(Some("run-current"), None)
        .unwrap();

    let approval = state
        .approval_gate
        .insert_pending_for_test("current-approval", "default");
    let other = state
        .approval_gate
        .insert_pending_for_test("other-session-approval", "other");
    let mut abort = make_cmd("abort");
    abort.run_id = "run-old".to_string();
    let response = parse_response(&handle_command_internal(&state, abort));
    assert_eq!(response["success"], false);
    assert!(response["error"]
        .as_str()
        .is_some_and(|error| error.contains("run-old")));
    assert_eq!(
        session.read().runtime.snapshot().unwrap().phase,
        crate::runtime::RunPhase::Starting
    );
    assert_eq!(state.approval_gate.pending_for_session("default").len(), 1);
    let mut abort = make_cmd("abort");
    abort.run_id = "run-current".to_string();
    let response = parse_response(&handle_command_internal(&state, abort));
    assert_eq!(response["success"], true);
    assert_eq!(
        session.read().runtime.snapshot().unwrap().phase,
        crate::runtime::RunPhase::Cancelling
    );
    assert_eq!(
        approval
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap()
            .status,
        ApprovalDecisionStatus::Cancelled
    );
    assert!(matches!(
        other.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
    assert!(session.read().runtime.begin_finalizing(&lease));
    assert!(session.read().runtime.finish(&lease));
}

#[test]
fn approval_decision_invalid_mode() {
    let state = make_app_state();
    let mut cmd = make_cmd("approval_decision");
    cmd.mode = "invalid".to_string();
    cmd.entry_id = "req_1".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("approved, rejected, or cancelled"));
}

#[test]
fn abort_retry_works() {
    let state = make_app_state();
    let receiver = state
        .approval_gate
        .insert_pending_for_test("abort-retry-pending", "default");
    let cmd = make_cmd("abort_retry");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let decision = receiver
        .recv_timeout(std::time::Duration::from_secs(1))
        .unwrap();
    assert_eq!(decision.status, ApprovalDecisionStatus::Cancelled);
    assert!(state
        .approval_gate
        .pending_for_session("default")
        .is_empty());
}

#[cfg(unix)]
#[test]
fn shell_rpc_releases_session_lock_and_abort_stops_process() {
    let state = Arc::new(make_app_state());
    let session = state.get_session("default").unwrap();
    let dir = tempfile::tempdir().unwrap();
    session.write().cwd = dir.path().to_string_lossy().into_owned();
    let cancel = session.read().shell_cancel_generation.clone();
    let worker_state = state.clone();
    let thread = std::thread::spawn(move || {
        let mut cmd = make_cmd("shell");
        cmd.command = "printf ready > ready; sleep 30".into();
        handle_command_internal(&worker_state, cmd)
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !dir.path().join("ready").exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let readable = session.try_read().is_some();
    if readable {
        let response = parse_response(&handle_command_internal(&state, make_cmd("abort")));
        assert_eq!(response["success"], true);
    } else {
        // Release a regressed implementation before asserting, so test failure
        // cannot leave a long-running child or locked test worker behind.
        cancel.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    let response = parse_response(&thread.join().unwrap());
    assert!(readable, "shell must not retain the session lock");
    assert_eq!(response["success"], false);
    assert!(response["error"].as_str().unwrap().contains("cancelled"));
}

#[test]
fn prompt_generates_client_request_id_when_omitted() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .runtime
        .begin(Some("run-active"), Some("request-active"))
        .unwrap();

    let mut cmd = make_cmd("prompt");
    cmd.message = "hello".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let session = state.get_session("default").unwrap();
    let request_id = session.read().scheduler.queued()[0]
        .client_request_id
        .clone();
    assert!(
        request_id.starts_with("request_"),
        "generated client_request_id, got {request_id:?}"
    );
}

#[test]
fn prompt_reports_duplicate_request_conflict() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .runtime
        .begin(Some("run-active"), Some("request-active"))
        .unwrap();

    let mut first = make_cmd("prompt");
    first.message = "one".to_string();
    first.busy_policy = "enqueue_if_busy".to_string();
    first.client_request_id = "dup-req".to_string();
    let resp = parse_response(&handle_command_internal(&state, first));
    assert_eq!(resp["success"], true);

    let mut second = make_cmd("prompt");
    second.message = "two — different body, same request id".to_string();
    second.busy_policy = "enqueue_if_busy".to_string();
    second.client_request_id = "dup-req".to_string();
    let resp = parse_response(&handle_command_internal(&state, second));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "duplicate_request_conflict");
}

#[test]
fn prompt_rejects_unsafe_requested_run_id() {
    let state = make_app_state();
    let mut cmd = make_cmd("prompt");
    cmd.message = "hello".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    cmd.requested_run_id = "bad run id!".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "invalid_run_id");
}

#[test]
fn prune_run_events_validates_run_id() {
    let state = make_app_state();

    let mut cmd = make_cmd("prune_run_events");
    cmd.run_id = String::new();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "invalid_run_id");

    let mut cmd = make_cmd("prune_run_events");
    cmd.run_id = "../escape".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "invalid_run_id");
}

#[test]
fn prune_run_events_removes_journal_and_tolerates_missing_file() {
    let state = make_legacy_app_state();
    state.session_manager.storage().unwrap().append_event("default", serde_json::json!({"run_id":"run-prune","epoch":1,"idx":0,"event_type":"agent_start","data":"{}"})).unwrap();

    let mut cmd = make_cmd("prune_run_events");
    cmd.run_id = "run-prune".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["pruned"], true);
    assert!(!state
        .session_manager
        .storage()
        .unwrap()
        .has_events("default", "run-prune")
        .unwrap());

    // Already gone → still pruned (NotFound is success).
    let mut cmd = make_cmd("prune_run_events");
    cmd.run_id = "run-prune".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["pruned"], true);
}

#[test]
fn abort_session_on_idle_session_cancels_nothing() {
    let state = make_app_state();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("abort_session")));
    assert_eq!(resp["success"], true);
    assert!(resp["data"]["active_run_id"].is_null());
    assert_eq!(resp["data"]["queued_cancelled"], 0);
    assert_eq!(resp["data"]["state"], "cancelling");
}

#[test]
fn abort_session_cancels_queued_runs() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .runtime
        .begin(Some("run-active"), Some("request-active"))
        .unwrap();

    let mut cmd = make_cmd("prompt");
    cmd.message = "queued".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);

    let resp = parse_response(&handle_command_internal(&state, make_cmd("abort_session")));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["queued_cancelled"], 1);
    assert_eq!(resp["data"]["active_run_id"], "run-active");
}

#[test]
fn recover_session_clears_a_recorded_journal_failure() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .broadcaster
        .fail_persistence("event journal append failed: database is locked");

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("recover_session"),
    ));
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(resp["data"]["recovered"], true);
    assert_eq!(resp["data"]["was_degraded"], true);
    assert!(
        session.read().broadcaster.persistence_error().is_none(),
        "the flag the command exists to clear is gone"
    );
}

#[test]
fn recover_session_refuses_while_a_run_is_active() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .runtime
        .begin(Some("run-active"), Some("request-active"))
        .unwrap();

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("recover_session"),
    ));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "session_recovery_failed");
    assert!(resp["error"].as_str().unwrap().contains("active run"));
}

#[test]
fn retry_persistence_on_healthy_session_fails() {
    let state = make_app_state();
    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("retry_persistence"),
    ));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "persistence_recovery_failed");
}

// ── coverage batch 1: approval_decision ─────────────────────────────────

#[test]
fn approval_decision_unknown_request_fails() {
    let state = make_app_state();
    let mut cmd = make_cmd("approval_decision");
    cmd.mode = "approved".to_string();
    cmd.entry_id = "no-such-request".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"].as_str().unwrap().contains("not pending"));
}

#[test]
fn approval_decision_rejects_wrong_session_and_approves_owning_session() {
    let state = make_app_state();
    let rx = state
        .approval_gate
        .insert_pending_for_test("ap-own", "default");

    // Ownership is keyed on cmd.session_id: a decision naming a pending
    // entry owned by a *different* session is rejected.
    let _rx_other = state
        .approval_gate
        .insert_pending_for_test("ap-other", "other-session");
    let mut cmd = make_cmd_for("approval_decision", "default");
    cmd.entry_id = "ap-other".to_string();
    cmd.mode = "approved".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"].as_str().unwrap().contains("does not belong"));

    // …and the owning session's decision lands on the waiting channel.
    let mut cmd = make_cmd_for("approval_decision", "default");
    cmd.entry_id = "ap-own".to_string();
    cmd.mode = "approved".to_string();
    cmd.message = "looks fine".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["approvalRequestId"], "ap-own");
    assert_eq!(resp["data"]["status"], "approved");
    let decision = rx.try_recv().expect("decision delivered");
    assert!(decision.approved);
    assert_eq!(decision.note, "looks fine");
}

#[test]
fn approval_decision_rejected_and_cancelled_modes() {
    let state = make_app_state();
    for (mode, expected) in [
        ("rejected", ApprovalDecisionStatus::Rejected),
        ("cancelled", ApprovalDecisionStatus::Cancelled),
    ] {
        let request_id = format!("ap-{mode}");
        let _rx = state
            .approval_gate
            .insert_pending_for_test(&request_id, "default");
        let mut cmd = make_cmd("approval_decision");
        cmd.entry_id = request_id;
        cmd.mode = mode.to_string();
        let resp = parse_response(&handle_command_internal(&state, cmd));
        assert_eq!(resp["success"], true, "{mode}");
        let decision = _rx.try_recv().expect("decision delivered");
        assert!(!decision.approved);
        assert_eq!(decision.status, expected);
    }
}

// ── coverage batch 1: simple session-scoped setters ─────────────────────

#[test]
fn prompt_default_enqueues_when_busy() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .runtime
        .begin(Some("run-active"), Some("request-active"))
        .unwrap();

    // Default (empty) busy policy now enqueues instead of rejecting.
    let mut cmd = make_cmd("prompt");
    cmd.message = "queued behind the active run".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["accepted_state"], "queued");
}

#[test]
fn prompt_supersede_replaces_queued_run() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .runtime
        .begin(Some("run-active"), Some("request-active"))
        .unwrap();
    // A queued entry makes the scheduler busy.
    let mut cmd = make_cmd("prompt");
    cmd.message = "queued".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);

    let mut cmd = make_cmd("prompt");
    cmd.message = "supersede".to_string();
    cmd.busy_policy = "supersede_session".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    // The superseded queued run is gone; the new request is queued behind
    // the still-active run.
    let queued = session.read().scheduler.queued().clone();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].payload["message"], "supersede");
}

#[test]
fn prompt_duplicate_run_id_maps_to_scheduler_error() {
    let state = make_app_state();
    // The durable run ledger rejects reuse independently of replay encoding.
    state.session_manager.test_execute(
        "INSERT INTO runs(session_id,run_id,status) VALUES ('default','run-dupe','completed')",
    );

    let mut cmd = make_cmd("prompt");
    cmd.message = "dupe".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    cmd.requested_run_id = "run-dupe".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "scheduler_error");
}

#[test]
fn prompt_accepts_attachment_as_a_live_path_reference() {
    let state = make_app_state();
    state
        .get_session("default")
        .unwrap()
        .read()
        .runtime
        .begin(Some("run-active"), Some("request-active"))
        .unwrap();
    let mut cmd = make_cmd("prompt");
    cmd.message = "with attachment".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    cmd.attachments = vec![crate::types::Attachment {
        path: "/definitely/not/a/real/file.pdf".to_string(),
        kind: "file".to_string(),
        ..Default::default()
    }];
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true, "response: {resp}");
}

#[test]
fn prompt_reports_persistence_unavailable() {
    // A regular file where the run-events dir should be makes journal
    // configuration fail, which enqueue reports as persistence_unavailable.
    let dir = test_session_dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("agent.db"), "not a database").unwrap();
    let state = make_app_state_with(dir, Arc::new(crate::runtime::GlobalQueueBudget::defaults()));

    let mut cmd = make_cmd("prompt");
    cmd.message = "hello".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "persistence_unavailable");
}

#[test]
fn prompt_reports_session_queue_full() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .runtime
        .begin(Some("run-active"), Some("request-active"))
        .unwrap();

    // Fill the session queue to capacity (128).
    for i in 0..crate::runtime::DEFAULT_SESSION_QUEUE_CAPACITY {
        let mut cmd = make_cmd("prompt");
        cmd.message = format!("queued {i}");
        cmd.busy_policy = "enqueue_if_busy".to_string();
        let resp = parse_response(&handle_command_internal(&state, cmd));
        assert_eq!(resp["success"], true, "enqueue {i}");
    }
    let mut cmd = make_cmd("prompt");
    cmd.message = "one too many".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "queue_full");
    assert_eq!(
        resp["error_data"]["limit"],
        crate::runtime::DEFAULT_SESSION_QUEUE_CAPACITY as u64
    );
}

#[test]
fn prompt_reports_request_too_large() {
    let state = make_app_state();
    let mut cmd = make_cmd("prompt");
    cmd.message = "x".repeat(crate::runtime::DEFAULT_REQUEST_BYTES + 1);
    cmd.busy_policy = "enqueue_if_busy".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "request_too_large");
}

#[test]
fn prompt_reports_global_queue_full() {
    let state = make_app_state_with(
        test_session_dir(),
        Arc::new(crate::runtime::GlobalQueueBudget::new(0, usize::MAX)),
    );
    let mut cmd = make_cmd("prompt");
    cmd.message = "hello".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "queue_full");
}

#[test]
fn prompt_reports_global_queue_bytes_exceeded() {
    let state = make_app_state_with(
        test_session_dir(),
        Arc::new(crate::runtime::GlobalQueueBudget::new(usize::MAX, 1)),
    );
    let mut cmd = make_cmd("prompt");
    cmd.message = "more than one byte".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "queue_memory_limit");
}

#[test]
fn cancel_queued_run_requires_run_id() {
    let state = make_app_state();
    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("cancel_queued_run"),
    ));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "run_not_queued");
}

/// The edit corrects the message where it waits. A removal and a re-send would
/// have answered "success" too — and put the corrected message at the back of the
/// queue, which is the order the reader did not ask for (reported 2026-11-14).
#[test]
fn edit_queued_run_rewrites_the_text_and_keeps_the_order() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .runtime
        .begin(Some("run-active"), Some("request-active"))
        .unwrap();
    for number in 1..=3 {
        let mut prompt = make_cmd("prompt");
        prompt.message = format!("queued {number}");
        prompt.busy_policy = "enqueue_if_busy".to_string();
        prompt.client_request_id = format!("request-{number}");
        prompt.requested_run_id = format!("run-{number}");
        assert_eq!(
            parse_response(&handle_command_internal(&state, prompt))["success"],
            true
        );
    }

    let mut edit = make_cmd("edit_queued_run");
    edit.run_id = "run-2".to_string();
    edit.message = "queued 2, corrected".to_string();
    let response = parse_response(&handle_command_internal(&state, edit));
    assert_eq!(response["success"], true, "{response}");
    assert_eq!(response["data"]["state"], "queued");

    let queued = session.read().scheduler.queued();
    assert_eq!(
        queued
            .iter()
            .map(|run| run.run_id.as_str())
            .collect::<Vec<_>>(),
        vec!["run-1", "run-2", "run-3"],
        "the corrected message keeps its place"
    );
    assert_eq!(queued[1].payload["message"], "queued 2, corrected");
}

/// Files the reader adds to a waiting message are appended by that same in-place
/// edit, so adding a photo never cancels the row and sends it again — which put
/// the amended message behind everything the reader queued after it (reported
/// 2026-12-09: two waiting messages swapped places after a photo was added).
#[test]
fn edit_queued_run_appends_files_without_moving_the_row() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .runtime
        .begin(Some("run-active"), Some("request-active"))
        .unwrap();
    for number in 1..=2 {
        let mut prompt = make_cmd("prompt");
        prompt.message = format!("queued {number}");
        prompt.busy_policy = "enqueue_if_busy".to_string();
        prompt.client_request_id = format!("request-{number}");
        prompt.requested_run_id = format!("run-{number}");
        assert_eq!(
            parse_response(&handle_command_internal(&state, prompt))["success"],
            true
        );
    }

    let mut edit = make_cmd("edit_queued_run");
    edit.run_id = "run-1".to_string();
    // The words are restated, which is what the phone sends: the row already knows
    // what it says, so adding a file cannot blank it.
    edit.message = "queued 1".to_string();
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("photo.png");
    image::RgbImage::new(2, 2).save(&photo).unwrap();
    edit.attachments = vec![crate::types::Attachment {
        path: photo.to_string_lossy().into_owned(),
        kind: "image".to_string(),
        name: "photo.png".to_string(),
        ..Default::default()
    }];
    let response = parse_response(&handle_command_internal(&state, edit));
    assert_eq!(response["success"], true, "{response}");

    let queued = session.read().scheduler.queued();
    assert_eq!(
        queued
            .iter()
            .map(|run| run.run_id.as_str())
            .collect::<Vec<_>>(),
        vec!["run-1", "run-2"],
        "adding a file does not move the row"
    );
    let attachments = queued[0].payload["attachments"]
        .as_array()
        .expect("the file is on the row");
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0]["name"], "photo.png");
    assert_eq!(queued[0].payload["message"], "queued 1");
}

#[test]
fn edit_queued_run_requires_a_run_id_and_some_text() {
    let state = make_app_state();
    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("edit_queued_run"),
    ));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "run_not_queued");

    // An empty edit is a deletion, and the panel's bin is what does that.
    let mut edit = make_cmd("edit_queued_run");
    edit.run_id = "run-1".to_string();
    edit.message = "   ".to_string();
    let resp = parse_response(&handle_command_internal(&state, edit));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "empty_message");

    let mut edit = make_cmd("edit_queued_run");
    edit.run_id = "run-ghost".to_string();
    edit.message = "words".to_string();
    let resp = parse_response(&handle_command_internal(&state, edit));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "run_not_queued");
}

#[test]
fn cancel_queued_run_unknown_run_errors() {
    let state = make_app_state();
    let mut cmd = make_cmd("cancel_queued_run");
    cmd.run_id = "run-ghost".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "run_not_queued");
}

#[test]
fn prune_run_events_rejects_active_run() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .runtime
        .begin(Some("run-blocker"), Some("request-blocker"))
        .unwrap();
    let mut cmd = make_cmd("prompt");
    cmd.message = "queued".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    cmd.requested_run_id = "run-scheduled".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    session.read().scheduler.start_next(1).unwrap();

    let mut cmd = make_cmd("prune_run_events");
    cmd.run_id = "run-scheduled".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "run_active");
}

#[test]
fn prune_run_events_reports_io_error() {
    let state = make_app_state();
    // A directory where the journal file should be makes remove_file fail.
    state.session_manager.test_execute("DROP TABLE run_events");

    let mut cmd = make_cmd("prune_run_events");
    cmd.run_id = "run-dir".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "prune_failed");
}

#[test]
fn retry_persistence_recovers_degraded_run() {
    let state = make_app_state();
    // The transcript must exist for the recovery append to land.
    save_via(
        &state,
        "default",
        "mock",
        vec![crate::session::SessionEntry::session_info(
            serde_json::json!({"cwd": state.welcome_cwd, "model": "mock"}),
            "mock".to_string(),
            "low".to_string(),
        )],
    );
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

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("retry_persistence"),
    ));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["run_id"], "run-degraded");
    assert_eq!(resp["data"]["state"], "interrupted");
    assert_eq!(resp["data"]["recovered"], true);
}

#[test]
fn prompt_reports_session_queue_bytes_exceeded() {
    let state = make_app_state();
    // A tiny per-session queue-byte limit (smaller than the request limit,
    // so the payload passes RequestTooLarge and trips QueueBytesExceeded).
    let small = Arc::new(crate::runtime::InMemoryRunQueue::with_limits_and_global(
        "default",
        1,
        crate::runtime::DEFAULT_SESSION_QUEUE_CAPACITY,
        8,
        1024,
        256,
        Arc::new(crate::runtime::GlobalQueueBudget::defaults()),
    ));
    state.get_session("default").unwrap().write().scheduler = small;

    let mut cmd = make_cmd("prompt");
    cmd.message = "hello there".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "queue_memory_limit");
}

#[test]
fn prompt_reports_busy_configuration_error() {
    let state = make_app_state();
    let agent_loop = state
        .get_session("default")
        .unwrap()
        .read()
        .agent_loop
        .clone();
    let _guard = agent_loop.try_write().unwrap();

    let mut cmd = make_cmd("prompt");
    cmd.message = "hi".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("run configuration is busy"));
}

#[test]
fn release_queued_run_requires_a_run_id() {
    let state = make_app_state();
    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("release_queued_run"),
    ));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "run_not_held");
    assert_eq!(resp["error"], "run_id is required");
    assert_eq!(resp["error_data"], serde_json::json!({}));
}

/// Releasing names one parked prompt. A run the queue is not holding must be
/// reported as such — and the run it *is* holding must still be releasable, so
/// the answer is about which id was asked for, not about the shape of any id.
#[test]
fn release_queued_run_reports_a_run_it_is_not_holding() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .runtime
        .begin(Some("run-active"), Some("request-active"))
        .unwrap();

    let mut prompt = make_cmd("prompt");
    prompt.message = "left behind".to_string();
    prompt.busy_policy = "enqueue_if_busy".to_string();
    prompt.requested_run_id = "run-held".to_string();
    assert_eq!(
        parse_response(&handle_command_internal(&state, prompt))["success"],
        true
    );

    // Park it the way the idle boundary does, without waiting an hour.
    session
        .read()
        .scheduler
        .test_backdate("run-held", std::time::Duration::from_secs(3_600));
    assert_eq!(
        session
            .read()
            .scheduler
            .park_stale(crate::runtime::QueueBoundary::Idle)
            .len(),
        1
    );
    assert!(session.read().scheduler.is_held("run-held"));

    let mut ghost = make_cmd("release_queued_run");
    ghost.run_id = "run-ghost".to_string();
    let resp = parse_response(&handle_command_internal(&state, ghost));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "run_not_held");
    assert_eq!(resp["error_data"]["run_id"], "run-ghost");
    assert!(
        resp["error"].as_str().unwrap().contains("is not queued"),
        "the error names the id it could not find: {resp}"
    );
    assert!(
        session.read().scheduler.is_held("run-held"),
        "a refused release leaves the parked prompt parked"
    );

    let mut real = make_cmd("release_queued_run");
    real.run_id = "run-held".to_string();
    let resp = parse_response(&handle_command_internal(&state, real));
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(resp["data"]["state"], "released");
    assert_eq!(resp["data"]["run_id"], "run-held");
    assert!(!session.read().scheduler.is_held("run-held"));
}

/// Correcting a waiting prompt must respect the same size ceilings as sending
/// one: an edit that would push the request (or the queue) past its budget is
/// refused, and the words already queued are left exactly as they were.
#[test]
fn edit_queued_run_refuses_a_message_past_the_request_limit() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .runtime
        .begin(Some("run-active"), Some("request-active"))
        .unwrap();
    let mut prompt = make_cmd("prompt");
    prompt.message = "queued 1".to_string();
    prompt.busy_policy = "enqueue_if_busy".to_string();
    prompt.requested_run_id = "run-1".to_string();
    assert_eq!(
        parse_response(&handle_command_internal(&state, prompt))["success"],
        true
    );

    let mut edit = make_cmd("edit_queued_run");
    edit.run_id = "run-1".to_string();
    edit.message = "x".repeat(crate::runtime::DEFAULT_REQUEST_BYTES + 1);
    let resp = parse_response(&handle_command_internal(&state, edit));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "request_too_large");
    assert!(
        resp["error_data"]["actual_bytes"].as_u64().unwrap()
            > crate::runtime::DEFAULT_REQUEST_BYTES as u64
    );
    assert_eq!(
        resp["error_data"]["limit_bytes"],
        crate::runtime::DEFAULT_REQUEST_BYTES as u64
    );
    assert_eq!(
        session.read().scheduler.queued()[0].payload["message"],
        "queued 1",
        "a refused edit leaves the queued words alone"
    );
}

#[test]
fn edit_queued_run_refuses_text_past_the_queue_byte_budget() {
    // Small enough to admit the three-byte prompt, far too small for a rewrite.
    let state = make_app_state_with(
        test_session_dir(),
        Arc::new(crate::runtime::GlobalQueueBudget::new(usize::MAX, 4_096)),
    );
    let session = state.get_session("default").unwrap();
    session
        .read()
        .runtime
        .begin(Some("run-active"), Some("request-active"))
        .unwrap();
    let mut prompt = make_cmd("prompt");
    prompt.message = "abc".to_string();
    prompt.busy_policy = "enqueue_if_busy".to_string();
    prompt.requested_run_id = "run-1".to_string();
    assert_eq!(
        parse_response(&handle_command_internal(&state, prompt))["success"],
        true
    );

    let mut edit = make_cmd("edit_queued_run");
    edit.run_id = "run-1".to_string();
    edit.message = "y".repeat(8_192);
    let resp = parse_response(&handle_command_internal(&state, edit));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "queue_memory_limit");
    assert_eq!(resp["error_data"]["limit_bytes"], 4_096);
    assert_eq!(
        session.read().scheduler.queued()[0].payload["message"],
        "abc",
        "a refused edit leaves the queued words alone"
    );
}

/// A client that retries a run recorded only in a **pre-block-array** transcript
/// must be refused as a duplicate rather than executed twice.
///
/// Legacy sessions have no run index and no per-run journal row, so this is the
/// one arm that decides from an entry's `content.run_id`. It is deliberately an
/// error, not an admission: the caller learns the run exists, and nothing new
/// starts.
#[test]
fn a_legacy_retry_is_refused_from_the_transcript_run_id() {
    let state = make_legacy_app_state();
    state
        .session_manager
        .seed_legacy_fixture(&crate::session::Session::snapshot(
            "default".into(),
            state.welcome_cwd.clone(),
            "mock".into(),
            String::new(),
            String::new(),
            vec![crate::session::SessionEntry::new_assistant(
                serde_json::json!({"run_id": "run-legacy", "message": "already answered"}),
                vec![],
            )],
        ))
        .unwrap();
    let store = state.session_manager.storage().unwrap();
    // Premises: only the transcript can answer, and only the legacy scan can
    // read it — the segmented index and the event log both come up empty.
    assert!(
        !state
            .get_session("default")
            .unwrap()
            .read()
            .broadcaster
            .uses_segmented_storage(),
        "premise: this session reads its transcript the legacy way"
    );
    assert!(
        !store.has_events("default", "run-legacy").unwrap(),
        "premise: the event log cannot answer for this run"
    );
    // (Both readers can see this run — `has_transcript_run` also matches an
    // entry's `content.run_id` — so the flag above is what decides which arm
    // runs, and the directed measurement is what proves it.)

    let mut cmd = make_cmd("prompt");
    cmd.message = "retry".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    cmd.requested_run_id = "run-legacy".to_string();
    cmd.client_request_id = "request-retry".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false, "{resp}");
    assert_eq!(resp["error_code"], "scheduler_error", "{resp}");
    let error = resp["error"].as_str().unwrap_or_default();
    assert!(error.contains("run-legacy"), "{error}");
    assert!(error.contains("already exists"), "{error}");
    let session = state.get_session("default").unwrap();
    let session = session.read();
    assert!(
        session.scheduler.queued().is_empty(),
        "a refused replay must not queue work"
    );
    assert!(
        session.runtime.snapshot().is_none(),
        "a refused replay must not start a run"
    );
}
