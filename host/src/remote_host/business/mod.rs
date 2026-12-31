//! Desktop business adapter. No socket, subscription or Tauri AppHandle enters this API.
use future_remote_protocol::IncomingCmd;
use future_remote_server::services::ReplySink;
use serde_json::{json, Value};

mod apps;
mod catalog;
mod compaction;
mod git;
mod history;
mod prompt;
mod providers;
mod settings;
mod tasks;
mod terminal;
mod transfers;
mod wire_limits;
pub(crate) use history::read_exchange_page;
pub(crate) use prompt::*;
pub(crate) use wire_limits::*;

/// Test-only: make a whole-run replay start at the run's beginning again.
///
/// The assertions that a first paint is bounded are written against the
/// shipping boundary; this is the switch that has to make them fail, so the
/// reverse direction of the proof is a test rather than a paragraph. It lives
/// here rather than in `history` because the bridge harness that drives the
/// handler for real is `crate::remote`, not the module itself.
#[cfg(test)]
pub(crate) static FORCE_FULL_REPLAY_START: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// The module that owns an incoming command.
///
/// Routing is a pure step, separate from executing the handler, so the phone's
/// command set can be checked without a store, an Agent or a bridge. The two
/// halves of a command live in different files — the handler match in its own
/// module and this table — and a command routed nowhere is answered
/// "Unsupported command": the client cannot tell that apart from an older
/// desktop, so the feature disappears from the phone while the handler and its
/// unit tests stay green (`set_task_dep`/`remove_task_dep` were exactly that:
/// implemented, tested through `tasks::execute`, advertised as `task_deps_v1`,
/// and unreachable over the wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    Catalog,
    History,
    Transfers,
    Prompt,
    Compaction,
    Settings,
    Tasks,
    Providers,
    Terminal,
    Git,
    Apps,
}

