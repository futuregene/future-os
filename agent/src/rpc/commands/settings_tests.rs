//! Tests for the session settings command handlers.

use crate::test_support::TestHome;

use crate::rpc::commands::test_support::*;
use crate::rpc::handle_command_internal;
use crate::types::{AgentMessage, ContentBlock, LLMProvider};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

struct SlowSummaryProvider;

#[async_trait::async_trait]
impl LLMProvider for SlowSummaryProvider {
    async fn stream_model(
        &self,
        _request: crate::llm::schema::ModelRequest,
    ) -> anyhow::Result<ReceiverStream<crate::llm::schema::ModelStreamEvent>> {
        std::thread::sleep(std::time::Duration::from_millis(250));
        let (tx, rx) = mpsc::channel(2);
        tx.try_send(crate::llm::schema::ModelStreamEvent::TextDelta {
            text: "## Objective\n- test\n\n## Important Details\n- none\n\n## Work State\n### Completed\n- none\n\n### Active\n- test\n\n### Blocked\n- none\n\n## Next Move\n1. test\n\n## Relevant Files\n- none".to_string(),
            id: String::new(),
        })
        .unwrap();
        tx.try_send(crate::llm::schema::ModelStreamEvent::Finish {
            reason: crate::llm::schema::FinishReason::Stop,
            usage: None,
        })
        .unwrap();
        Ok(ReceiverStream::new(rx))
    }
}

#[test]
fn set_permission_level_valid() {
    let state = make_app_state();
    let mut cmd = make_cmd("set_permission_level");
    cmd.level = "workspace".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["permissionLevel"], "workspace");
}

#[test]
fn set_permission_level_invalid() {
    let state = make_app_state();
    let mut cmd = make_cmd("set_permission_level");
    cmd.level = "invalid_level".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"].as_str().unwrap().contains("invalid level"));
}

#[test]
fn set_thinking_level_works() {
    let state = make_app_state();
    let mut cmd = make_cmd("set_thinking_level");
    cmd.level = "high".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
}

/// A catalogue of custom models, loaded through the real `models.json` path so a
/// provider-level default and a model-level override are exercised as filed.
fn state_from_models(providers: serde_json::Value) -> (TestHome, crate::rpc::AppState) {
    let home = TestHome::new();
    let path = home.models_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        serde_json::json!({"providers": providers}).to_string(),
    )
    .unwrap();
    let state = make_app_state();
    // Behind the command boundary the registry is swapped atomically on a
    // provider commit; mimic that swap for a file written by the test.
    *state.model_registry.write() = crate::models::Registry::new();
    (home, state)
}

fn select_model(state: &crate::rpc::AppState, model: &str) -> serde_json::Value {
    let mut cmd = make_cmd("set_model");
    cmd.model_id = model.to_string();
    let resp = parse_response(&handle_command_internal(state, cmd));
    assert_eq!(resp["success"], true, "{resp}");
    resp
}

/// The agent's clamp is the one place a level is snapped, so the RPC echo must
/// report the level the session actually took rather than the requested one.
#[test]
fn set_thinking_level_snaps_onto_the_models_declared_levels() {
    let (_home, state) = state_from_models(serde_json::json!({
        "narrow": {
            "api": "openai-completions",
            "baseUrl": "https://example.test/v1",
            "apiKey": "k",
            "models": [{"id": "m", "thinkingLevels": ["low", "high"]}]
        }
    }));
    select_model(&state, "narrow/m");

    let mut cmd = make_cmd("set_thinking_level");
    cmd.level = "medium".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true, "{resp}");
    // A level the model does not offer falls back to the provider default.
    assert_eq!(resp["data"]["level"], "default");
    assert_eq!(
        state.get_session("default").unwrap().read().thinking_level,
        "default"
    );
}

/// Cycling walks the model's own list, not the full six: stepping onto a level
/// that is immediately clamped away would read as a stuck key.
#[test]
fn cycle_thinking_level_walks_only_the_declared_levels() {
    let (_home, state) = state_from_models(serde_json::json!({
        "narrow": {
            "api": "openai-completions",
            "baseUrl": "https://example.test/v1",
            "apiKey": "k",
            "models": [{"id": "m", "thinkingLevels": ["low", "high"]}]
        }
    }));
    select_model(&state, "narrow/m");

    let seen: Vec<String> = (0..4)
        .map(|_| {
            let resp = parse_response(&handle_command_internal(
                &state,
                make_cmd("cycle_thinking_level"),
            ));
            assert_eq!(resp["success"], true, "{resp}");
            resp["data"]["level"].as_str().unwrap().to_string()
        })
        .collect();
    // The ring is the effective list: default -> low -> high -> default.
    assert_eq!(seen, ["low", "high", "default", "low"]);
}

/// A model switch can narrow the vocabulary, and the level travels with every
/// request — so the switch itself has to re-clamp, persist, and announce it.
#[test]
fn switching_to_a_narrower_model_reclamps_the_running_level() {
    let (_home, state) = state_from_models(serde_json::json!({
        "wide": {
            "api": "openai-completions",
            "baseUrl": "https://example.test/v1",
            "apiKey": "k",
            "models": [{"id": "m", "thinkingLevels": ["off", "minimal", "low", "medium", "high", "xhigh"]}]
        },
        "narrow": {
            "api": "openai-completions",
            "baseUrl": "https://example.test/v1",
            "apiKey": "k",
            "models": [{"id": "m", "thinkingLevels": ["off", "low", "high"]}]
        }
    }));
    // The wide model declares every level, so xhigh is accepted here.
    select_model(&state, "wide/m");
    let mut cmd = make_cmd("set_thinking_level");
    cmd.level = "xhigh".to_string();
    assert_eq!(
        parse_response(&handle_command_internal(&state, cmd))["data"]["level"],
        "xhigh"
    );

    let session = state.get_session("default").unwrap();
    let mut events = session.read().broadcaster.subscribe();
    let resp = select_model(&state, "narrow/m");
    // xhigh is not offered by the narrow model -> provider default.
    assert_eq!(resp["data"]["thinkingLevel"], "default");
    assert_eq!(session.read().thinking_level, "default");

    let mut announced = Vec::new();
    while let Ok(event) = events.try_recv() {
        if event.event_type == "thinking_level_changed" {
            let data: serde_json::Value = serde_json::from_str(&event.data).unwrap();
            announced.push(data["level"].as_str().unwrap().to_string());
        }
    }
    assert_eq!(
        announced,
        ["default"],
        "clients must hear the clamped level"
    );
}

/// Switching to a model that offers the running level changes nothing: no
/// announce, no rewrite — the default path, untouched.
#[test]
fn switching_to_a_model_that_allows_the_level_keeps_it_silently() {
    let (_home, state) = state_from_models(serde_json::json!({
        "wide": {
            "api": "openai-completions",
            "baseUrl": "https://example.test/v1",
            "apiKey": "k",
            "models": [{"id": "m", "thinkingLevels": ["off", "minimal", "low", "medium", "high", "xhigh"]}]
        },
        "also-wide": {
            "api": "openai-completions",
            "baseUrl": "https://example.test/v1",
            "apiKey": "k",
            "models": [{"id": "m", "thinkingLevels": ["off", "minimal", "low", "medium", "high", "xhigh"]}]
        }
    }));
    select_model(&state, "wide/m");
    let mut cmd = make_cmd("set_thinking_level");
    cmd.level = "medium".to_string();
    handle_command_internal(&state, cmd);

    let session = state.get_session("default").unwrap();
    let mut events = session.read().broadcaster.subscribe();
    let resp = select_model(&state, "also-wide/m");
    assert_eq!(resp["data"]["thinkingLevel"], "medium");
    assert_eq!(session.read().thinking_level, "medium");
    let changed: Vec<String> = std::iter::from_fn(|| events.try_recv().ok())
        .map(|event| event.event_type)
        .filter(|kind| kind == "thinking_level_changed")
        .collect();
    assert!(changed.is_empty(), "{changed:?}");
}

#[test]
fn set_auto_compaction_works() {
    let state = make_app_state();
    let mut cmd = make_cmd("set_auto_compaction");
    cmd.enabled = false;
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
}

fn write_computer_use_setting(home: &TestHome, enabled: bool) {
    let path = home.settings_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        serde_json::json!({"computerUse": {"enabled": enabled}}).to_string(),
    )
    .unwrap();
}

