//! Tests for the Fusion command handlers.

use crate::test_support::TestHome;

use crate::rpc::commands::test_support::*;
use crate::rpc::handle_command_internal;

/// `get_fusion_status` is the only way a client learns whether Fusion is on,
/// which models a panel would consult and which policy versions the answer was
/// built against. It reads the session store's identity and the Fusion store's
/// settings, so the assertion is against those two sources rather than against
/// literals: a status that drifted from the store it describes is the bug this
/// guards.
#[test]
fn get_fusion_status_reports_the_database_panel_and_policy_versions() {
    let _home = TestHome::new();
    let state = make_app_state();

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("get_fusion_status"),
    ));
    assert_eq!(resp["success"], true, "{resp}");
    let data = &resp["data"];

    // The store's own settings, read the same way the handler reads them.
    let settings = future_fusion::Store::open(&crate::utils::future_home())
        .expect("open the fusion store")
        .settings()
        .expect("read fusion settings");
    assert_eq!(data["enabled"], settings.enabled, "{resp}");
    let panel: Vec<&str> = data["panel_models"]
        .as_array()
        .expect("panel_models is an array")
        .iter()
        .map(|model| model.as_str().expect("panel model is a string"))
        .collect();
    let expected: Vec<&str> = settings
        .configuration
        .panel
        .iter()
        .map(|role| role.model.as_str())
        .collect();
    assert_eq!(panel, expected, "{resp}");
    assert_eq!(
        data["moderator_model"], settings.configuration.moderator.model,
        "{resp}"
    );

    // `<database id>:<restore generation>` names the database the answer
    // describes; a restore must move it, or the client would read the status of
    // a database that no longer exists.
    let identity = state
        .session_manager
        .storage()
        .expect("session storage")
        .storage_identity()
        .expect("storage identity");
    assert_eq!(
        data["database_id"].as_str().expect("database_id"),
        format!("{}:{}", identity.database_id, identity.restore_generation)
    );

    // The four policy versions are the crate's constants, not a copy of them.
    assert_eq!(
        data["context_budget_version"],
        future_fusion::CONTEXT_POLICY_VERSION
    );
    assert_eq!(
        data["generation_policy_version"],
        future_fusion::GENERATION_POLICY_VERSION
    );
    assert_eq!(
        data["input_policy_version"],
        future_fusion::INPUT_POLICY_VERSION
    );
    assert_eq!(
        data["resilience_policy_version"],
        future_fusion::RESILIENCE_POLICY_VERSION
    );

    // The instance and revision let a client tell a stale cached panel from a
    // fresh one after the agent restarts or its configuration is rewritten.
    assert_eq!(data["agent_instance_id"], state.agent_instance_id);
    assert_eq!(
        data["config_revision"],
        state.control_plane.current_config_revision()
    );
    assert!(data["available"].is_boolean(), "{resp}");
}

/// A session store that cannot name itself makes the whole status unresolvable:
/// the answer would have to invent a database id, and a client that cached it
/// would consult a database that may not be the one it is talking to.
#[test]
fn get_fusion_status_fails_when_the_session_store_cannot_be_read() {
    let _home = TestHome::new();
    let dir = test_session_dir();
    std::fs::create_dir_all(dir.join("agent.db")).unwrap();
    let state = make_app_state_with(
        dir,
        std::sync::Arc::new(crate::runtime::GlobalQueueBudget::defaults()),
    );

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("get_fusion_status"),
    ));
    assert_eq!(resp["success"], false, "{resp}");
    assert!(resp["error"].is_string(), "{resp}");
}

fn fusion_read(session: &str, run: &str, tool: &str) -> crate::rpc::RpcCommand {
    serde_json::from_value(serde_json::json!({
        "id": "fusion-read",
        "type": "get_fusion",
        "sessionId": session,
        "runId": run,
        "toolCallId": tool,
    }))
    .expect("a get_fusion command")
}