/// `None` means no handler owns the command: the bridge answers it with the
/// catch-all "Unsupported command" error.
pub(crate) fn route(cmd_type: &str) -> Option<Route> {
    Some(match cmd_type {
        "list_sessions" | "list_workspaces" => Route::Catalog,
        "get_fusion" | "get_messages" | "get_session_entries" | "get_session_entries_folded" | "get_session_exchange_entries" | "get_events_since" | "get_tool_call_args" | "get_reasoning" | "get_event_content_range" => {
            Route::History
        }
        "upload_init" | "upload_complete" | "upload_cancel" | "list_session_files"
        | "download_prepare" | "download_cancel" => Route::Transfers,
        "prompt" | "get_prompt_receipt" | "get_queue" | "cancel_queued_run" | "release_queued_run"
        | "edit_queued_run" | "abort" | "continue_run" | "approval_decision" => Route::Prompt,
        "compact_context" => Route::Compaction,
        "council_request"
        | "get_fusion_settings"
        | "update_fusion_settings"
        | "get_session_multi_agent"
        | "set_session_multi_agent"
        | "get_session_computer_use"
        | "set_session_computer_use"
        | "get_computer_use_status"
        | "set_computer_use_enabled"
        | "request_computer_use_permissions"
        | "open_computer_use_settings"
        | "get_desktop_settings"
        | "update_desktop_settings"
        | "list_settings_models"
        | "list_available_skills"
        | "install_skill"
        | "uninstall_skill"
        | "suggest_skill"
        | "skill_reco_today"
        | "record_skill_reco"
        | "get_state"
        | "list_models"
        | "get_available_models"
        | "list_skills"
        | "set_model"
        | "set_thinking_level"
        | "get_settings"
        | "set_approval_tier" => Route::Settings,
        "generate_session_title"
        | "set_session_name"
        | "set_session_pinned"
        | "dismiss_choice"
        | "delete_session"
        | "archive_session"
        | "restore_session"
        | "fork_session"
        | "create_workspace"
        | "set_workspace_pinned"
        | "rename_workspace"
        | "delete_workspace"
        | "archive_workspace"
        | "restore_workspace" => Route::Catalog,
        "list_tasks"
        | "get_task"
        | "create_task"
        | "update_task"
        | "delete_task"
        | "set_task_enabled"
        | "run_task"
        | "list_task_runs"
        | "list_task_deps"
        | "set_task_dep"
        | "remove_task_dep"
        // The three `*_task_dep*` names above are **transitional**: the feature
        // was removed and the handler answers an empty read / an explicit
        // refusal, so a phone of an older build does not see the screen it has
        // break (see `tasks.rs`). The route stays until no shipped client asks.
        | "list_task_revisions"
        | "apply_task_revision" => Route::Tasks,
        "list_providers"
        | "update_builtin_provider"
        | "upsert_custom_provider"
        | "delete_custom_provider"
        | "codex_adapter"
        | "opencode_adapter"
        | "agy_adapter"
        | "probe_thinking_level" => Route::Providers,
        // The embedded terminal, driven by a paired desktop. Deliberately not in
        // `needs_content_capability`: a shell is not conversation content, and
        // the preflight would make every keystroke wait on the Agent twice.
        "terminal_list"
        | "terminal_create"
        | "terminal_update"
        | "terminal_delete"
        | "terminal_read"
        | "terminal_write" => Route::Terminal,
        // Read-only Git history for the phone's tunnel-graph sheet. The sheet is
        // offered only when the desktop says the workspace is a repository, which
        // `list_git_commits` itself answers (`isRepo`) — one read instead of a
        // probe command that exists only to gate another one.
        "probe_git_repo" | "list_git_commits" | "get_git_commit" => Route::Git,
        // Apps: the catalogue, one app's self-contained remote bundle, the
        // proxy for its loopback API calls, live diagnostics and card widget
        // summaries.
        "list_apps" | "open_app" | "renew_app_token" | "app_http" | "app_status"
        | "update_app_meta" | "prepare_app_modify" | "set_app_pinned" | "move_app"
        | "delete_app" | "app_manifest" | "app_resource" | "app_bridge"
        | "app_widget_summaries" => Route::Apps,
        _ => return None,
    })
}

/// Legacy peers may keep using legacy conversations. Creation and content
/// operations need the format contract; stop/approval/delete remain available.
fn needs_content_capability(cmd: &str) -> bool {
    matches!(
        cmd,
        "get_fusion"
            | "get_messages"
            | "get_session_entries"
            | "get_session_entries_folded"
            | "get_session_exchange_entries"
            | "get_events_since"
            | "get_tool_call_args"
            | "get_reasoning"
            | "get_event_content_range"
            | "prompt"
            | "continue_run"
            | "fork_session"
            | "compact_context"
    )
}

fn unsupported_format(cmd: &str, info: &Value) -> Result<bool, &'static str> {
    let exists = info["exists"]
        .as_bool()
        .ok_or("invalid session format preflight")?;
    let format = if !exists && cmd == "prompt" {
        info["new_session_format"].as_i64()
    } else {
        info["format"].as_i64()
    }
    .ok_or("invalid session format preflight")?;
    Ok(format != 1)
}

