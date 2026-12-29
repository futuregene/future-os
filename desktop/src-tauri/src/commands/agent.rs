//! Agent model listing and prompting Tauri commands.

use crate::agent_bridge;

#[tauri::command]
pub async fn get_agent_status<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> crate::agent_supervisor::AgentStatus {
    crate::agent_supervisor::agent_status_with_recovery(app).await
}

#[tauri::command]
pub async fn list_agent_models() -> Result<Vec<agent_bridge::AgentModelOption>, crate::AppError> {
    agent_bridge::list_agent_models().await
}

/// Explicitly fetch the Future provider's models in the agent (warming its
/// cache + rebuilding its registry). The scheduler and this manual/onboarding
/// command share the same single-flight execution path.
#[tauri::command]
pub async fn sync_future_models() -> Result<agent_bridge::SyncFutureModelsResult, crate::AppError> {
    crate::scheduler::refresh_future_models_now().await
}

/// Ask the agent to refresh the Future catalogue **in the background**: the call
/// returns once the fetch is scheduled, and the refreshed list arrives later as
/// the agent's `provider-config-changed` event. The model pickers call this when
/// they open, so opening one never waits on the platform.
#[tauri::command]
pub async fn request_future_models_refresh(
) -> Result<agent_bridge::RequestFutureModelsRefreshResult, crate::AppError> {
    agent_bridge::request_future_models_refresh().await
}

/// Persist the onboarding model-picker's choice as the agent's global default
/// model (settings.json `defaultModel`). Sessionless.
#[tauri::command]
pub async fn set_default_model(model_id: String) -> Result<(), crate::AppError> {
    agent_bridge::set_default_model(model_id).await
}

#[tauri::command]
pub async fn probe_sandbox() -> Result<agent_bridge::SandboxProbeResult, crate::AppError> {
    agent_bridge::probe_sandbox().await
}

#[tauri::command]
pub async fn probe_windows_sandbox(
) -> Result<agent_bridge::WindowsSandboxProbeResult, crate::AppError> {
    agent_bridge::probe_windows_sandbox().await
}

#[tauri::command]
pub async fn get_computer_use_setting() -> Result<serde_json::Value, crate::AppError> {
    agent_bridge::get_computer_use_setting().await
}

#[tauri::command]
pub async fn get_computer_use_status() -> Result<serde_json::Value, crate::AppError> {
    agent_bridge::get_computer_use_status().await
}

#[tauri::command]
pub async fn set_computer_use_enabled(enabled: bool) -> Result<serde_json::Value, crate::AppError> {
    agent_bridge::set_computer_use_enabled(enabled).await
}

#[tauri::command]
pub async fn request_computer_use_permissions() -> Result<serde_json::Value, crate::AppError> {
    agent_bridge::request_computer_use_permissions().await
}

#[tauri::command]
pub async fn open_computer_use_settings(
    pane: String,
) -> Result<serde_json::Value, crate::AppError> {
    agent_bridge::open_computer_use_settings(pane).await
}

#[tauri::command]
pub async fn reset_windows_sandbox() -> Result<usize, crate::AppError> {
    agent_bridge::reset_windows_sandbox().await
}

#[tauri::command]
pub async fn agent_prompt<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    request: agent_bridge::AgentPromptRequest,
    on_accepted: Option<tauri::ipc::JavaScriptChannelId>,
) -> Result<agent_bridge::AgentPromptResponse, crate::AppError> {
    forward_prompt_acceptance(request, on_accepted.map(|id| id.channel_on(webview))).await
}