/// A Fusion read has to name the parent it belongs to, and the store it reads
/// has to exist: without the parent there is nothing to scope the discussion
/// to, and without a store the honest answer is a failure rather than an empty
/// consultation. With both, a session that has no consultation yet is
/// `pending` — the state a client polls before the first answer exists.
#[test]
fn get_fusion_refuses_reads_that_cannot_name_their_parent() {
    let _home = TestHome::new();
    let state = make_app_state();

    let response = parse_response(&handle_command_internal(&state, fusion_read("", "", "")));
    assert_eq!(response["success"], false, "{response}");
    assert!(
        response["error"]
            .as_str()
            .unwrap()
            .contains("Fusion reads require the parent session"),
        "{response}"
    );

    let response = parse_response(&handle_command_internal(
        &state,
        fusion_read("ghost-session", "", ""),
    ));
    assert_eq!(response["success"], false, "{response}");
    assert!(
        response["error"]
            .as_str()
            .unwrap()
            .contains("Parent session not found"),
        "{response}"
    );

    // The store is read before the run/tool pair is checked, so a home with no
    // usable `fusion.db` answers "unavailable" even for a well-formed parent:
    // that is the order the handler enforces, and the client shows the message
    // verbatim.
    //
    // This arm reads the *ambient* home (`crate::utils::future_home()`, i.e.
    // `FUTURE_HOME`/`HOME` on every call), so the fixture has to hold the
    // process-global home lock for its whole body — which `TestHome` does — and
    // no test that writes under a home-derived path may run without that same
    // lock (`test_support::home_env_lock`; redirects are RAII via `TestHome` or
    // `EnvVar`, so a panicking body cannot leak one).
    //
    // The absence is made structural rather than asserted: `fusion.db` is a
    // *directory*, so `Store::existing` cannot accept it no matter what any
    // concurrent writer does. A merely missing file was the round-34 flake —
    // one 3 320-test run had a sibling create the store under this fixture's
    // home between the redirect and this call, which turned the refusal into
    // `pending`. `Store::open` cannot make a database out of a directory
    // either, so the arm below that opens a real store removes it first.
    save_via(
        &state,
        "parent",
        "mock",
        vec![crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!("question"),
        )],
    );
    let resolved = crate::utils::future_home();
    assert_eq!(
        resolved,
        crate::sandbox::paths::canonicalize_lenient(_home.path()).join(".future"),
        "the handler would read a home that is not this fixture's"
    );
    let unusable = resolved.join("fusion/fusion.db");
    let _ = std::fs::remove_file(&unusable);
    std::fs::create_dir_all(&unusable).expect("a directory where the database belongs");
    let response = parse_response(&handle_command_internal(
        &state,
        fusion_read("parent", "", ""),
    ));
    assert_eq!(response["success"], false, "{response}");
    assert!(
        response["error"]
            .as_str()
            .unwrap()
            .contains("Fusion is unavailable"),
        "{response}"
    );

    std::fs::remove_dir(&unusable).expect("clear the unusable database path");
    future_fusion::Store::open(&crate::utils::future_home()).expect("open the fusion store");

    // Half a pair cannot address one consultation: the tool call id alone does
    // not say which parent run it belongs to.
    let response = parse_response(&handle_command_internal(
        &state,
        fusion_read("parent", "run-1", ""),
    ));
    assert_eq!(response["success"], false, "{response}");
    assert!(
        response["error"]
            .as_str()
            .unwrap()
            .contains("Provide both parent run and tool call ID"),
        "{response}"
    );

    // With a store in place the same read answers `pending` until a
    // consultation exists for that session.
    let response = parse_response(&handle_command_internal(
        &state,
        fusion_read("parent", "", ""),
    ));
    assert_eq!(response["success"], true, "{response}");
    assert_eq!(response["data"]["pending"], true, "{response}");
}

fn discussion_read(
    session: &str,
    run: &str,
    tool: &str,
    entry: &str,
    offset: Option<i64>,
) -> crate::rpc::RpcCommand {
    serde_json::from_value(serde_json::json!({
        "id": "fusion-discussion",
        "type": "get_fusion",
        "sessionId": session,
        "runId": run,
        "toolCallId": tool,
        "entryId": entry,
        "offset": offset,
    }))
    .expect("a get_fusion command")
}

/// Admit a consultation through the store's own path, so the run carries the
/// database identity and parent the handler verifies.
fn admitted_run(
    state: &crate::rpc::AppState,
    parent_session: &str,
    parent_run: &str,
    tool: &str,
    database_id: String,
) -> (future_fusion::Store, String) {
    let store = future_fusion::Store::open(&crate::utils::future_home()).expect("open the store");
    let current = store.settings().expect("read settings");
    store
        .update_settings(future_fusion::SettingsPatch {
            expected_revision: current.revision,
            enabled: Some(true),
            configuration: None,
        })
        .expect("enable fusion");
    let parent = future_fusion::Parent {
        database_id,
        session_id: parent_session.into(),
        run_id: parent_run.into(),
        tool_call_id: tool.into(),
    };
    let input = future_fusion::ConsultationInput {
        question: "Which way?".into(),
        goal: "decide".into(),
        background: "because".into(),
        constraints: vec![],
        parent_request: None,
        answer_only: false,
        legacy_options: vec![],
        evidence: vec![],
        read_scope: vec![],
    };
    let (run, _) = store
        .prepare(parent, input, &crate::utils::future_home())
        .expect("admit the consultation");
    let _ = state;
    (store, run.id)
}