pub(crate) async fn execute(cmd: IncomingCmd, sink: &dyn ReplySink) {
    let Some(route) = route(&cmd.cmd_type) else {
        reply(
            sink,
            false,
            Value::Null,
            Some(&format!("Unsupported command: {}", cmd.cmd_type)),
        )
        .await;
        return;
    };
    if needs_content_capability(&cmd.cmd_type)
        && future_remote_server::content_capability::declared() == Some(false)
    {
        // The preflight future is as large as a route handler; box it too so it
        // does not inflate `execute`'s own future.
        let result = Box::pin(crate::agent_bridge::get_session_storage_format(
            cmd.session_id.clone(),
        ))
        .await
        .map_err(|error| error.to_string())
        .and_then(|info| unsupported_format(&cmd.cmd_type, &info).map_err(str::to_owned));
        match result {
            Ok(false) => {}
            Ok(true) => {
                reply(
                    sink,
                    false,
                    Value::Null,
                    Some(future_remote_server::content_capability::UPGRADE_REQUIRED),
                )
                .await;
                return;
            }
            Err(error) => {
                reply(sink, false, Value::Null, Some(&error)).await;
                return;
            }
        }
    }
    // Box every handler future: left inline, all eleven are embedded in
    // `execute`'s state machine (~38 KB), and debug-build moves of that state
    // alone overflow a Windows test thread's stack (`0xc00000fd`).
    match route {
        Route::Catalog => Box::pin(catalog::execute(&cmd, sink)).await,
        Route::History => Box::pin(history::execute(&cmd, sink)).await,
        Route::Transfers => Box::pin(transfers::execute(&cmd, sink)).await,
        Route::Prompt => Box::pin(prompt::execute(&cmd, sink)).await,
        Route::Compaction => Box::pin(compaction::execute(&cmd, sink)).await,
        Route::Settings => Box::pin(settings::execute(&cmd, sink)).await,
        Route::Tasks => Box::pin(tasks::execute(&cmd, sink)).await,
        Route::Providers => Box::pin(providers::execute(&cmd, sink)).await,
        Route::Terminal => Box::pin(terminal::execute(&cmd, sink)).await,
        Route::Git => Box::pin(git::execute(&cmd, sink)).await,
        Route::Apps => Box::pin(apps::execute(&cmd, sink)).await,
    }
}

/// An unknown session has no settings snapshot. This fallback is only for
/// state reads; missing historical content must remain an explicit error.
pub(super) fn missing_session(error: &crate::Error) -> bool {
    error.to_string().contains("session not found")
}

pub(super) async fn reply(sink: &dyn ReplySink, success: bool, data: Value, error: Option<&str>) {
    sink.send(success, data, error.map(str::to_owned)).await;
}
pub(super) async fn reply_unit(sink: &dyn ReplySink, result: Result<(), crate::Error>) {
    match result {
        Ok(()) => reply(sink, true, json!({}), None).await,
        Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
    }
}

#[cfg(test)]
mod tests {
    // The mock agent is process-global: the tests that script it hold its lock
    // across the awaits that consume the script, exactly as the bridge tests do.
    #![allow(clippy::await_holding_lock)]
    use super::*;
    use crate::remote::test_support::{HomeGuard, RecordingSink};

    #[test]
    fn old_peers_keep_legacy_access_but_cannot_create_or_open_an_unsupported_format() {
        assert!(!unsupported_format(
            "get_session_entries",
            &json!({"exists":true,"format":1,"new_session_format":2})
        )
        .unwrap());
        for command in ["get_session_entries_folded", "get_session_exchange_entries"] {
            assert!(!unsupported_format(
                command,
                &json!({"exists":true,"format":1,"new_session_format":2})
            )
            .unwrap());
        }
        assert!(unsupported_format(
            "get_session_entries",
            &json!({"exists":true,"format":2,"new_session_format":2})
        )
        .unwrap());
        assert!(unsupported_format(
            "prompt",
            &json!({"exists":false,"format":1,"new_session_format":2})
        )
        .unwrap());
        assert!(!unsupported_format(
            "get_messages",
            &json!({"exists":false,"format":1,"new_session_format":2})
        )
        .unwrap());
        assert!(unsupported_format("prompt", &json!({})).is_err());
        assert!(!needs_content_capability("abort"));
        assert!(!needs_content_capability("approval_decision"));
        assert!(!needs_content_capability("delete_session"));
    }