pub(crate) async fn forward_prompt_acceptance(
    request: agent_bridge::AgentPromptRequest,
    on_accepted: Option<tauri::ipc::Channel<()>>,
) -> Result<agent_bridge::AgentPromptResponse, crate::AppError> {
    let Some(channel) = on_accepted else {
        return agent_bridge::agent_prompt_with_model_context(request).await;
    };
    let (accepted_tx, mut accepted_rx) = tokio::sync::oneshot::channel();
    let prompt = agent_bridge::agent_prompt_with_acceptance(request, Some(accepted_tx));
    tokio::pin!(prompt);
    tokio::select! {
        biased;
        accepted = &mut accepted_rx => {
            if accepted.is_ok() {
                let _ = channel.send(());
            }
            prompt.await
        }
        result = &mut prompt => {
            // A very short run can finish in the same poll that sends its ACK.
            if accepted_rx.try_recv().is_ok() {
                let _ = channel.send(());
            }
            result
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::await_holding_lock)]
    use super::*;
    use crate::commands::agent_mock::{mock_agent_lock, script_mock_agent, MockScript};
    use std::collections::HashMap;

    /// A counting acceptance channel, shared by the two prompt tests below.
    ///
    /// The closure body is the thing that must be *covered*, and only a test whose
    /// agent actually acknowledges calls it: the sibling error test deliberately
    /// never acknowledges. Sharing one constructor means the body exists once and
    /// the accepted test covers it, instead of leaving a second, permanently dead
    /// copy in the error test (that copy read `DA:0` for ten segments).
    fn counting_channel(
        counter: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> tauri::ipc::Channel<()> {
        tauri::ipc::Channel::new(move |_| {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        })
    }

    /// The Fusion pair: one investigation's answer, and its settings. The run
    /// is the address (an unknown one is refused before any RPC), and the
    /// scripted Agent reply is what proves which command the wrapper sent —
    /// including the refusal arm, which only a scripted rejection reaches.
    #[tokio::test]
    async fn the_fusion_commands_forward_the_run_and_the_settings_patch() {
        let _lock = mock_agent_lock();
        let _home = crate::auth_store::test_support::HomeGuard::new("cmd_fusion");
        crate::store::initialize_app_store().expect("init store");
        crate::commands::agent_mock::ensure_mock_agent();

        let thread = crate::store::create_thread(crate::store::CreateThreadInput {
            mode: "chat".into(),
            title: Some("Fusion".into()),
            workspace_id: None,
            workspace_path: None,
            workspace_name: None,
            agent_session_id: Some("fusion-session".into()),
        })
        .expect("create thread");
        crate::store::create_run(crate::store::CreateRunInput {
            id: Some("run_fusion".into()),
            thread_id: thread.id.clone(),
            trigger_message_id: None,
            model_provider: None,
            model_id: None,
        })
        .expect("create run");

        script_mock_agent(MockScript {
            data: HashMap::from([
                (
                    "get_fusion".into(),
                    serde_json::json!({ "answer": "scripted panel", "nextOffset": 3 }).to_string(),
                ),
                (
                    "get_fusion_settings".into(),
                    serde_json::json!({ "enabled": false, "model": "future/gpt-5" }).to_string(),
                ),
                (
                    "update_fusion_settings".into(),
                    serde_json::json!({ "enabled": true, "model": "future/gpt-5" }).to_string(),
                ),
            ]),
            ..Default::default()
        });

        let answer = get_fusion(
            "run_fusion".into(),
            "call-1".into(),
            Some("step-1".into()),
            Some(2),
        )
        .await
        .expect("fusion answer");
        assert_eq!(answer["answer"], serde_json::json!("scripted panel"));

        // The run is the address: without one there is nothing to consult.
        let orphan = get_fusion("run_absent".into(), "call-1".into(), None, None)
            .await
            .expect_err("an unknown run cannot be consulted");
        assert!(
            orphan.to_string().contains("Parent run not found"),
            "{orphan}"
        );

        let settings = get_fusion_settings().await.expect("fusion settings");
        assert_eq!(settings["enabled"], serde_json::json!(false));
        let updated = update_fusion_settings(serde_json::json!({ "enabled": true }))
            .await
            .expect("update fusion settings");
        assert_eq!(updated["enabled"], serde_json::json!(true));

        // A rejection is carried, not swallowed: the message is the Agent's own.
        script_mock_agent(MockScript {
            errors: HashMap::from([(
                "update_fusion_settings".to_string(),
                "mock fusion refusal".to_string(),
            )]),
            ..Default::default()
        });
        let refused = update_fusion_settings(serde_json::json!({ "enabled": true }))
            .await
            .expect_err("scripted refusal");
        assert!(
            refused.to_string().contains("mock fusion refusal"),
            "{refused}"
        );
        script_mock_agent(MockScript::default());
    }

    #[test]
    fn async_command_wrappers_reject_malformed_bodies() {
        // No-argument probe/reset commands legitimately accept an empty body.
        crate::commands::ipc_harness::assert_all_reject_bad_body(
            tauri::generate_handler![set_default_model, agent_prompt],
            &["set_default_model", "agent_prompt"],
        );
        // Feed the request argument a scalar so its `CommandArg` conversion
        // reaches the wrapper's error arm.
        // `get_fusion`'s last argument is `Option<i64>`, so the body below
        // satisfies the first three and hands `offset` a wrong type.
        crate::commands::ipc_harness::assert_all_reject_bodies(
            tauri::generate_handler![get_fusion],
            &[(
                "get_fusion",
                serde_json::json!({ "runId": "r", "toolCallId": "c", "stepId": null, "offset": "x" }),
            )],
        );
        crate::commands::ipc_harness::assert_all_reject_bodies(
            tauri::generate_handler![agent_prompt],
            &[("agent_prompt", serde_json::json!({ "request": 123 }))],
        );
        // `agent_prompt`'s last argument is the optional acceptance channel.
        // Failing *that* one (with a fully valid `request`) is what reaches the
        // error arm the macro attributes to the attribute line; a scalar
        // `request` fails one argument earlier.
        crate::commands::ipc_harness::assert_all_reject_bodies(
            tauri::generate_handler![agent_prompt],
            &[(
                "agent_prompt",
                serde_json::json!({
                    "request": {
                        "message": "hi",
                        "attachments": null,
                        "threadId": "t",
                        "sessionId": null,
                        "runId": null,
                        "modelId": null,
                        "thinkingLevel": null,
                    },
                    "onAccepted": 123
                }),
            )],
        );
    }

    #[tokio::test]
    async fn list_agent_models_parses_the_agent_response() {
        let _lock = mock_agent_lock();
        crate::commands::agent_mock::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([("list_models".to_string(), "{\"models\":[]}".to_string())]),
            ..Default::default()
        });
        let models = list_agent_models().await.expect("models");
        assert!(models.is_empty());
        script_mock_agent(MockScript::default());
    }

    /// The `get_agent_status` wrapper must forward the agent's own phase (and
    /// not invent a recovery for a healthy agent).
    #[tokio::test]
    async fn get_agent_status_forwards_the_agents_phase() {
        let _lock = mock_agent_lock();
        crate::commands::agent_mock::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "get_agent_readiness".to_string(),
                serde_json::json!({
                    "version": crate::build_info::VERSION,
                    "agentInstanceId": "matching-agent",
                    "protocolVersion": future_rpc::connection::AGENT_PROTOCOL_VERSION,
                    "dataRootId": "0".repeat(64),
                    "storageSchemaVersion": future_rpc::connection::AGENT_STORAGE_SCHEMA_VERSION,
                })
                .to_string(),
            )]),
            ..Default::default()
        });
        let app = tauri::test::mock_app();
        let status = get_agent_status(app.handle().clone()).await;
        assert_eq!(
            status.phase, "ready",
            "a healthy agent must be reported as ready, not as recovering"
        );
        script_mock_agent(MockScript::default());
    }

    /// With an acceptance channel supplied, the prompt's result still reaches
    /// the caller: the select must fall through to the prompt branch (and must
    /// not push an acceptance the agent never sent).
    #[tokio::test]
    async fn a_prompt_with_an_acceptance_channel_forwards_the_result() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let _lock = mock_agent_lock();
        let _home = crate::auth_store::test_support::HomeGuard::new("cmd-agent-accept");
        crate::store::initialize_app_store().expect("init store");
        crate::commands::agent_mock::ensure_mock_agent();

        let accepted = Arc::new(AtomicUsize::new(0));
        let channel = counting_channel(Arc::clone(&accepted));
        let error = forward_prompt_acceptance(
            agent_bridge::AgentPromptRequest {
                message: "hi".to_string(),
                model_context: String::new(),
                attachments: None,
                thread_id: "ghost".to_string(),
                session_id: None,
                run_id: None,
                model_id: None,
                thinking_level: None,
                busy_policy: String::new(),
                choice: None,
                computer_use_enabled: None,
                multi_agent_enabled: None,
            },
            Some(channel),
        )
        .await
        .expect_err("a prompt for a missing thread must still propagate its error");
        assert!(!error.to_string().is_empty());
        assert_eq!(
            accepted.load(Ordering::SeqCst),
            0,
            "an agent that never acknowledged must not produce an acceptance"
        );
    }

    #[tokio::test]
    async fn agent_status_requires_the_running_agent_version_to_match() {
        let _lock = mock_agent_lock();
        crate::commands::agent_mock::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "get_agent_readiness".to_string(),
                serde_json::json!({
                    "version": crate::build_info::VERSION,
                    "agentInstanceId": "matching-agent",
                    "protocolVersion": future_rpc::connection::AGENT_PROTOCOL_VERSION,
                    "dataRootId": "0".repeat(64),
                    "storageSchemaVersion": future_rpc::connection::AGENT_STORAGE_SCHEMA_VERSION,
                })
                .to_string(),
            )]),
            ..Default::default()
        });
        assert_eq!(crate::agent_supervisor::agent_status().await.phase, "ready");

        script_mock_agent(MockScript {
            data: HashMap::from([(
                "get_agent_readiness".to_string(),
                r#"{"version":"older","agentInstanceId":"old-agent"}"#.to_string(),
            )]),
            ..Default::default()
        });
        assert_eq!(
            crate::agent_supervisor::agent_status().await.phase,
            "incompatible"
        );
        script_mock_agent(MockScript {
            errors: HashMap::from([(
                "get_agent_readiness".to_string(),
                "unknown command: get_agent_readiness".to_string(),
            )]),
            ..Default::default()
        });
        assert_eq!(
            crate::agent_supervisor::agent_status().await.phase,
            "incompatible"
        );
        script_mock_agent(MockScript::default());
    }

    #[tokio::test]
    async fn set_default_model_succeeds() {
        let _lock = mock_agent_lock();
        crate::commands::agent_mock::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([("set_default_model".to_string(), "{}".to_string())]),
            ..Default::default()
        });
        set_default_model("future/deepseek".into())
            .await
            .expect("set");
        script_mock_agent(MockScript::default());
    }

    #[tokio::test]
    async fn sandbox_maintenance_commands_parse_agent_results() {
        let _lock = mock_agent_lock();
        crate::commands::agent_mock::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([
                (
                    "probe_sandbox".to_string(),
                    r#"{"available":true,"code":"available","backend":"linux_bubblewrap","path":"/usr/bin/bwrap","version":"0.11.1","capabilities":{}}"#.to_string(),
                ),
                (
                    "probe_windows_sandbox".to_string(),
                    r#"{"available":true,"code":"available"}"#.to_string(),
                ),
                (
                    "reset_windows_sandbox".to_string(),
                    r#"{"removedCapabilities":3}"#.to_string(),
                ),
            ]),
            ..Default::default()
        });
        let product_probe = probe_sandbox().await.expect("product probe");
        assert!(product_probe.available);
        assert_eq!(product_probe.backend, "linux_bubblewrap");
        let probe = probe_windows_sandbox().await.expect("probe");
        assert!(probe.available);
        assert_eq!(probe.code, "available");
        assert_eq!(reset_windows_sandbox().await.expect("reset"), 3);
        script_mock_agent(MockScript::default());
    }

    #[tokio::test]
    async fn request_future_models_refresh_parses_the_agent_result() {
        let _lock = mock_agent_lock();
        crate::commands::agent_mock::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "request_future_models_refresh".to_string(),
                "{\"requested\":true}".to_string(),
            )]),
            ..Default::default()
        });
        let result = request_future_models_refresh().await.expect("request");
        assert!(result.requested);
        script_mock_agent(MockScript::default());
    }

    #[tokio::test]
    async fn sync_future_models_parses_the_agent_result() {
        let _lock = mock_agent_lock();
        crate::commands::agent_mock::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "sync_future_models".to_string(),
                "{\"synced\":true,\"modelCount\":3}".to_string(),
            )]),
            ..Default::default()
        });
        let result = sync_future_models().await.expect("sync");
        assert!(result.synced);
        assert_eq!(result.model_count, 3);
        assert_eq!(result.revision, 0);
        script_mock_agent(MockScript::default());
    }

    /// The `agent_prompt` IPC wrapper itself — the body no test ever called.
    ///
    /// In production it is reached only through `tauri::generate_handler!`, so
    /// the wrapper's body (and the `channel_on(webview)` seam) had never
    /// executed. This calls it the way the generated command does: a real
    /// `Webview` handle, no acceptance channel, and a conversation the store does
    /// not know — so the body runs and the handler's error is forwarded verbatim.
    #[tokio::test]
    async fn the_agent_prompt_wrapper_forwards_through_a_real_webview() {
        let _lock = mock_agent_lock();
        let _home = crate::auth_store::test_support::HomeGuard::new("cmd-agent-wrapper");
        crate::store::initialize_app_store().expect("init store");
        crate::commands::agent_mock::ensure_mock_agent();

        let app = tauri::test::mock_app();
        let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("webview");
        let webview: tauri::Webview<tauri::test::MockRuntime> = window.as_ref().clone();

        let error = agent_prompt(
            webview,
            agent_bridge::AgentPromptRequest {
                message: "hello".to_string(),
                model_context: String::new(),
                attachments: None,
                thread_id: "ghost".to_string(),
                session_id: None,
                run_id: None,
                model_id: None,
                thinking_level: None,
                busy_policy: String::new(),
                choice: None,
                computer_use_enabled: None,
                multi_agent_enabled: None,
            },
            None,
        )
        .await
        .expect_err("a prompt for an unknown conversation must fail");
        assert!(
            !error.to_string().is_empty(),
            "the wrapper must forward the handler's own message"
        );
    }

    /// A prompt the agent *accepts* must reach the acceptance channel — the
    /// whole reason `forward_prompt_acceptance` has a `select!`.
    ///
    /// The sibling test above drives the error path, where no acknowledgement is
    /// ever sent and the channel must stay silent. This one drives the success
    /// path: the agent acknowledges, so the `accepted` branch of the select must
    /// fire and push exactly one message before the run's own result is returned.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_accepted_prompt_notifies_the_channel_once_and_returns_the_run() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let _lock = mock_agent_lock();
        let _home = crate::auth_store::test_support::HomeGuard::new("cmd-agent-accept-ok");
        crate::store::initialize_app_store().expect("init store");
        let mock = crate::commands::agent_mock::ensure_mock_agent();

        // A real conversation: a workspace thread with no agent session yet, so
        // the prompt has to create one before the agent can accept it.
        let workspace_dir =
            std::env::temp_dir().join(format!("futureos-agent-accept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&workspace_dir);
        std::fs::create_dir_all(&workspace_dir).expect("workspace dir");
        let workspace = crate::store::create_workspace(crate::store::CreateWorkspaceInput {
            name: Some("Accept".into()),
            path: workspace_dir.display().to_string(),
            description: None,
            create_directory: Some(true),
        })
        .expect("workspace");
        let thread = crate::store::create_thread(crate::store::CreateThreadInput {
            mode: "workspace".into(),
            title: Some("Accept".into()),
            workspace_id: Some(workspace.id.clone()),
            workspace_path: None,
            workspace_name: None,
            agent_session_id: None,
        })
        .expect("thread");
        let run = crate::store::create_run(crate::store::CreateRunInput {
            id: Some("run_accept_ok".into()),
            thread_id: thread.id.clone(),
            trigger_message_id: None,
            model_provider: None,
            model_id: None,
        })
        .expect("run");

        mock.script(
            "new_session",
            true,
            serde_json::json!({ "sessionId": "sess-accept-ok" }),
            "",
        );
        // Let the run finish, so the select's *second* branch also has something
        // to return and the test cannot pass by hanging.
        mock.complete_next_run_stream();

        let accepted = Arc::new(AtomicUsize::new(0));
        let channel = counting_channel(Arc::clone(&accepted));

        let result = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            forward_prompt_acceptance(
                agent_bridge::AgentPromptRequest {
                    message: "hello from the acceptance test".to_string(),
                    model_context: String::new(),
                    attachments: None,
                    thread_id: thread.id.clone(),
                    session_id: None,
                    run_id: Some(run.id.clone()),
                    model_id: None,
                    thinking_level: None,
                    busy_policy: String::new(),
                    choice: None,
                    computer_use_enabled: None,
                    multi_agent_enabled: None,
                },
                Some(channel),
            ),
        )
        .await
        .expect("the prompt must settle rather than hang");

        assert_eq!(
            accepted.load(Ordering::SeqCst),
            1,
            "the agent's acknowledgement must be pushed to the channel exactly \
             once: {result:?}"
        );
        // The run must also have *completed*: that is what proves the one-shot
        // `complete_next_run_stream` was consumed by this test's stream rather
        // than left armed for a later test to trip over (it lives on the
        // process-global mock, and a leaked flag is what makes a sibling test
        // that expects a still-pending stream fail).
        let response = result.expect("the prompt must return its response");
        assert!(
            response.complete,
            "the scripted stream must have finished the run: {response:?}"
        );
        script_mock_agent(MockScript::default());
        mock.clear_scripts();
    }

    #[tokio::test]
    async fn agent_prompt_wrapper_delegates_and_propagates_errors() {
        let _lock = mock_agent_lock();
        let _home = crate::auth_store::test_support::HomeGuard::new("cmd-agent-prompt");
        crate::store::initialize_app_store().expect("init store");
        crate::commands::agent_mock::ensure_mock_agent();
        // A thread the store has never seen fails before any prompt work — the
        // wrapper's job is just to forward the error (and the message).
        let error = forward_prompt_acceptance(
            agent_bridge::AgentPromptRequest {
                message: "hi".to_string(),
                model_context: String::new(),
                attachments: None,
                thread_id: "ghost".to_string(),
                session_id: None,
                run_id: None,
                model_id: None,
                thinking_level: None,
                busy_policy: String::new(),
                choice: None,
                computer_use_enabled: None,
                multi_agent_enabled: None,
            },
            None,
        )
        .await
        .expect_err("prompt should fail for a missing thread");
        assert!(!error.to_string().is_empty());
    }
}