fn recorded_step(run: &str, id: &str, child_session: &str) -> future_fusion::Step {
    future_fusion::Step {
        id: id.into(),
        fusion_run_id: run.into(),
        phase: "analyzing".into(),
        model: "model-a".into(),
        participant: "participant-a".into(),
        attempt: 0,
        input: "the participant's private prompt".into(),
        session_id: child_session.into(),
        agent_run_id: "child-run".into(),
        status: "completed".into(),
        output: "an answer".into(),
        error: None,
        started_at: 0,
        finished_at: Some(1),
        usage: serde_json::json!({}),
        settings: None,
        failure_kind: None,
        report_quality: None,
    }
}

/// `get_fusion` without an entry id is the discussion index: every step, with
/// its own prompt withheld (the client already has the parent's text, and a
/// participant prompt can carry material the reader never sent).
#[test]
fn a_fusion_discussion_lists_its_steps_without_their_prompts() {
    let _home = TestHome::new();
    let state = make_app_state();
    save_via(
        &state,
        "parent",
        "mock",
        vec![crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!("question"),
        )],
    );
    let identity = state
        .session_manager
        .storage()
        .expect("session storage")
        .storage_identity()
        .expect("storage identity");
    let (store, run) = admitted_run(
        &state,
        "parent",
        "run-1",
        "tool-1",
        format!("{}:0", identity.database_id),
    );
    store
        .record_step(&recorded_step(&run, "step-1", "child"))
        .expect("record the step");

    let response = parse_response(&handle_command_internal(
        &state,
        discussion_read("parent", "run-1", "tool-1", "", None),
    ));
    assert_eq!(response["success"], true, "{response}");
    let steps = response["data"]["steps"].as_array().expect("steps array");
    assert_eq!(steps.len(), 1, "{response}");
    assert_eq!(steps[0]["id"], "step-1");
    assert_eq!(steps[0]["output"], "an answer");
    assert_eq!(
        steps[0]["input"], "",
        "the participant prompt is withheld from the index: {response}"
    );

    // A step of another consultation is not addressable through this parent.
    let response = parse_response(&handle_command_internal(
        &state,
        discussion_read("parent", "run-1", "tool-1", "step-unknown", None),
    ));
    assert_eq!(response["success"], false, "{response}");
    assert!(
        response["error"]
            .as_str()
            .unwrap()
            .contains("Step does not belong to this consultation"),
        "{response}"
    );
}

/// A step's transcript is paged by byte offset, and the read is bounded: the
/// answer carries `next_offset` and `total_bytes` so a client can walk a long
/// participant session without asking for all of it at once.
#[test]
fn a_step_transcript_is_served_by_bounded_byte_pages() {
    let _home = TestHome::new();
    let state = make_app_state();
    save_via(
        &state,
        "parent",
        "mock",
        vec![crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!("question"),
        )],
    );
    save_via(
        &state,
        "child",
        "mock",
        vec![
            crate::session::SessionEntry::new_user("user", serde_json::json!("child question")),
            crate::session::SessionEntry::new_assistant(
                serde_json::json!("child answer"),
                Vec::new(),
            ),
        ],
    );
    let identity = state
        .session_manager
        .storage()
        .expect("session storage")
        .storage_identity()
        .expect("storage identity");
    let (store, run) = admitted_run(
        &state,
        "parent",
        "run-1",
        "tool-1",
        format!("{}:0", identity.database_id),
    );
    store
        .record_step(&recorded_step(&run, "step-1", "child"))
        .expect("record the step");

    let response = parse_response(&handle_command_internal(
        &state,
        discussion_read("parent", "run-1", "tool-1", "step-1", None),
    ));
    assert_eq!(response["success"], true, "{response}");
    let data = &response["data"];
    let transcript = data["transcript"].as_str().expect("transcript");
    assert!(
        transcript.contains("child question") && transcript.contains("child answer"),
        "the child's own turns are the transcript: {response}"
    );
    let total = data["total_bytes"].as_u64().expect("total_bytes");
    assert_eq!(
        total as usize,
        transcript.len(),
        "a short transcript arrives whole: {response}"
    );
    assert_eq!(data["next_offset"].as_u64(), Some(total), "{response}");

    // Resuming at the end is an empty page, not an error, and not a rewind.
    let response = parse_response(&handle_command_internal(
        &state,
        discussion_read("parent", "run-1", "tool-1", "step-1", Some(total as i64)),
    ));
    assert_eq!(response["success"], true, "{response}");
    assert_eq!(response["data"]["transcript"], "", "{response}");
    assert_eq!(
        response["data"]["next_offset"].as_u64(),
        Some(total),
        "{response}"
    );

    // Past the end there is nothing to serve, and inventing an empty page would
    // hide a client that lost its cursor.
    let response = parse_response(&handle_command_internal(
        &state,
        discussion_read(
            "parent",
            "run-1",
            "tool-1",
            "step-1",
            Some(total as i64 + 1),
        ),
    ));
    assert_eq!(response["success"], false, "{response}");
    assert!(
        response["error"]
            .as_str()
            .unwrap()
            .contains("Invalid discussion byte offset"),
        "{response}"
    );

    // A negative cursor is clamped to the start rather than rejected.
    let response = parse_response(&handle_command_internal(
        &state,
        discussion_read("parent", "run-1", "tool-1", "step-1", Some(-5)),
    ));
    assert_eq!(response["success"], true, "{response}");
    assert_eq!(
        response["data"]["transcript"].as_str(),
        Some(transcript),
        "{response}"
    );
}