    /// The two read-only views that have their own modules, driven through the
    /// wire entry rather than through those modules: a phone that asks for
    /// terminals and for the Git sheet reaches a handler that answers, instead
    /// of the dispatcher's catch-all "Unsupported command" (which a client
    /// cannot tell apart from an older desktop).
    #[tokio::test]
    async fn terminal_and_git_commands_reach_their_own_handlers() {
        let _home = HomeGuard::new("business-routes-terminal-git");
        crate::store::initialize_app_store().expect("app store");

        let sink = RecordingSink::default();
        execute(
            IncomingCmd {
                cmd_type: "terminal_list".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        assert_eq!(
            sink.error_text(),
            "A session is required.",
            "the terminal handler's own refusal, not the dispatcher's"
        );

        let sink = RecordingSink::default();
        execute(
            IncomingCmd {
                cmd_type: "list_git_commits".into(),
                session_id: "sess_not_here".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        assert_eq!(
            sink.error_text(),
            "Session workspace is unavailable.",
            "the git handler's own refusal, not the dispatcher's"
        );
    }

    /// Every command a paired phone sends, mirrored from the mobile client's
    /// command surface (`mobile/src/remote/useDesktopManagement.ts`,
    /// `useConversationController.ts`, `useTimelineController.ts`,
    /// `useRemoteConnection.ts`, `pairing.ts`, `syncEngine.ts`).
    ///
    /// Three commands the phone also sends are answered outside this table and
    /// are therefore absent here: `get_read_chunk` (reassembled in
    /// `remote_host::read_pages` before dispatch), and the pairing commands
    /// `pair_handshake` / `pair_handshake_confirm` / `get_presence` / `unpair`
    /// (handled by the bridge in `remote/commands.rs`, never reaching a
    /// business handler).
    ///
    /// Adding a command to the phone without routing it here is not a compile
    /// error and not a mobile test failure: the phone ships first and the
    /// desktop answers "Unsupported command" at runtime. This list is the
    /// desktop-side half of that contract.
    const PHONE_COMMANDS: &[&str] = &[
        "abort",
        "app_http",
        "apply_task_revision",
        "approval_decision",
        "cancel_queued_run",
        "codex_adapter",
        "opencode_adapter",
        "agy_adapter",
        "compact_context",
        "continue_run",
        "council_request",
        "create_task",
        "create_workspace",
        "delete_custom_provider",
        "delete_session",
        "delete_task",
        "delete_workspace",
        "download_cancel",
        "download_prepare",
        "dismiss_choice",
        "edit_queued_run",
        "fork_session",
        "generate_session_title",
        "get_fusion_settings",
        "update_fusion_settings",
        "get_session_multi_agent",
        "set_session_multi_agent",
        "get_session_computer_use",
        "set_session_computer_use",
        "get_computer_use_status",
        "set_computer_use_enabled",
        "request_computer_use_permissions",
        "open_computer_use_settings",
        "get_desktop_settings",
        "get_events_since",
        "get_prompt_receipt",
        "get_session_entries",
        "get_session_entries_folded",
        "get_session_exchange_entries",
        "get_settings",
        "get_state",
        "get_task",
        "get_git_commit",
        "get_tool_call_args",
        "get_reasoning",
        "install_skill",
        "list_apps",
        "app_manifest",
        "app_resource",
        "app_bridge",
        "prepare_app_modify",
        "update_app_meta",
        "set_app_pinned",
        "move_app",
        "delete_app",
        "list_available_skills",
        "list_git_commits",
        "probe_git_repo",
        "list_models",
        "list_providers",
        "probe_thinking_level",
        "list_session_files",
        "list_sessions",
        "list_settings_models",
        "list_skills",
        "list_task_deps",
        "list_task_revisions",
        "list_task_runs",
        "list_tasks",
        "list_workspaces",
        "open_app",
        "prompt",
        "record_skill_reco",
        "release_queued_run",
        "remove_task_dep",
        "renew_app_token",
        "run_task",
        "set_approval_tier",
        "set_model",
        "set_session_name",
        "set_session_pinned",
        "set_task_dep",
        "set_task_enabled",
        "set_thinking_level",
        "set_workspace_pinned",
        "skill_reco_today",
        "suggest_skill",
        "uninstall_skill",
        "update_builtin_provider",
        "update_desktop_settings",
        "update_task",
        "upload_cancel",
        "upload_complete",
        "upload_init",
        "upsert_custom_provider",
    ];

    #[test]
    fn every_command_the_phone_sends_is_routed() {
        for command in PHONE_COMMANDS {
            assert!(
                route(command).is_some(),
                "`{command}` is sent by the mobile client but the dispatcher would answer \
                 \"Unsupported command\""
            );
        }
    }

    /// The table matches on the whole name, so a near-miss is not silently
    /// served by a neighbouring arm.
    #[test]
    fn routing_is_by_exact_command_name() {
        assert_eq!(route("list_tasks"), Some(Route::Tasks));
        assert_eq!(route("app_widget_summaries"), Some(Route::Apps));
        assert_eq!(route("app_status"), Some(Route::Apps));
        for unknown in [
            "",
            " ",
            "list_tasks ",
            "List_Tasks",
            "list_task",
            "set_task_dependent",
            "get_messages_v2",
        ] {
            assert_eq!(route(unknown), None, "`{unknown}` must not be routed");
        }
    }

    /// The regression the routing table exists for: the dependency commands reach
    /// the task handler *through the dispatcher*. The feature is gone, so what the
    /// handler answers is now the removal message (and an empty read); what this
    /// test still guards is the route itself — an unrouted name would answer
    /// "Unsupported command" instead, which is the failure the phone hit before.
    #[tokio::test]
    async fn the_dependency_commands_reach_the_task_handler_through_the_dispatcher() {
        let _home = HomeGuard::new("business-routes-task-deps");
        let store =
            future_tasks::Store::open(&crate::future_home_root()).expect("open the task store");
        let upstream = task("upstream");
        let downstream = task("downstream");
        store.insert_task(&upstream).expect("insert upstream");
        store.insert_task(&downstream).expect("insert downstream");

        let sink = RecordingSink::default();
        execute(
            IncomingCmd {
                cmd_type: "set_task_dep".into(),
                task_id: downstream.id.clone(),
                upstream_task_id: upstream.id.clone(),
                on: "failure".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let refusal = sink.error_text();
        assert!(
            refusal.contains("removed"),
            "the write is refused, not stored: {refusal}"
        );

        let sink = RecordingSink::default();
        execute(
            IncomingCmd {
                cmd_type: "remove_task_dep".into(),
                task_id: downstream.id.clone(),
                upstream_task_id: upstream.id.clone(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let refusal = sink.error_text();
        assert!(
            refusal.contains("removed"),
            "removal is refused too: {refusal}"
        );

        let sink = RecordingSink::default();
        execute(
            IncomingCmd {
                cmd_type: "list_task_deps".into(),
                task_id: downstream.id.clone(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        assert!(
            sink.ok_data()["deps"]
                .as_array()
                .expect("a list")
                .is_empty(),
            "the read answers an empty set"
        );
    }

    /// An unrouted command still gets the catch-all the phone already handles,
    /// so the fix above did not turn every name into a handler.
    #[tokio::test]
    async fn an_unknown_command_is_still_unsupported() {
        let sink = RecordingSink::default();
        execute(
            IncomingCmd {
                cmd_type: "definitely_not_a_command".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        assert!(sink
            .error_text()
            .contains("Unsupported command: definitely_not_a_command"));
    }

    /// A peer that did not declare segmented content may not be handed a
    /// session stored in the new format: the reply is the upgrade token the
    /// client maps to "update the app", and it must arrive *instead of* the
    /// handler's own answer — an advisory reply followed by a real one would
    /// render as success on a build that cannot read the page it asked for.
    #[tokio::test]
    async fn an_old_peer_is_told_to_upgrade_instead_of_receiving_a_new_format_page() {
        use crate::remote::test_support::{
            ensure_mock_agent, init_store, mock_agent_lock, HomeGuard, RecordingSink,
        };

        let _lock = mock_agent_lock();
        let _home = HomeGuard::new("business-capability-upgrade");
        init_store();
        let agent = ensure_mock_agent();
        agent.clear_scripts();
        // `exists` + `format` is the preflight's answer for a session already on
        // disk: the stored format is the new one, so this peer cannot read it.
        agent.script_for(
            "get_session_storage_format",
            "session-v2",
            true,
            json!({"exists": true, "format": 2, "new_session_format": 2}),
            "",
        );

        let sink = RecordingSink::default();
        future_remote_server::content_capability::in_request(false, async {
            execute(
                IncomingCmd {
                    cmd_type: "get_session_entries".into(),
                    session_id: "session-v2".into(),
                    ..Default::default()
                },
                &sink,
            )
            .await
        })
        .await;

        let (success, data, error) = sink.only();
        assert!(!success, "the page must not be served to this peer");
        assert!(data.is_null());
        assert_eq!(
            error.as_deref(),
            Some(future_remote_server::content_capability::UPGRADE_REQUIRED),
            "the client matches this exact token to its own text"
        );
        // The preflight asked about *this* session, and the handler never ran.
        assert!(agent.served("get_session_storage_format", "session-v2"));
        assert!(
            !agent.served("get_session_entries", "session-v2"),
            "a second reply would mean the refusal was advisory"
        );
        agent.clear_scripts();
    }

    /// A preflight the desktop cannot read is not a compatible session. Both
    /// ways it can go wrong are reported as the refusal itself — an unreadable
    /// answer, and the Agent's own failure — because "I could not check" must
    /// never be treated as "this peer is fine".
    #[tokio::test]
    async fn a_preflight_that_cannot_be_read_is_a_refusal_not_a_pass() {
        use crate::remote::test_support::{
            ensure_mock_agent, init_store, mock_agent_lock, HomeGuard, RecordingSink,
        };

        let _lock = mock_agent_lock();
        let _home = HomeGuard::new("business-capability-preflight");
        init_store();
        let agent = ensure_mock_agent();
        agent.clear_scripts();
        // An answer with no `exists` cannot be interpreted at all.
        agent.script_for(
            "get_session_storage_format",
            "session-preflight",
            true,
            json!({"format": 1}),
            "",
        );
        let sink = RecordingSink::default();
        future_remote_server::content_capability::in_request(false, async {
            execute(
                IncomingCmd {
                    cmd_type: "get_messages".into(),
                    session_id: "session-preflight".into(),
                    ..Default::default()
                },
                &sink,
            )
            .await
        })
        .await;
        assert_eq!(sink.error_text(), "invalid session format preflight");

        // The Agent's refusal is carried through verbatim rather than replaced
        // by a generic message, so the phone shows the reason it was refused.
        agent.clear_scripts();
        agent.script_for(
            "get_session_storage_format",
            "session-preflight",
            false,
            json!({}),
            "session not found",
        );
        let sink = RecordingSink::default();
        future_remote_server::content_capability::in_request(false, async {
            execute(
                IncomingCmd {
                    cmd_type: "get_messages".into(),
                    session_id: "session-preflight".into(),
                    ..Default::default()
                },
                &sink,
            )
            .await
        })
        .await;
        let error = sink.error_text();
        assert!(error.contains("session not found"), "{error}");
        agent.clear_scripts();
    }

    /// The other side of the same gate: a peer that declares no segmented
    /// content may still *create* a conversation whose stored format is the old
    /// one, so the preflight's "compatible" answer has to let the command
    /// through to the handler rather than stopping at the capability check.
    #[tokio::test]
    async fn an_old_peer_still_reaches_the_handler_for_a_legacy_session() {
        use crate::remote::test_support::{
            ensure_mock_agent, init_store, mock_agent_lock, HomeGuard, RecordingSink,
        };

        let _lock = mock_agent_lock();
        let _home = HomeGuard::new("business-capability-compatible");
        init_store();
        let agent = ensure_mock_agent();
        agent.clear_scripts();
        // A session that does not exist yet is judged by the format the Agent
        // would create; 1 is the format every peer can read.
        agent.script_for(
            "get_session_storage_format",
            "session-not-on-this-desktop",
            true,
            json!({"exists": false, "format": 1, "new_session_format": 1}),
            "",
        );

        let sink = RecordingSink::default();
        future_remote_server::content_capability::in_request(false, async {
            execute(
                IncomingCmd {
                    cmd_type: "prompt".into(),
                    id: "cmd-legacy-peer".into(),
                    session_id: "session-not-on-this-desktop".into(),
                    message: "hello".into(),
                    ..Default::default()
                },
                &sink,
            )
            .await
        })
        .await;

        let error = sink.error_text();
        assert_ne!(
            error,
            future_remote_server::content_capability::UPGRADE_REQUIRED,
            "a readable session must not be refused for the peer's capabilities"
        );
        // It reached the prompt handler, which refused the unknown conversation
        // for its own reason: that refusal is what proves the gate opened.
        assert!(
            error.starts_with(crate::remote_host::business::prompt::UNKNOWN_SESSION_CODE),
            "{error}"
        );
        assert!(
            agent.served("get_session_storage_format", "session-not-on-this-desktop"),
            "the preflight is what decided this session was readable"
        );
        agent.clear_scripts();
    }

    /// A command outside the capability list never pays the preflight: an
    /// `abort` from a peer that declared nothing must not leave a session-format
    /// probe behind, or every keystroke would wait on the Agent twice.
    #[tokio::test]
    async fn a_command_outside_the_capability_list_skips_the_preflight() {
        use crate::remote::test_support::{
            ensure_mock_agent, init_store, mock_agent_lock, HomeGuard, RecordingSink,
        };

        let _lock = mock_agent_lock();
        let _home = HomeGuard::new("business-capability-skip");
        init_store();
        let agent = ensure_mock_agent();
        agent.clear_scripts();
        agent.script_for("abort", "session-abort", true, json!({}), "");

        let sink = RecordingSink::default();
        future_remote_server::content_capability::in_request(false, async {
            execute(
                IncomingCmd {
                    cmd_type: "abort".into(),
                    session_id: "session-abort".into(),
                    ..Default::default()
                },
                &sink,
            )
            .await
        })
        .await;

        assert!(
            !agent.served("get_session_storage_format", "session-abort"),
            "abort carries no content and must not be preflighted"
        );
        // The abort itself reached the Agent and was acknowledged: the answer
        // is about the command, not about the capability gate.
        assert_eq!(sink.ok_data(), json!({}));
        assert!(agent.served("abort", "session-abort"));
        agent.clear_scripts();
    }

    fn task(name: &str) -> future_tasks::Task {
        let now = 1_000_000;
        future_tasks::Task {
            id: future_tasks::new_task_id(),
            name: name.into(),
            enabled: true,
            prompt: "summarise the week".into(),
            prompt_version: 3,
            action: future_tasks::TaskAction::Prompt,
            cwd: "/tmp/repo".into(),
            model_id: Some("future/gpt-5".into()),
            thinking_level: Some("high".into()),
            timezone: None,
            session_policy: future_tasks::SessionPolicy::New,
            session_retention: future_tasks::SessionRetention::Keep,
            conversation_mode: future_tasks::ConversationMode::Workspace,
            thread_id: None,
            trigger_kind: future_tasks::TriggerKind::Manual,
            trigger_json: serde_json::Value::Null,
            next_due_at: None,
            pending_request_at: None,
            pending_origin: None,
            pending_actor: None,
            created_at: now,
            updated_at: now,
            deleted_at: None,
        }
    }
}