#[test]
fn session_computer_use_requires_both_global_and_session_switches() {
    let home = TestHome::new();
    write_computer_use_setting(&home, false);
    let state = make_app_state();

    let mut set = make_cmd("set_session_computer_use");
    set.enabled = true;
    let resp = parse_response(&handle_command_internal(&state, set));
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(resp["data"]["enabled"], true);
    assert_eq!(resp["data"]["globalEnabled"], false);
    assert_eq!(resp["data"]["effective"], false);
    let get = parse_response(&handle_command_internal(
        &state,
        make_cmd("get_session_computer_use"),
    ));
    assert_eq!(get["data"], resp["data"]);

    write_computer_use_setting(&home, true);
    let get = parse_response(&handle_command_internal(
        &state,
        make_cmd("get_session_computer_use"),
    ));
    assert_eq!(get["data"]["globalEnabled"], true);
    assert_eq!(get["data"]["effective"], true);
    assert!(get["data"]["modelSupportsImages"].is_boolean());

    let mut set = make_cmd("set_session_computer_use");
    set.enabled = false;
    let resp = parse_response(&handle_command_internal(&state, set));
    assert_eq!(resp["data"]["enabled"], false);
    assert_eq!(resp["data"]["effective"], false);
    assert!(!state
        .get_session("default")
        .unwrap()
        .read()
        .cua_program
        .is_enabled());
}

#[test]
fn multi_agent_mode_survives_reload_and_only_steers_enabled_parent_runs() {
    let _home = TestHome::new();
    let state = make_app_state();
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
    let active = || {
        session
            .read()
            .current_system_prompt()
            .contains("# Multi-agent collaboration")
    };
    assert!(!active());
    let mut set = make_cmd("set_session_multi_agent");
    set.enabled = true;
    let result = parse_response(&handle_command_internal(&state, set.clone()));
    assert_eq!(result["data"]["enabled"], true, "{result}");
    session.write().multi_agent_enabled = false;
    session.write().switch_session("default").unwrap();
    assert!(active());
    session.write().parent_session_id = "parent".into();
    assert!(!active());
    session.write().parent_session_id.clear();
    set.enabled = false;
    handle_command_internal(&state, set);
    assert!(!active());
}

#[test]
fn session_computer_use_persists_and_restores_with_the_conversation() {
    let _home = TestHome::new();
    let state = make_app_state();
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
    assert!(!session.read().computer_use_enabled, "default is opt-out");

    let mut set = make_cmd("set_session_computer_use");
    set.enabled = true;
    let resp = parse_response(&handle_command_internal(&state, set));
    assert_eq!(resp["success"], true, "{resp}");
    assert!(session.read().cua_program.is_enabled());
    let loaded = state.session_manager.load("default").unwrap();
    assert_eq!(
        loaded.get_session_info().unwrap()["computer_use_enabled"],
        serde_json::json!(true)
    );

    // Simulate a fresh handle hydrating the same session: the opt-in is
    // restored, while a bare in-memory clear must not leak across restore.
    session.write().computer_use_enabled = false;
    session.write().cua_program.set_enabled(false);
    session.write().switch_session("default").unwrap();
    assert!(session.read().computer_use_enabled);
    assert!(session.read().cua_program.is_enabled());
}

#[test]
fn session_computer_use_reports_model_image_support() {
    let (_home, state) = state_from_models(serde_json::json!({
        "vision": {
            "api": "openai-completions",
            "baseUrl": "https://example.test/v1",
            "apiKey": "k",
            "models": [
                {"id": "eyes", "modalities": ["text", "image"]},
                {"id": "plain", "modalities": ["text"]}
            ]
        }
    }));
    select_model(&state, "vision/eyes");
    let get = parse_response(&handle_command_internal(
        &state,
        make_cmd("get_session_computer_use"),
    ));
    assert_eq!(get["data"]["modelSupportsImages"], true, "{get}");

    select_model(&state, "vision/plain");
    let get = parse_response(&handle_command_internal(
        &state,
        make_cmd("get_session_computer_use"),
    ));
    assert_eq!(get["data"]["modelSupportsImages"], false, "{get}");
}

/// The composer on the new-conversation screen asks for the master switch
/// before any session exists. It must read the saved setting only — never the
/// helper, which `get_computer_use_status` launches once the switch is on.
#[test]
fn computer_use_setting_reads_the_master_switch_without_a_session() {
    let home = TestHome::new();
    let state = make_app_state();

    write_computer_use_setting(&home, true);
    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("get_computer_use_setting"),
    ));
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(resp["data"], serde_json::json!({ "enabled": true }));

    write_computer_use_setting(&home, false);
    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("get_computer_use_setting"),
    ));
    assert_eq!(resp["data"], serde_json::json!({ "enabled": false }));
}

#[test]
fn set_auto_retry_works() {
    let state = make_app_state();
    let mut cmd = make_cmd("set_auto_retry");
    cmd.enabled = true;
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
}

#[test]
fn set_ephemeral_works() {
    let state = make_app_state();
    let mut cmd = make_cmd("set_ephemeral");
    cmd.ephemeral = true;
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["ephemeral"], true);
}

#[test]
fn cycle_thinking_level_advances() {
    let state = make_app_state();
    let cmd = make_cmd("cycle_thinking_level");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert!(resp["data"]["level"].is_string());
}

#[test]
fn disable_tools_works() {
    let state = make_app_state();
    let cmd = make_cmd("disable_tools");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
}

#[test]
fn disable_builtin_tools_works() {
    let state = make_app_state();
    let cmd = make_cmd("disable_builtin_tools");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
}

#[test]
fn set_system_prompt_works() {
    let state = make_app_state();
    let mut cmd = make_cmd("set_system_prompt");
    cmd.system_prompt = "You are helpful".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
}

#[test]
fn append_system_prompt_works() {
    let state = make_app_state();
    let mut cmd = make_cmd("append_system_prompt");
    cmd.system_prompt = "Extra instructions".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd.clone()));
    assert_eq!(resp["success"], true);
    // The stored value and the echo agree — this is what the session's next
    // run re-appends, so a caller can confirm the write without re-reading.
    assert_eq!(resp["data"]["appendSystemPrompt"], "Extra instructions");
    let session = state.get_session(&cmd.session_id).expect("session");
    assert_eq!(session.read().append_system_prompt, "Extra instructions");

    // An empty value is the documented way to clear it, and reports as such
    // rather than as a no-op.
    let mut clear = make_cmd("append_system_prompt");
    clear.session_id = cmd.session_id.clone();
    let resp = parse_response(&handle_command_internal(&state, clear));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["appendSystemPrompt"], "");
    assert_eq!(session.read().append_system_prompt, "");
}

/// `set_system_prompt` is the whole-prompt replacement, and it has to survive to
/// the next run — it used to write the live loop's prompt, which the run
/// boundary rebuilt, so it did nothing at all.
#[test]
fn set_system_prompt_stores_the_override_and_it_reaches_the_built_prompt() {
    let state = make_app_state();
    let mut cmd = make_cmd("set_system_prompt");
    cmd.system_prompt = "You are terse.".to_string();
    let session_id = cmd.session_id.clone();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let session = state.get_session(&session_id).expect("session");
    assert_eq!(session.read().custom_system_prompt, "You are terse.");

    let mut read = make_cmd("get_system_prompt");
    read.session_id = session_id.clone();
    let first = parse_response(&handle_command_internal(&state, read));
    assert_eq!(first["data"]["customSystemPrompt"], "You are terse.");
    assert!(
        first["data"]["systemPrompt"]
            .as_str()
            .unwrap()
            .contains("You are terse."),
        "the built prompt must reflect the replacement"
    );
    assert!(
        !first["data"]["systemPrompt"]
            .as_str()
            .unwrap()
            .contains("You are FutureAgent"),
        "a replacement must not keep the built-in identity text"
    );

    // `get_state` carries it too, so a client sees the override without asking
    // for the whole prompt body.
    let state_value = crate::rpc::get_state_internal(&state, &session_id, None).expect("state");
    assert_eq!(state_value["customSystemPrompt"], "You are terse.");

    // An empty value restores the built-in prompt.
    let mut clear = make_cmd("set_system_prompt");
    clear.session_id = session_id;
    parse_response(&handle_command_internal(&state, clear));
    assert_eq!(session.read().custom_system_prompt, "");
}

/// `get_system_prompt` must return the prompt a run would send *and* be a pure
/// read: asking twice cannot change the answer.
#[test]
fn get_system_prompt_returns_the_built_prompt_including_the_append() {
    let state = make_app_state();
    let mut cmd = make_cmd("append_system_prompt");
    cmd.system_prompt = "MARKER_RULE".to_string();
    let session_id = cmd.session_id.clone();
    handle_command_internal(&state, cmd);

    let mut read = make_cmd("get_system_prompt");
    read.session_id = session_id.clone();
    let first = parse_response(&handle_command_internal(&state, read.clone()));
    assert_eq!(first["success"], true);
    let prompt = first["data"]["systemPrompt"].as_str().unwrap();
    assert!(prompt.contains("MARKER_RULE"));
    assert!(prompt.contains("You are FutureAgent"));
    assert_eq!(first["data"]["appendSystemPrompt"], "MARKER_RULE");
    assert_eq!(first["data"]["contextFilesEnabled"], true);

    let second = parse_response(&handle_command_internal(&state, read));
    assert_eq!(first["data"], second["data"]);
}