/// A step that never got its own session still answers with its record; only
/// the transcript is missing, and the absence is not an error.
#[test]
fn a_step_without_its_own_session_answers_without_a_transcript() {
    let _home = TestHome::new();
    let state = make_app_state();
    save_via(
        &state,
        "parent",
        "mock",
        vec![crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!("question"),
        )],
    );
    let identity = state
        .session_manager
        .storage()
        .expect("session storage")
        .storage_identity()
        .expect("storage identity");
    let (store, run) = admitted_run(
        &state,
        "parent",
        "run-1",
        "tool-1",
        format!("{}:0", identity.database_id),
    );
    store
        .record_step(&recorded_step(&run, "step-1", ""))
        .expect("record the step");

    let response = parse_response(&handle_command_internal(
        &state,
        discussion_read("parent", "run-1", "tool-1", "step-1", None),
    ));
    assert_eq!(response["success"], true, "{response}");
    assert_eq!(response["data"]["id"], "step-1", "{response}");
    assert!(
        response["data"].get("transcript").is_none(),
        "no child session means no transcript key at all: {response}"
    );
}

/// A consultation recorded against another Agent database is not this Agent's
/// to read: after a restore the same session id can name a different history.
#[test]
fn a_consultation_from_another_database_is_not_served() {
    let _home = TestHome::new();
    let state = make_app_state();
    save_via(
        &state,
        "parent",
        "mock",
        vec![crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!("question"),
        )],
    );
    let (_, _) = admitted_run(
        &state,
        "parent",
        "run-1",
        "tool-1",
        "a-different-database:0".into(),
    );

    let response = parse_response(&handle_command_internal(
        &state,
        discussion_read("parent", "run-1", "tool-1", "", None),
    ));
    assert_eq!(response["success"], false, "{response}");
    assert!(
        response["error"]
            .as_str()
            .unwrap()
            .contains("Fusion belongs to a different Agent database"),
        "{response}"
    );
}

/// A byte page may not split a UTF-8 character. The client decodes the
/// `transcript` string, and half a character is not a string: `next_offset`
/// therefore steps back to the last boundary the window allows, and the caller
/// resumes from there.
#[test]
fn a_transcript_page_never_splits_a_character() {
    let _home = TestHome::new();
    let state = make_app_state();
    save_via(
        &state,
        "parent",
        "mock",
        vec![crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!("question"),
        )],
    );
    // Three-byte characters in a run long enough to straddle the 32 KiB window,
    // so the boundary lands inside one of them rather than between two.
    let body = format!("{}{}", "p".repeat(1_000), "字".repeat(20_000));
    save_via(
        &state,
        "child",
        "mock",
        vec![crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!(body),
        )],
    );
    let identity = state
        .session_manager
        .storage()
        .expect("session storage")
        .storage_identity()
        .expect("storage identity");
    let (store, run) = admitted_run(
        &state,
        "parent",
        "run-1",
        "tool-1",
        format!("{}:0", identity.database_id),
    );
    store
        .record_step(&recorded_step(&run, "step-1", "child"))
        .expect("record the step");

    let response = parse_response(&handle_command_internal(
        &state,
        discussion_read("parent", "run-1", "tool-1", "step-1", None),
    ));
    assert_eq!(response["success"], true, "{response}");
    let data = &response["data"];
    let transcript = data["transcript"].as_str().expect("transcript");
    let next = data["next_offset"].as_u64().expect("next_offset");
    let total = data["total_bytes"].as_u64().expect("total_bytes");
    assert!(
        total > 32_768,
        "the transcript must be longer than one page, got {total} bytes: {response}"
    );
    assert!(
        next < 32_768,
        "a window that would split a character must end before it: {next} of {total}: {response}"
    );
    assert_eq!(
        transcript.len() as u64,
        next,
        "the served text is exactly the bytes the cursor claims: {response}"
    );
    assert!(
        transcript.ends_with('字') || transcript.ends_with('p'),
        "the page must end on a whole character: {:?}",
        transcript.chars().last()
    );
}