#[tauri::command]
pub async fn get_fusion(
    run_id: String,
    tool_call_id: String,
    step_id: Option<String>,
    offset: Option<i64>,
) -> Result<serde_json::Value, crate::AppError> {
    future_host::fusion::query_for_run(run_id, tool_call_id, step_id, offset).await
}

#[tauri::command]
pub async fn council_request(
    input: serde_json::Value,
) -> Result<serde_json::Value, crate::AppError> {
    future_host::council::local(input).await
}

#[tauri::command]
pub async fn get_fusion_settings() -> Result<serde_json::Value, crate::AppError> {
    future_host::fusion::settings().await
}

#[tauri::command]
pub async fn session_multi_agent(
    session_id: String,
    enabled: Option<bool>,
) -> Result<serde_json::Value, crate::AppError> {
    future_host::multi_agent::session_mode(&session_id, enabled).await
}

#[tauri::command]
pub async fn get_session_computer_use(
    session_id: String,
) -> Result<serde_json::Value, crate::AppError> {
    future_host::computer_use::get_session_state(&session_id).await
}

#[tauri::command]
pub async fn set_session_computer_use(
    session_id: String,
    enabled: bool,
) -> Result<serde_json::Value, crate::AppError> {
    future_host::computer_use::set_session_enabled(&session_id, enabled).await
}

#[tauri::command]
pub async fn update_fusion_settings(
    input: serde_json::Value,
) -> Result<serde_json::Value, crate::AppError> {
    future_host::fusion::update_settings(input).await
}