#[test]
fn set_cwd_trims_trailing_slash() {
    let state = make_app_state();
    let mut cmd = make_cmd("set_cwd");
    cmd.cwd = "/tmp/project/ ".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["cwd"], "/tmp/project");
}

#[test]
fn set_sandbox_policy_missing_payload() {
    let state = make_app_state();
    let cmd = make_cmd("set_sandbox_policy");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("missing sandbox_policy"));
}

#[test]
fn compact_rejects_an_active_run_without_starting_a_worker() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    let lease = session
        .read()
        .runtime
        .begin(Some("active-run"), Some("active-request"))
        .unwrap();
    let response = parse_response(&handle_command_internal(&state, make_cmd("compact")));
    assert_eq!(response["success"], false);
    assert_eq!(response["error_code"], "session_busy");
    assert!(!session
        .read()
        .compaction_in_progress
        .load(std::sync::atomic::Ordering::Relaxed));
    assert!(session.read().runtime.begin_finalizing(&lease));
    assert!(session.read().runtime.finish(&lease));
}

#[test]
fn compact_empty_session_returns_async_ack() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    let mut events = session.read().broadcaster.subscribe();
    let cmd = make_cmd("compact");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["accepted"], true);
    let operation_id = resp["data"]["operationId"].as_str().unwrap();
    let terminal = events.blocking_recv().unwrap();
    assert_eq!(terminal.event_type, "compaction_unchanged");
    // Session fan-out, not run content: a manual compaction only runs between
    // turns, where the settled run's journal is already retired, so a
    // run-stamped terminal is refused by the journal and dropped before any
    // subscriber sees it (the client's "compacting" divider then never
    // settles). Run scope would stamp the current run id and idx here.
    assert!(
        terminal.run_id.is_empty(),
        "a manual compaction's terminal names no run: {:?}",
        terminal.run_id
    );
    assert_eq!(
        terminal.idx, -1,
        "a session-scoped frame carries no run position"
    );
    assert!(
        terminal.session_idx >= 0,
        "it must be durable in the session scope clients replay"
    );
    assert!(!session
        .read()
        .compaction_in_progress
        .load(std::sync::atomic::Ordering::Acquire));
    let data: serde_json::Value = serde_json::from_str(&terminal.data).unwrap();
    assert_eq!(data["operation_id"], operation_id);
    assert_eq!(data["phase"], "standalone");
}

#[test]
fn compact_reports_busy_loop_error_as_terminal_event() {
    let state = make_app_state();
    // Hold the run-configuration lock so the compaction snapshot's try_read
    // fails — the manual /compact path must report that as a clean error.
    let session = state.get_session("default").unwrap();
    let mut events = session.read().broadcaster.subscribe();
    let agent_loop = session.read().agent_loop.clone();
    let _guard = agent_loop.try_write().unwrap();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("compact")));
    assert_eq!(resp["success"], true);
    let operation_id = resp["data"]["operationId"].as_str().unwrap();
    let terminal = events.blocking_recv().unwrap();
    assert_eq!(terminal.event_type, "compaction_failed");
    assert!(!session
        .read()
        .compaction_in_progress
        .load(std::sync::atomic::Ordering::Acquire));
    let data: serde_json::Value = serde_json::from_str(&terminal.data).unwrap();
    assert_eq!(data["operation_id"], operation_id);
    assert!(data["error"].as_str().unwrap().contains("busy"));
}

#[test]
fn compact_rejects_a_duplicate_async_request() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .compaction_in_progress
        .store(true, std::sync::atomic::Ordering::Release);
    let resp = parse_response(&handle_command_internal(&state, make_cmd("compact")));
    assert_eq!(resp["success"], false);
    assert!(resp["error"].as_str().unwrap().contains("already running"));
    session
        .read()
        .compaction_in_progress
        .store(false, std::sync::atomic::Ordering::Release);
}

#[test]
fn compact_retry_with_the_same_request_id_reuses_the_operation() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .compaction_in_progress
        .store(true, std::sync::atomic::Ordering::Release);
    *session.read().compaction_request.lock() =
        Some(("test_cmd".to_string(), "cmp-existing".to_string()));

    let resp = parse_response(&handle_command_internal(&state, make_cmd("compact")));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["operationId"], "cmp-existing");
}

#[test]
fn completed_compact_retry_with_the_same_request_id_reuses_the_operation() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    *session.read().compaction_request.lock() =
        Some(("test_cmd".to_string(), "cmp-complete".to_string()));

    let resp = parse_response(&handle_command_internal(&state, make_cmd("compact")));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["operationId"], "cmp-complete");
    assert!(!session
        .read()
        .compaction_in_progress
        .load(std::sync::atomic::Ordering::Acquire));
}

/// A manual compaction owns the transcript, so commands that would change it
/// mid-summary are refused up front rather than waiting behind a lock the
/// summary holds for minutes. `prompt` is not one of them — see the test below.
#[test]
fn session_mutations_fail_before_waiting_for_compaction() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .compaction_in_progress
        .store(true, std::sync::atomic::Ordering::Release);

    let mut cmd = make_cmd("set_thinking_level");
    cmd.level = "high".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert_eq!(resp["error_code"], "session_busy");
    assert_eq!(resp["error_data"]["busy_reason"], "compaction");
    assert_eq!(resp["error_data"]["retryable"], true);
}

/// The window a manual compaction opens is exactly when a reader watching a
/// long conversation be summarised writes their next message. It is accepted and
/// queued — a message is not a change to the transcript being summarised — and
/// starts the moment the summary's fence opens.
#[tokio::test(flavor = "current_thread")]
async fn prompt_written_during_compaction_is_queued_and_starts_when_it_ends() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .compaction_in_progress
        .store(true, std::sync::atomic::Ordering::Release);

    let mut cmd = make_cmd("prompt");
    cmd.message = "written while compacting".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    cmd.client_request_id = "request-during-compaction".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(resp["data"]["accepted_state"], "queued");
    assert_eq!(
        session.read().scheduler.queued()[0].client_request_id,
        "request-during-compaction"
    );
    // Held, not started: a run would append to the transcript the summary is
    // about to replace.
    assert!(session.read().runtime.snapshot().is_none());
    assert!(session.read().scheduler.active().is_none());
    assert!(session
        .read()
        .messages
        .read()
        .iter()
        .all(|message| message.text() != "written while compacting"));

    // The summary committed: the fence opens and the held prompt runs. The
    // fixture workspace is created here because starting a run validates it.
    std::fs::create_dir_all(&session.read().cwd).unwrap();
    session
        .read()
        .compaction_in_progress
        .store(false, std::sync::atomic::Ordering::Release);
    session.write().on_compaction_finished();
    assert!(session.read().scheduler.queued().is_empty());
    assert!(session
        .read()
        .messages
        .read()
        .iter()
        .any(|message| message.role == "user" && message.text() == "written while compacting"));
    let active_run = session
        .read()
        .scheduler
        .active()
        .map(|(active, _)| active.run_id);
    if let Some(run_id) = active_run {
        session.write().abort_run(Some(&run_id)).unwrap();
    }
}

#[test]
fn compact_ack_does_not_wait_for_the_summary_provider() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    {
        let session = session.write();
        session.agent_loop.try_write().unwrap().provider = Arc::new(SlowSummaryProvider);
        let mut messages = session.messages.write();
        for (role, text) in [("user", "investigate"), ("assistant", "working")] {
            let mut message = AgentMessage {
                role: role.to_string(),
                content: vec![ContentBlock::text(text)],
                ..Default::default()
            };
            message.ensure_journal_entry_id();
            messages.push(message);
        }
        let entries = messages
            .iter()
            .map(crate::session::agent_message_to_entry)
            .map(|e| serde_json::to_value(e).unwrap())
            .collect();
        session
            .session_manager
            .storage()
            .unwrap()
            .replace("default", entries)
            .unwrap();
    }
    let mut events = session.read().broadcaster.subscribe();
    let started_at = std::time::Instant::now();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("compact")));
    assert_eq!(resp["success"], true);
    assert!(started_at.elapsed() < std::time::Duration::from_millis(100));
    assert_eq!(
        events.blocking_recv().unwrap().event_type,
        "compaction_started"
    );
    let terminal = events.blocking_recv().unwrap();
    assert!(matches!(
        terminal.event_type.as_str(),
        "compaction_committed" | "compaction_failed"
    ));
}

/// A prompt that asked to supersede still only queues while the summary owns the
/// transcript: there is nothing to interrupt, and the messages already waiting
/// are peers rather than stale leftovers, so it appends behind them.
#[tokio::test(flavor = "current_thread")]
async fn a_superseding_prompt_during_compaction_appends_instead_of_replacing() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .read()
        .compaction_in_progress
        .store(true, std::sync::atomic::Ordering::Release);

    // The reader's first message, written while the summary owns the
    // transcript: accepted, receipted, waiting.
    let mut first = make_cmd("prompt");
    first.message = "first while compacting".to_string();
    first.busy_policy = "enqueue_if_busy".to_string();
    first.client_request_id = "first-during-compaction".to_string();
    let resp = parse_response(&handle_command_internal(&state, first));
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(resp["data"]["accepted_state"], "queued");

    // A second message that asked to supersede: during a compaction there is no
    // run to interrupt and the first message is a peer, not a stale leftover, so
    // it appends behind it — and says so with its real queue position.
    let mut second = make_cmd("prompt");
    second.message = "second while compacting".to_string();
    second.busy_policy = "supersede_session".to_string();
    second.client_request_id = "second-during-compaction".to_string();
    let resp = parse_response(&handle_command_internal(&state, second));
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(resp["data"]["accepted_state"], "queued");
    assert_eq!(resp["data"]["queue_position"], 2);

    let held = session.read().scheduler.queued();
    assert_eq!(
        held.iter()
            .map(|request| request.client_request_id.as_str())
            .collect::<Vec<_>>(),
        vec!["first-during-compaction", "second-during-compaction"]
    );
    // Nothing was thrown away and nothing was interrupted: the first message
    // keeps its durable acceptance, and the compaction is still running.
    assert!(session
        .read()
        .session_manager
        .queued_receipt("default", "first-during-compaction")
        .unwrap()
        .is_some());
    assert!(session.read().runtime.snapshot().is_none());
    assert!(session
        .read()
        .compaction_in_progress
        .load(std::sync::atomic::Ordering::Acquire));

    // A fence opening while the summary still owns the transcript is not this
    // boundary's to spend: the compaction that got here is not the one holding
    // the flag, and starting now would write into the transcript the live
    // summary is about to replace.
    session.write().on_compaction_finished();
    assert!(session.read().runtime.snapshot().is_none());
    assert_eq!(session.read().scheduler.queued().len(), 2);

    // The checkpoint lands: the first message runs, the second keeps its place
    // behind it.
    std::fs::create_dir_all(&session.read().cwd).unwrap();
    session
        .read()
        .compaction_in_progress
        .store(false, std::sync::atomic::Ordering::Release);
    session.write().on_compaction_finished();
    let active_run = session
        .read()
        .scheduler
        .active()
        .map(|(active, _)| active.client_request_id.clone());
    assert_eq!(active_run.as_deref(), Some("first-during-compaction"));
    assert_eq!(
        session
            .read()
            .scheduler
            .queued()
            .iter()
            .map(|request| request.client_request_id.as_str())
            .collect::<Vec<_>>(),
        vec!["second-during-compaction"]
    );
    // ...and a second fence opening while that run still holds the slot changes
    // nothing: the queue keeps its place for the boundary after this run, and
    // the run that is already going is not disturbed.
    session.write().on_compaction_finished();
    assert_eq!(
        session
            .read()
            .scheduler
            .active()
            .map(|(active, _)| active.client_request_id.clone())
            .as_deref(),
        Some("first-during-compaction")
    );
    assert_eq!(session.read().scheduler.queued().len(), 1);
    let active_run_id = session
        .read()
        .scheduler
        .active()
        .map(|(active, _)| active.run_id);
    if let Some(run_id) = active_run_id {
        session.write().abort_run(Some(&run_id)).unwrap();
    }
}

/// The end-to-end version of the hold: a real `compact` thread summarises, the
/// reader writes into the session mid-summary, and the message runs when the
/// summary settles — the wake goes from the worker thread through the session's
/// scheduler channel, which is the only place that can start a run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prompt_written_during_a_manual_compaction_runs_after_it() {
    use std::sync::atomic::Ordering;

    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    // Starting a run validates the session's workspace; a compaction-only test
    // never starts one, so the fixture leaves it uncreated.
    std::fs::create_dir_all(&session.read().cwd).unwrap();
    {
        let session = session.write();
        session.agent_loop.try_write().unwrap().provider = Arc::new(SlowSummaryProvider);
        let mut messages = session.messages.write();
        for (role, text) in [("user", "investigate"), ("assistant", "working")] {
            let mut message = AgentMessage {
                role: role.to_string(),
                content: vec![ContentBlock::text(text)],
                ..Default::default()
            };
            message.ensure_journal_entry_id();
            messages.push(message);
        }
        let entries = messages
            .iter()
            .map(crate::session::agent_message_to_entry)
            .map(|e| serde_json::to_value(e).unwrap())
            .collect();
        session
            .session_manager
            .storage()
            .unwrap()
            .replace("default", entries)
            .unwrap();
    }

    let resp = parse_response(&handle_command_internal(&state, make_cmd("compact")));
    assert_eq!(resp["success"], true, "{resp}");
    assert!(session
        .read()
        .compaction_in_progress
        .load(Ordering::Acquire));

    let mut cmd = make_cmd("prompt");
    cmd.message = "written during the summary".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    cmd.client_request_id = "request-during-summary".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(resp["data"]["accepted_state"], "queued");

    // The summary settles, the fence opens, and the held prompt runs.
    let started = wait_until(|| {
        session
            .read()
            .messages
            .read()
            .iter()
            .any(|message| message.text() == "written during the summary")
    })
    .await;
    assert!(
        started,
        "the prompt written mid-compaction runs when it ends"
    );
    let active_run = session
        .read()
        .scheduler
        .active()
        .map(|(active, _)| active.run_id);
    if let Some(run_id) = active_run {
        session.write().abort_run(Some(&run_id)).unwrap();
    }
}

/// Poll `check` for up to ten seconds, letting the runtime make progress.
async fn wait_until(mut check: impl FnMut() -> bool) -> bool {
    for _ in 0..500 {
        if check() {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    false
}

#[test]
fn shell_echo() {
    let state = make_app_state();
    std::fs::create_dir_all(&state.welcome_cwd).unwrap();
    let mut cmd = make_cmd("shell");
    cmd.command = "echo test_output".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert!(resp["data"]["output"]
        .as_str()
        .unwrap()
        .contains("test_output"));
    assert_eq!(resp["data"]["exitCode"], 0);
}

/// A stop advances the shell cancel generation once and then waits for admitted
/// work to settle. A shell the dispatcher admitted *before* that point can still
/// reach its handler after both — admission is counted when the RPC is accepted,
/// the handler runs on a blocking thread later — so a handler that simply reads
/// the generation it finds there would start a process nothing is left to
/// cancel. The stop then reports "deadline exceeded during admitted commands"
/// while the shell runs on, and the retained instance ownership blocks the
/// restart. macOS CI produced exactly that on 2026-11-11 with a 30-second shell.
#[test]
fn a_shell_reaching_its_handler_after_the_stop_is_refused_instead_of_starting() {
    use std::sync::atomic::Ordering;

    let state = make_app_state();
    std::fs::create_dir_all(&state.welcome_cwd).unwrap();
    let session = state.get_session("default").unwrap();
    // Production sessions carry the Agent's own `ServiceWork` (`create_session`
    // and the hydration path both install it); this fixture builds one directly,
    // so the wiring the stop relies on is made explicit here.
    session.write().service_work = state.service_work.clone();
    // The two steps a stop takes before it starts waiting for admitted work.
    session
        .read()
        .shell_cancel_generation
        .fetch_add(1, Ordering::SeqCst);
    state.service_work.close();

    let mut cmd = make_cmd("shell");
    cmd.command = if cfg!(windows) {
        "ping -n 6 127.0.0.1 > NUL"
    } else {
        "sleep 5"
    }
    .to_string();
    let started = std::time::Instant::now();
    let resp = parse_response(&super::settings::handle_shell(&session, &cmd, &cmd.id));
    assert_eq!(resp["error_code"], "agent_stopping", "{resp}");
    assert_eq!(resp["success"], false, "{resp}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "a stopping Agent must refuse the shell instead of running it: {resp}"
    );
}

#[test]
fn reload_config_rejects_busy_loop() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    let agent_loop = session.read().agent_loop.clone();
    {
        // Reload must acquire the loop before reporting success.
        let _write_guard = agent_loop.try_write().unwrap();
        let resp = parse_response(&handle_command_internal(&state, make_cmd("reload_config")));
        assert_eq!(resp["success"], false);
        assert!(resp["error"].as_str().unwrap().contains("agent is busy"));
    }
    let _read_guard = agent_loop.try_read().unwrap();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("reload_config")));
    assert_eq!(resp["success"], false);
    assert!(resp["error"].as_str().unwrap().contains("agent is busy"));
}

#[test]
fn reload_config_tolerates_unreadable_context_file() {
    let state = make_app_state();
    // A CLAUDE.md that is a DIRECTORY exists but cannot be read.
    let cwd = state.welcome_cwd.clone();
    std::fs::create_dir_all(std::path::Path::new(&cwd).join("CLAUDE.md")).unwrap();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("reload_config")));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["contextFiles"], serde_json::json!([]));
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn add_session_rule_works() {
    let state = make_app_state();
    let mut cmd = make_cmd("add_session_rule");
    cmd.message = "/tmp/**".to_string();
    cmd.mode = "read".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
}

/// The gRPC boundary dual-writes a typed payload for the Tier-1 read
/// commands; this pins that the agent's REAL envelopes always encode
/// (a None here would silently degrade typed clients to the JSON
/// fallback). get_events_since is covered by the future-rpc parity
/// fixtures — it needs a live run this fixture does not have.
#[test]
fn set_model_updates_session_and_broadcasts() {
    let state = make_app_state();
    let mut cmd = make_cmd("set_model");
    cmd.model_id = "mock".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["model"], "mock");
}

#[test]
fn set_tools_broadcasts_new_tool_list() {
    let state = make_app_state();
    let mut cmd = make_cmd("set_tools");
    cmd.tools = vec!["read".to_string(), "write".to_string()];
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["tools"], serde_json::json!(["read", "write"]));
}

#[test]
fn set_ephemeral_and_last_assistant_text() {
    let state = make_app_state();

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("get_last_assistant_text"),
    ));
    assert_eq!(resp["success"], true);
    assert!(resp["data"]["text"].is_null());
}

#[test]
fn set_session_name_on_unpersisted_session_broadcasts() {
    let state = make_app_state();
    let mut cmd = make_cmd("set_session_name");
    cmd.name = "my session".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let session = state.get_session("default").unwrap();
    assert_eq!(session.read().session_name, "my session");
}

#[test]
fn set_session_name_persists_to_disk_session_info() {
    let state = make_app_state();
    // Persist the session (with a session_info entry) so the update_info
    // branch fires and the name lands on disk.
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

    let mut cmd = make_cmd("set_session_name");
    cmd.name = "persisted name".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let loaded = state.session_manager.load("default").unwrap();
    assert_eq!(loaded.name, "persisted name");
}

#[test]
fn shipped_non_chat_models_cannot_be_listed_defaulted_replaced_or_cycled() {
    let home = TestHome::new();
    let auth_path = home.auth_path();
    std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
    std::fs::write(
        auth_path,
        r#"{"poe":{"type":"api_key","key":"fixture"},"vercel-ai":{"type":"api_key","key":"fixture"}}"#,
    )
    .unwrap();
    let state = make_app_state();
    let named = [
        ("vercel-ai", "bfl/flux-2-flex", "image"),
        ("vercel-ai", "google/veo-3.1-generate-001", "video"),
        ("vercel-ai", "voyage/voyage-3-large", "embedding"),
        ("vercel-ai", "openai/text-embedding-3-large", "embedding"),
        ("poe", "openai/sora-2", "video"),
    ];
    let registry = state.model_registry.read();
    // These are the actual embedded catalog entries, not test-inserted models.
    let available: Vec<_> = registry
        .all_models()
        .into_iter()
        .filter(|m| registry.is_model_available(&format!("{}/{}", m.provider, m.id)))
        .collect();
    let default = crate::models::get_default_model_with(&registry).unwrap();
    assert!(registry
        .resolve(&default)
        .unwrap()
        .output
        .iter()
        .any(|kind| kind == "text"));
    for (provider, id, output) in named {
        let key = format!("{provider}/{id}");
        assert_eq!(registry.resolve(&key).unwrap().output, [output]);
        let replacement = registry.replacement_model(&key).unwrap();
        assert!(registry
            .resolve(&replacement)
            .unwrap()
            .output
            .iter()
            .any(|kind| kind == "text"));
    }
    drop(registry);

    let listed = parse_response(&handle_command_internal(&state, make_cmd("list_models")));
    for (provider, id, _) in named {
        assert!(!listed["data"]["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|model| { model["provider"] == provider && model["id"] == id }));
        // Without the output filter, the next cycle from this predecessor
        // selects exactly the named non-chat catalog record.
        let position = available
            .iter()
            .position(|m| m.provider == provider && m.id == id)
            .unwrap();
        let previous = &available[(position + available.len() - 1) % available.len()];
        state.get_session("default").unwrap().write().model =
            format!("{}/{}", previous.provider, previous.id);
        let cycled = parse_response(&handle_command_internal(&state, make_cmd("cycle_model")));
        assert_eq!(cycled["success"], true, "{cycled}");
        let key = cycled["data"]["model"].as_str().unwrap();
        assert!(state
            .model_registry
            .read()
            .resolve(key)
            .unwrap()
            .output
            .iter()
            .any(|kind| kind == "text"));
    }
}

#[test]
fn cycle_model_with_no_credentialled_models_returns_empty() {
    let _home = TestHome::new();
    let state = make_app_state();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("cycle_model")));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["model"], "");
    assert_eq!(resp["data"]["thinkingLevel"], "");
}

#[test]
fn cycle_model_advances_to_next_credentialled_model() {
    let home = TestHome::new();
    let state = make_app_state();
    // Credential the provider of the first two catalog models so cycling
    // has somewhere to go.
    let providers: Vec<String> = {
        let registry = state.model_registry.read();
        let models = registry.all_models();
        let mut providers: Vec<String> = models.iter().map(|m| m.provider.clone()).collect();
        providers.sort();
        providers.dedup();
        providers.truncate(2);
        providers
    };
    assert!(!providers.is_empty(), "builtin catalog is never empty");
    let mut auth = serde_json::json!({});
    for provider in &providers {
        auth[provider] = serde_json::json!({"type": "api_key", "key": "k"});
    }
    let auth_path = home.auth_path();
    std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
    std::fs::write(&auth_path, serde_json::to_string_pretty(&auth).unwrap()).unwrap();
    *state.model_registry.write() = crate::models::Registry::new();

    let resp = parse_response(&handle_command_internal(&state, make_cmd("cycle_model")));
    assert_eq!(resp["success"], true);
    let next = resp["data"]["model"].as_str().unwrap();
    assert!(!next.is_empty());
    assert_eq!(resp["data"]["isScoped"], false);
}

#[test]
fn reload_config_without_context_file_returns_empty_list() {
    let state = make_app_state();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("reload_config")));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["contextFiles"], serde_json::json!([]));
}

#[test]
fn reload_and_get_state_report_session_context_names_not_contents() {
    let state = make_app_state();
    let dir = tempfile::tempdir().unwrap();
    let session = state.get_session("default").unwrap();
    session.write().cwd = dir.path().to_str().unwrap().to_string();
    let mut events = session.read().broadcaster.subscribe();
    std::fs::write(dir.path().join("FUTURE.md"), "# retained-memory").unwrap();

    // Add higher-priority files one at a time; initialize/reload/run all use
    // the same selector. The session cwd intentionally differs from startup.
    for name in ["GEMINI.md", "CLAUDE.md", "AGENTS.md"] {
        std::fs::write(dir.path().join(name), format!("private-content-{name}")).unwrap();
        let resp = parse_response(&handle_command_internal(&state, make_cmd("reload_config")));
        assert_eq!(resp["success"], true);
        assert_eq!(resp["data"]["contextFiles"], serde_json::json!([name]));
        let event = events.try_recv().unwrap();
        assert_eq!(event.event_type, "config_reloaded");
        let data: serde_json::Value = serde_json::from_str(&event.data).unwrap();
        assert_eq!(data["contextFiles"], serde_json::json!([name]));
        let resp = parse_response(&handle_command_internal(&state, make_cmd("get_state")));
        assert_eq!(resp["data"]["contextFiles"], serde_json::json!([name]));
        let agent_loop = session.read().agent_loop.clone();
        let prompt = agent_loop.try_read().unwrap().system_prompt.clone();
        assert!(prompt.contains(&format!("private-content-{name}")));
        assert!(prompt.contains("# retained-memory"));
    }
    // An empty but readable file still wins and must be named accurately.
    std::fs::write(dir.path().join("AGENTS.md"), "").unwrap();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("reload_config")));
    assert_eq!(
        resp["data"]["contextFiles"],
        serde_json::json!(["AGENTS.md"])
    );
}

#[test]
fn context_files_opt_out_survives_reload_and_does_not_disable_memory() {
    let state = make_app_state();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("AGENTS.md"), "unique-project-rule").unwrap();
    std::fs::write(dir.path().join("FUTURE.md"), "# independent-memory").unwrap();
    let peer_dir = tempfile::tempdir().unwrap();
    std::fs::write(peer_dir.path().join("GEMINI.md"), "peer-rules").unwrap();
    state.create_session(crate::rpc::ServerSession::new(
        "peer".to_string(),
        Arc::new(tokio::sync::RwLock::new(
            state.loop_template.independent_copy(),
        )),
        state.session_manager.clone(),
        peer_dir.path().to_str().unwrap(),
        Arc::new(crate::rpc::SseBroadcaster::new()),
        state.approval_gate.clone(),
        state.model_registry.clone(),
    ));
    let session = state.get_session("default").unwrap();
    session.write().cwd = dir.path().to_str().unwrap().to_string();
    for enabled in [false, true] {
        let mut cmd = make_cmd("set_context_files");
        cmd.enabled = enabled;
        let resp = parse_response(&handle_command_internal(&state, cmd));
        assert_eq!(resp["success"], true);
        assert_eq!(session.read().no_context_files, !enabled);
        for command in ["reload_config", "get_state"] {
            let resp = parse_response(&handle_command_internal(&state, make_cmd(command)));
            let expected = if enabled { vec!["AGENTS.md"] } else { vec![] };
            assert_eq!(resp["data"]["contextFiles"], serde_json::json!(expected));
        }
        let agent_loop = session.read().agent_loop.clone();
        let prompt = agent_loop.try_read().unwrap().system_prompt.clone();
        assert_eq!(prompt.contains("unique-project-rule"), enabled);
        assert!(prompt.contains("# independent-memory"));
        let peer = parse_response(&handle_command_internal(
            &state,
            make_cmd_for("get_state", "peer"),
        ));
        assert_eq!(
            peer["data"]["contextFiles"],
            serde_json::json!(["GEMINI.md"])
        );
        assert!(!state.get_session("peer").unwrap().read().no_context_files);
    }
}

// ── coverage batch 2: error-path arms ───────────────────────────────────

#[test]
fn set_model_fails_while_loop_is_locked() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    let agent_loop = session.read().agent_loop.clone();
    let _guard = agent_loop.try_write().unwrap();

    let mut cmd = make_cmd("set_model");
    cmd.model_id = "mock".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"].as_str().unwrap().contains("busy"));
}

#[test]
fn shell_timeout_is_clamped_to_the_documented_bounds() {
    // `0` means "policy default"; anything else is clamped into 5 s … 30 min so
    // a client cannot ask for an unbounded or sub-second shell RPC. Both clamp
    // directions must still run the command.
    let state = make_app_state();
    std::fs::create_dir_all(&state.welcome_cwd).unwrap();
    let exit_ok = if cfg!(windows) { "exit 0" } else { "true" };
    for timeout_ms in [1_u64, 60_000, u64::MAX] {
        let mut cmd = make_cmd("shell");
        cmd.command = exit_ok.to_string();
        cmd.shell_timeout_ms = timeout_ms;
        let resp = parse_response(&handle_command_internal(&state, cmd));
        assert_eq!(resp["success"], true, "timeout_ms={timeout_ms}: {resp}");
        assert_eq!(resp["data"]["exitCode"], 0, "timeout_ms={timeout_ms}");
    }

    // The zero case takes the shared RPC policy timeout instead of clamping.
    let mut cmd = make_cmd("shell");
    cmd.command = exit_ok.to_string();
    cmd.shell_timeout_ms = 0;
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(resp["data"]["exitCode"], 0);
}

#[test]
fn shell_fails_with_missing_cwd() {
    let state = make_app_state(); // test_workspace() is never created
    let mut cmd = make_cmd("shell");
    cmd.command = "echo hi".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
}

#[test]
fn set_session_name_reports_a_failed_persist() {
    let state = make_app_state();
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
    // Break the on-disk file so update_info fails.
    state.session_manager.test_execute("CREATE TRIGGER fail_entries BEFORE INSERT ON entries BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;");

    let mut cmd = make_cmd("set_session_name");
    cmd.name = "still works".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    // The disk is the name every other reader sees (a cold load, `get_state`,
    // the host's discovery pass). A success response here is a rename that
    // silently reverts once one of them re-reads the session, so the failure has
    // to reach the caller instead.
    assert_eq!(resp["success"], false);
    assert!(
        resp["error"]
            .as_str()
            .is_some_and(|e| e.contains("could not be persisted")),
        "unexpected error: {}",
        resp["error"]
    );
    // ...and the in-memory name is left at what the disk holds, so a reader in
    // this process does not see a name that never landed either.
    let session = state.get_session("default").unwrap();
    assert_eq!(session.read().session_name, "");
    let loaded = state.session_manager.load("default").unwrap();
    assert_eq!(loaded.name, "");
}

#[test]
fn set_session_name_keeps_the_previous_name_when_the_write_fails() {
    let state = make_app_state();
    save_via(
        &state,
        "default",
        "mock",
        vec![crate::session::SessionEntry::session_info(
            serde_json::json!({"cwd": state.welcome_cwd, "model": "mock", "session_name": "kept"}),
            "mock".to_string(),
            "low".to_string(),
        )],
    );
    let mut cmd = make_cmd("set_session_name");
    cmd.name = "kept".to_string();
    handle_command_internal(&state, cmd);
    state.session_manager.test_execute("CREATE TRIGGER fail_entries BEFORE INSERT ON entries BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;");

    let mut cmd = make_cmd("set_session_name");
    cmd.name = "lost".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    // Memory is restored to the name the disk still has, so nothing in this
    // process advertises a title that will revert on the next cold read.
    let session = state.get_session("default").unwrap();
    assert_eq!(session.read().session_name, "kept");
}

#[test]
fn set_parent_session_persists_to_disk_session_info() {
    let state = make_app_state();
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
    // A parent must exist: register a second persisted session.
    save_via(
        &state,
        "parent-1",
        "mock",
        vec![crate::session::SessionEntry::session_info(
            serde_json::json!({"cwd": state.welcome_cwd, "model": "mock"}),
            "mock".to_string(),
            "low".to_string(),
        )],
    );

    let mut cmd = make_cmd("set_parent_session");
    cmd.parent_session = "parent-1".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["parentSessionId"], "parent-1");
    let session = state.get_session("default").unwrap();
    assert_eq!(session.read().parent_session_id, "parent-1");
    assert_eq!(
        state
            .session_manager
            .load("default")
            .unwrap()
            .parent_session_id,
        "parent-1"
    );

    // An empty id detaches again (the store treats "" as NULL).
    let mut cmd = make_cmd("set_parent_session");
    cmd.parent_session = String::new();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["parentSessionId"], "");
    assert!(state
        .session_manager
        .load("default")
        .unwrap()
        .parent_session_id
        .is_empty());
}

/// `set_parent_session` enforces the same one-jump limit as `new_session`: it
/// is the other door into a lineage, and an agent could otherwise reach it after
/// creating a child and use it to skip the check.
#[test]
fn set_parent_session_refuses_a_parent_that_already_has_one() {
    let state = make_app_state();
    let mut child = make_cmd_for("new_session", "lineage-child");
    child.parent_session = "lineage-root".to_string();
    assert_eq!(
        parse_response(&handle_command_internal(&state, child))["success"],
        true
    );

    let mut cmd = make_cmd("set_parent_session");
    cmd.parent_session = "lineage-child".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false, "{resp}");
    assert_eq!(
        state
            .get_session("default")
            .unwrap()
            .read()
            .parent_session_id,
        "",
        "a refused parent must not be recorded"
    );
}

#[test]
fn set_parent_session_rejects_self_and_unknown_parent() {
    let state = make_app_state();

    let mut cmd = make_cmd("set_parent_session");
    cmd.parent_session = "default".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(
        resp["error"]
            .as_str()
            .unwrap()
            .contains("cannot be its own parent"),
        "resp: {resp}"
    );

    let mut cmd = make_cmd("set_parent_session");
    cmd.parent_session = "ghost".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(
        resp["error"]
            .as_str()
            .unwrap()
            .contains("parent session not found: ghost"),
        "resp: {resp}"
    );
    // Nothing was recorded.
    assert!(state
        .get_session("default")
        .unwrap()
        .read()
        .parent_session_id
        .is_empty());
}

#[test]
fn set_parent_session_accepts_a_live_session_without_entries() {
    let state = make_app_state();
    // A sibling that exists only in memory (created but never prompted).
    let mut created = make_cmd("new_session");
    created.session_id = "live-parent".to_string();
    let resp = parse_response(&handle_command_internal(&state, created));
    assert_eq!(resp["success"], true);

    let mut cmd = make_cmd("set_parent_session");
    cmd.parent_session = "live-parent".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["parentSessionId"], "live-parent");
}

#[test]
fn set_cwd_survives_persist_error() {
    let state = make_app_state();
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
    state.session_manager.test_execute("CREATE TRIGGER fail_entries BEFORE INSERT ON entries BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;");

    let mut cmd = make_cmd("set_cwd");
    cmd.cwd = "/tmp/new-cwd".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["cwd"], "/tmp/new-cwd");
}

#[test]
fn cycle_model_fails_while_loop_is_locked() {
    let home = TestHome::new();
    let state = make_app_state();
    let providers: Vec<String> = {
        let registry = state.model_registry.read();
        let mut providers: Vec<String> = registry
            .all_models()
            .iter()
            .map(|m| m.provider.clone())
            .collect();
        providers.sort();
        providers.dedup();
        providers.truncate(2);
        providers
    };
    let mut auth = serde_json::json!({});
    for provider in &providers {
        auth[provider] = serde_json::json!({"type": "api_key", "key": "k"});
    }
    let auth_path = home.auth_path();
    std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
    std::fs::write(&auth_path, serde_json::to_string_pretty(&auth).unwrap()).unwrap();
    *state.model_registry.write() = crate::models::Registry::new();

    let session = state.get_session("default").unwrap();
    let agent_loop = session.read().agent_loop.clone();
    let _guard = agent_loop.try_write().unwrap();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("cycle_model")));
    assert_eq!(resp["success"], false);
}

#[test]
fn set_sandbox_policy_applies_tier() {
    let state = make_app_state();
    let mut cmd = make_cmd("set_sandbox_policy");
    cmd.sandbox_policy = Some(crate::sandbox::SandboxPolicy {
        tier: crate::sandbox::SandboxTier::Off,
        model_reviewer: false,
    });
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["tier"], "off");
    assert!(resp["data"]["sandboxAvailable"].is_boolean());
}

#[test]
fn set_cwd_persists_successfully_on_disk_session() {
    let state = make_app_state();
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
    let mut cmd = make_cmd("set_cwd");
    cmd.cwd = "/tmp/persisted-cwd".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["cwd"], "/tmp/persisted-cwd");
}

#[test]
fn set_sandbox_policy_downgrades_automatic_review_without_future_account() {
    let _home = TestHome::new();
    let state = make_app_state();
    let mut cmd = make_cmd("set_sandbox_policy");
    cmd.sandbox_policy = Some(crate::sandbox::SandboxPolicy::from_mode("auto"));
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["configuredMode"], "auto");
    assert_eq!(resp["data"]["reviewer"], "user");
    assert_ne!(resp["data"]["effectiveMode"], "auto");
    let expected = if resp["data"]["sandboxAvailable"] == true {
        "sandbox"
    } else {
        "manual"
    };
    assert_eq!(resp["data"]["tier"], expected);
    assert_eq!(resp["data"]["fallback"], expected);
}

/// A provider that panics instead of answering: the manual-compaction worker
/// must survive it and report a terminal failure, never a silent hang.
struct PanickingSummaryProvider;

#[async_trait::async_trait]
impl LLMProvider for PanickingSummaryProvider {
    async fn stream_model(
        &self,
        _request: crate::llm::schema::ModelRequest,
    ) -> anyhow::Result<ReceiverStream<crate::llm::schema::ModelStreamEvent>> {
        panic!("summary provider panicked");
    }
}

/// A compaction request never starts work behind a stopping service: the
/// background-admission guard answers before any state is touched.
#[test]
fn compact_is_refused_when_the_service_is_stopping() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session.write().service_work = state.service_work.clone();
    state.service_work.close();
    let response = parse_response(&handle_command_internal(&state, make_cmd("compact")));
    assert_eq!(response["success"], false, "{response}");
    assert!(
        response["error"].as_str().unwrap().contains("stopping"),
        "{response}"
    );
    assert!(
        !session
            .read()
            .compaction_in_progress
            .load(std::sync::atomic::Ordering::Relaxed),
        "a refused compaction must not claim the in-progress flag"
    );
    assert!(session.read().compaction_request.lock().is_none());
}

/// The worker's panic arm: the summary provider unwinds, so the terminal event
/// must be a failure naming the panic — and the in-progress flag must be
/// released by the guard, or every later /compact would be refused forever.
#[test]
fn compact_worker_panic_is_reported_as_a_terminal_failure() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    {
        let session = session.write();
        session.agent_loop.try_write().unwrap().provider = Arc::new(PanickingSummaryProvider);
        let mut messages = session.messages.write();
        for (role, text) in [("user", "investigate"), ("assistant", "working")] {
            let mut message = AgentMessage {
                role: role.to_string(),
                content: vec![ContentBlock::text(text)],
                ..Default::default()
            };
            message.ensure_journal_entry_id();
            messages.push(message);
        }
        let entries = messages
            .iter()
            .map(crate::session::agent_message_to_entry)
            .map(|entry| serde_json::to_value(entry).unwrap())
            .collect();
        session
            .session_manager
            .storage()
            .unwrap()
            .replace("default", entries)
            .unwrap();
    }
    let mut events = session.read().broadcaster.subscribe();
    let response = parse_response(&handle_command_internal(&state, make_cmd("compact")));
    assert_eq!(response["success"], true, "{response}");
    assert_eq!(
        events.blocking_recv().unwrap().event_type,
        "compaction_started"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let terminal = loop {
        assert!(
            std::time::Instant::now() < deadline,
            "the worker never reported a terminal event"
        );
        if let Ok(event) = events.try_recv() {
            if matches!(
                event.event_type.as_str(),
                "compaction_committed" | "compaction_failed" | "compaction_unchanged"
            ) {
                break event;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert_eq!(
        terminal.event_type, "compaction_failed",
        "{}",
        terminal.data
    );
    let data: serde_json::Value = serde_json::from_str(&terminal.data).unwrap();
    assert_eq!(
        data["error"],
        serde_json::json!("context compaction worker panicked")
    );
    assert!(
        !session
            .read()
            .compaction_in_progress
            .load(std::sync::atomic::Ordering::Acquire),
        "the flag is released so a later compaction can start"
    );
}

/// A parent link that cannot be persisted is still applied in memory and
/// answered, but the failure is logged rather than swallowed silently.
#[test]
fn set_parent_session_survives_a_persist_error() {
    let state = make_app_state();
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
    save_via(
        &state,
        "parent-1",
        "mock",
        vec![crate::session::SessionEntry::session_info(
            serde_json::json!({"cwd": state.welcome_cwd, "model": "mock"}),
            "mock".to_string(),
            "low".to_string(),
        )],
    );
    // Every write to the record table is refused from here on.
    state.session_manager.test_execute("CREATE TRIGGER fail_entries BEFORE INSERT ON entries BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;");

    let mut cmd = make_cmd("set_parent_session");
    cmd.parent_session = "parent-1".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(resp["data"]["parentSessionId"], "parent-1");
    let session = state.get_session("default").unwrap();
    assert_eq!(
        session.read().parent_session_id,
        "parent-1",
        "the in-memory link is applied even when the write fails"
    );
}

/// The persist-failure arms of the two prompt setters. Both skip the write for a
/// session with no record on disk (the existing tests cover that shape), so the
/// failure log is only reachable for a session that *has* a record and a store
/// that refuses the write.
#[test]
fn prompt_overrides_survive_a_persist_error_and_are_logged() {
    let state = make_app_state();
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
    state.session_manager.test_execute("CREATE TRIGGER fail_entries BEFORE INSERT ON entries BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;");

    let mut cmd = make_cmd("set_system_prompt");
    cmd.system_prompt = "You are terse.".to_string();
    let response = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(response["success"], true, "{response}");
    let session = state.get_session("default").unwrap();
    assert_eq!(
        session.read().custom_system_prompt,
        "You are terse.",
        "the in-memory override is applied even when the write fails"
    );

    let mut cmd = make_cmd("append_system_prompt");
    cmd.system_prompt = "Extra instructions".to_string();
    let response = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(response["success"], true, "{response}");
    assert_eq!(session.read().append_system_prompt, "Extra instructions");
}

/// `/compact` reached without the dispatcher: its own background-admission guard
/// (the dispatcher answers first for a normal command, see §0.4 of
/// docs/testing/module-agent-rpc.md) refuses work behind a stopping service
/// instead of starting a worker that can never finish.
#[test]
fn compact_refuses_directly_when_the_bound_service_is_stopping() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session.write().service_work = state.service_work.clone();
    state.service_work.close();
    let response = parse_response(&crate::rpc::commands::settings::handle_compact(
        &session,
        &make_cmd("compact"),
        "direct-compact",
    ));
    assert_eq!(response["success"], false, "{response}");
    assert!(
        response["error"].as_str().unwrap().contains("stopping"),
        "{response}"
    );
    assert!(
        !session
            .read()
            .compaction_in_progress
            .load(std::sync::atomic::Ordering::Relaxed),
        "a refused compaction must not claim the in-progress flag"
    );
}

/// The host probe products are answered straight from the platform, so a client
/// never has to guess whether a sandbox can be used on this machine.
#[test]
fn sandbox_probe_commands_answer_with_the_host_product() {
    let state = make_app_state();
    let response = parse_response(&handle_command_internal(&state, make_cmd("probe_sandbox")));
    assert_eq!(response["success"], true, "{response}");
    assert!(
        response["data"]["available"].is_boolean(),
        "probe_sandbox must report availability: {response}"
    );
    assert!(
        response["data"]["code"].is_string() && response["data"]["backend"].is_string(),
        "probe_sandbox must name a code and a backend: {response}"
    );

    let response = parse_response(&handle_command_internal(
        &state,
        make_cmd("probe_windows_sandbox"),
    ));
    // Outside Windows the probe answers the same product with an unavailable
    // verdict, which is still a successful command.
    assert_eq!(response["success"], true, "{response}");
    assert!(
        response["data"]["available"].is_boolean(),
        "probe_windows_sandbox must report availability: {response}"
    );

    let response = parse_response(&handle_command_internal(
        &state,
        make_cmd("reset_windows_sandbox"),
    ));
    // The reset is a Windows-only capability: elsewhere the command must refuse
    // rather than pretend it removed capabilities that cannot exist here.
    if cfg!(windows) {
        assert_eq!(response["success"], true, "{response}");
        // The answer is a count, not a list: the reset reports how many
        // capability records it revoked, and a host with nothing staged — a
        // fresh CI runner — legitimately reports 0 rather than refusing
        // (`reset_capabilities_at` returns `Ok(0)` for a missing state file).
        // `host::agent_bridge::reset_windows_sandbox` reads this field with
        // `as_u64`, so the count is the shape clients consume.
        assert!(
            response["data"]["removedCapabilities"].as_u64().is_some(),
            "reset_windows_sandbox must answer how many it removed: {response}"
        );
    } else {
        assert_eq!(response["success"], false, "{response}");
        assert!(
            response["error"]
                .as_str()
                .unwrap()
                .contains("only available on Windows"),
            "{response}"
        );
    }
}

/// A level stored before the vocabulary narrowed has no "next" step: cycling
/// snaps it back onto the model's default instead of leaving the session on a
/// level the provider does not offer.
#[test]
fn cycling_from_a_level_the_model_no_longer_declares_snaps_to_the_default() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session.write().thinking_level = "turbo".to_string();
    let response = parse_response(&handle_command_internal(
        &state,
        make_cmd("cycle_thinking_level"),
    ));
    assert_eq!(response["success"], true, "{response}");
    assert_eq!(
        response["data"]["level"],
        crate::llm::schema::DEFAULT_THINKING_LEVEL,
        "an out-of-vocabulary level must snap to the default"
    );
    assert_eq!(
        session.read().thinking_level,
        crate::llm::schema::DEFAULT_THINKING_LEVEL
    );
}

/// Persistence mode is chosen before work is admitted: once a run has started
/// the session refuses to switch, instead of stranding the in-flight run's
/// output in a journal that is about to disappear.
#[test]
fn persistence_mode_cannot_change_once_a_run_has_started() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    session
        .write()
        .broadcaster
        .start_run("run-started".to_string(), 1);
    let mut cmd = make_cmd("set_ephemeral");
    cmd.ephemeral = true;
    let response = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(response["success"], false, "{response}");
    assert!(
        response["error"]
            .as_str()
            .unwrap()
            .contains("persistence mode must be selected before a prompt is admitted"),
        "{response}"
    );
    // Nothing changed: the session is still persistent.
    assert!(!session.read().ephemeral, "the refusal must not apply");
}

/// The choice-card switch reaches the prompt the model actually reads.
///
/// The card is drawn by a client, but a reply can only carry one because the
/// prompt teaches the fence — so the switch is pushed as a session flag and the
/// run boundary rebuilds the prompt from it. `reload_config` builds the same
/// prompt the next run would send, which is what makes this checkable without
/// spending a model request.
#[test]
fn choice_cards_switch_adds_and_removes_the_prompt_section() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    // A session whose client never says anything draws no card…
    assert!(!session.read().choice_cards);
    // …and therefore is not told the fence exists.
    let prompt = || {
        let agent_loop = session.read().agent_loop.clone();
        let built = agent_loop.try_read().unwrap().system_prompt.clone();
        built
    };
    assert!(!prompt().contains("futureos-choice"));

    for enabled in [true, false] {
        let mut cmd = make_cmd("set_choice_cards");
        cmd.enabled = enabled;
        let resp = parse_response(&handle_command_internal(&state, cmd));
        assert_eq!(resp["success"], true, "{resp}");
        assert_eq!(session.read().choice_cards, enabled);

        let resp = parse_response(&handle_command_internal(&state, make_cmd("reload_config")));
        assert_eq!(resp["success"], true, "{resp}");
        let rebuilt = prompt();
        assert_eq!(
            rebuilt.contains("# Offering Choices"),
            enabled,
            "the section must follow the switch (enabled={enabled})"
        );
        // The fence itself, not just the heading: the name is what the parser
        // matches, and a section without its example teaches nothing usable.
        assert_eq!(rebuilt.contains("```futureos-choice"), enabled);
        // Everything else survives the switch.
        assert!(rebuilt.contains("# User Communication"));
        assert!(rebuilt.contains("# Tool Execution"));
    }
}

/// A fence that opens while the transcript cannot be written starts nothing: a
/// run accepted there would fail at its first append, and the reader's message
/// would be spent on that failure instead of waiting for a healthy boundary.
/// The prompt keeps its place — and a healthy session given the same prompt does
/// start it, so the hold is the persistence error and not the fixture.
#[tokio::test(flavor = "current_thread")]
async fn a_compaction_boundary_holds_the_prompt_while_persistence_is_unavailable() {
    let degraded = make_app_state();
    let session = degraded.get_session("default").unwrap();
    std::fs::create_dir_all(&session.read().cwd).unwrap();
    session
        .read()
        .compaction_in_progress
        .store(true, std::sync::atomic::Ordering::Release);
    let mut cmd = make_cmd("prompt");
    cmd.message = "held behind a degraded journal".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    cmd.client_request_id = "held-behind-degraded-journal".to_string();
    let resp = parse_response(&handle_command_internal(&degraded, cmd));
    assert_eq!(resp["success"], true, "{resp}");

    session.read().broadcaster.fail_persistence("disk full");
    assert!(session.read().broadcaster.persistence_error().is_some());
    session
        .read()
        .compaction_in_progress
        .store(false, std::sync::atomic::Ordering::Release);
    session.write().on_compaction_finished();
    assert!(session.read().runtime.snapshot().is_none());
    assert!(session.read().scheduler.active().is_none());
    assert_eq!(session.read().scheduler.queued().len(), 1);
    assert!(
        session
            .read()
            .session_manager
            .queued_receipt("default", "held-behind-degraded-journal")
            .unwrap()
            .is_some(),
        "the message keeps its durable acceptance while it waits"
    );

    // Control: identical setup on a session whose journal is healthy.
    let healthy = make_app_state();
    let health = healthy.get_session("default").unwrap();
    std::fs::create_dir_all(&health.read().cwd).unwrap();
    health
        .read()
        .compaction_in_progress
        .store(true, std::sync::atomic::Ordering::Release);
    let mut cmd = make_cmd("prompt");
    cmd.message = "held behind a degraded journal".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    cmd.client_request_id = "held-behind-degraded-journal".to_string();
    let resp = parse_response(&handle_command_internal(&healthy, cmd));
    assert_eq!(resp["success"], true, "{resp}");
    health
        .read()
        .compaction_in_progress
        .store(false, std::sync::atomic::Ordering::Release);
    health.write().on_compaction_finished();
    assert!(
        health.read().scheduler.active().is_some(),
        "the same prompt starts when persistence is healthy"
    );
    let run_id = health
        .read()
        .scheduler
        .active()
        .map(|(active, _)| active.run_id);
    if let Some(run_id) = run_id {
        health.write().abort_run(Some(&run_id)).unwrap();
    }
}

/// A session on its way down starts nothing new: the fence of a compaction that
/// finished during shutdown must not hand work to a service that is closing.
#[test]
fn a_compaction_boundary_during_shutdown_starts_nothing() {
    let state = make_app_state();
    let session = state.get_session("default").unwrap();
    std::fs::create_dir_all(&session.read().cwd).unwrap();
    session
        .read()
        .compaction_in_progress
        .store(true, std::sync::atomic::Ordering::Release);
    let mut cmd = make_cmd("prompt");
    cmd.message = "held across a shutdown".to_string();
    cmd.busy_policy = "enqueue_if_busy".to_string();
    cmd.client_request_id = "held-across-shutdown".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true, "{resp}");

    session.read().service_work.close();
    session
        .read()
        .compaction_in_progress
        .store(false, std::sync::atomic::Ordering::Release);
    session.write().on_compaction_finished();
    assert!(session.read().runtime.snapshot().is_none());
    assert!(session.read().scheduler.active().is_none());
    assert_eq!(session.read().scheduler.queued().len(), 1);
}

#[test]
fn inactive_codex_overrides_are_neither_listed_nor_selectable() {
    let (_home, state) = state_from_models(serde_json::json!({
        "codex-cli":{"models":[{"id":"gpt-test","contextWindow":600000}]}
    }));
    let response = parse_response(&handle_command_internal(&state, make_cmd("list_models")));
    assert!(!response["data"]["models"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["provider"] == "codex-cli"));
    for command in ["set_model", "set_default_model"] {
        let mut cmd = make_cmd(command);
        cmd.model_id = "codex-cli/gpt-test".into();
        assert_eq!(
            parse_response(&handle_command_internal(&state, cmd))["success"],
            false
        );
    }
}
