//! RPC command dispatch.
//!
//! [`handle_command_internal`] is the single entry point for every RPC command.
//! Handlers are grouped by domain in sibling modules:
//! - `providers`: sessionless auth / model / provider commands
//! - `session_lifecycle`: create/list/switch/delete/fork/clone/entries
//! - `run_control`: prompt enqueue, cancel, abort, approval
//! - `settings`: model/thinking/tools/sandbox/permission/cwd and config reload
//! - `observability`: state/messages/events/stats/export

mod database_maintenance;
mod observability;
pub(crate) mod persistent_objective;
mod providers;
pub(crate) mod run_control;
mod session_lifecycle;
mod session_reset;
mod session_title;
mod settings;
mod skills;

#[cfg(test)]
pub(super) mod test_support;

#[cfg(test)]
mod dispatcher_tests;
#[cfg(test)]
mod fusion_tests;
#[cfg(test)]
mod observability_tests;
#[cfg(test)]
mod providers_tests;
#[cfg(test)]
mod run_control_tests;
#[cfg(test)]
mod session_lifecycle_tests;
#[cfg(test)]
mod session_reset_tests;
#[cfg(test)]
mod settings_tests;
#[cfg(test)]
mod skills_tests;

use super::{AppState, RpcCommand, RpcResponse, ServerSession};
use future_rpc::session_errors::SESSION_NOT_FOUND_CODE;

pub fn handle_command_internal(state: &AppState, cmd: RpcCommand) -> String {
    let id = &cmd.id;
    let cmd_type = &cmd.cmd_type;
    let _admission = match state.service_work.enter() {
        Ok(guard) => guard,
        Err(error) => {
            return RpcResponse::build_fail_code(
                id,
                cmd_type,
                "agent_stopping",
                &error.to_string(),
                serde_json::json!({"retryable": false}),
            )
        }
    };

    // The shared policy is also the command registry used by every client to
    // set a finite unary deadline. This makes it impossible to add a live
    // dispatcher command while forgetting its timeout classification.
    if future_rpc::command_policy::command_policy(cmd_type).is_none() {
        return RpcResponse::build_fail(id, cmd_type, &format!("unknown command: {cmd_type}"));
    }

    if matches!(
        cmd_type.as_str(),
        "get_fusion_status" | "get_fusion" | "get_fusion_settings" | "update_fusion_settings"
    ) {
        let result = if cmd_type == "get_fusion_settings" {
            crate::fusion::query_settings()
        } else if cmd_type == "update_fusion_settings" {
            crate::fusion::update_settings(state, &cmd.fusion_settings_json)
        } else if cmd_type == "get_fusion_status" {
            crate::fusion::query_status(state)
        } else {
            crate::fusion::query_discussion(state, &cmd)
        };
        return match result {
            Ok(data) => RpcResponse::ok(id, cmd_type, data),
            Err(error) => RpcResponse::build_fail(id, cmd_type, &format!("{error:#}")),
        };
    }
    if cmd_type == "get_agent_info" {
        return providers::get_agent_info_response(state, id);
    }
    if cmd_type == "get_agent_readiness" {
        return providers::get_agent_readiness_response(state, id);
    }
    if cmd_type == "list_models" {
        return providers::list_models_response(
            id,
            &state.model_registry.read(),
            cmd.include_builtin_providers,
        );
    }
    if cmd_type == "list_providers" {
        return providers::list_providers_response(state, id);
    }

    // Credential refresh operates on every session, not one — handle it before
    // resolving a target session (which would needlessly create/load one).
    if cmd_type == "reload_auth" {
        return providers::handle_reload_auth(state, id);
    }

    // ── Config writes (audit item 2): the agent is the sole writer of
    // auth.json / models.json. Each mutation is applied through the agent's
    // own config layer and followed by the same registry rebuild + credential
    // refresh `reload_auth` performs, so clients no longer patch files
    // out-of-band and then paper over the stale in-memory state.
    if cmd_type == "set_auth" {
        return providers::cmd_set_auth(state, id, &cmd);
    }
    if cmd_type == "upsert_provider" {
        return providers::cmd_upsert_provider(state, id, &cmd);
    }
    if cmd_type == "delete_provider" {
        return providers::cmd_delete_provider(state, id, &cmd);
    }

    if matches!(
        cmd_type.as_str(),
        "codex_adapter" | "opencode_adapter" | "agy_adapter"
    ) {
        return providers::cli_adapter(state, id, &cmd);
    }
    // One ad-hoc provider round trip for the custom-provider editor's
    // thinking-level detection. Sessionless: it touches no stored config and
    // no conversation, only the provider/model the caller is editing.
    if cmd_type == "probe_thinking_level" {
        return providers::cmd_probe_thinking_level(state, id, &cmd);
    }

    // Dedicated post-login initialization: synchronously fetch the Future
    // provider's models (warming the cache), then rebuild the registry against
    // that warm cache so the very next `list_models` returns a complete list.
    if cmd_type == "sync_future_models" {
        return providers::handle_sync_future_models(state, id);
    }

    // Background catalogue refresh for the model pickers: starts the same
    // single-flight fetch `Registry::new()` uses and returns immediately, so
    // opening a picker never waits on the platform.
    if cmd_type == "request_future_models_refresh" {
        return providers::handle_request_future_models_refresh(id);
    }

    // Persist the onboarding model-picker's choice as the global default model.
    if cmd_type == "set_default_model" {
        return providers::handle_set_default_model(state, &cmd, id);
    }

    // ── Sessionless commands: dispatched WITHOUT resolving a target session.
    match cmd_type.as_str() {
        "organize_database" => return database_maintenance::handle(state, &cmd, id),
        "shutdown" => return session_lifecycle::cmd_shutdown(state, id),
        "list_sessions" => return session_lifecycle::cmd_list_sessions(state, &cmd, id),
        "get_session_presence" => return session_lifecycle::cmd_session_presence(state, &cmd, id),
        "get_session_storage_format" => {
            return session_lifecycle::cmd_session_storage_format(state, &cmd, id)
        }
        "get_storage_health" => return session_lifecycle::cmd_storage_health(state, id),
        // Journal maintenance spans every session: neither answers a question
        // about one conversation, and both must work with no session loaded.
        "get_journal_stats" => return session_lifecycle::cmd_journal_stats(state, id),
        "reclaim_run_journals" => {
            return session_lifecycle::cmd_reclaim_run_journals(state, &cmd, id)
        }
        "list_session_ids" => return session_lifecycle::cmd_list_session_ids(state, id),
        "list_streaming_sessions" => {
            return session_lifecycle::cmd_list_streaming_sessions(state, id)
        }
        "new_session" => return session_lifecycle::cmd_new_session(state, &cmd, id),
        "switch_session" => return session_lifecycle::cmd_switch_session(state, &cmd, id),
        "delete_session" => return session_lifecycle::cmd_delete_session(state, &cmd, id),
        "delete_sessions" => return session_lifecycle::cmd_delete_sessions(state, &cmd, id),
        "get_fork_messages" => return session_lifecycle::cmd_get_fork_messages(state, &cmd, id),
        "get_fork_entries" => return session_lifecycle::cmd_get_fork_entries(state, &cmd, id),
        "get_commands" => return session_lifecycle::cmd_get_commands(id),
        "list_installed_skills"
        | "list_available_skills"
        | "install_skill"
        | "uninstall_skill"
        | "sync_skills" => return skills::handle(state, &cmd),
        // System-wide, no session needed: invalidates the skills discovery cache.
        "refresh_skills" => return providers::cmd_refresh_skills(state, id),
        // Recommend at most one uninstalled skill via the decider route; sessionless.
        "suggest_skill" => return providers::cmd_suggest_skill(id, &cmd),
        "probe_sandbox" => return settings::handle_probe_sandbox(id),
        "probe_windows_sandbox" => return settings::handle_probe_windows_sandbox(id),
        "reset_windows_sandbox" => return settings::handle_reset_windows_sandbox(id),
        "get_computer_use_setting" => return settings::handle_get_computer_use_setting(id),
        "get_computer_use_status" => return settings::handle_get_computer_use_status(id),
        "set_computer_use_enabled" => return settings::handle_set_computer_use_enabled(&cmd, id),
        "request_computer_use_permissions" => {
            return settings::handle_request_computer_use_permissions(id)
        }
        "open_computer_use_settings" => {
            return settings::handle_open_computer_use_settings(&cmd, id)
        }
        "set_enabled_models" => {
            // Scoped models are managed entirely by the TUI/client; the agent
            // returns all available models. Kept as a no-op for compatibility.
            return RpcResponse::ok(id, "set_enabled_models", serde_json::json!({}));
        }
        _ => {}
    }

    if cmd_type == "get_event_content_range" {
        // A live reference can arrive before its batch commits. Capture the
        // existing journal handle, release every state/session guard, then
        // fence its FIFO before resolving the immutable durable range.
        let broadcaster = {
            let sessions = state.sessions.read();
            sessions
                .get(&cmd.session_id)
                .map(|session| session.read().broadcaster.clone())
        };
        if let Some(broadcaster) = broadcaster {
            if let Err(error) = broadcaster.flush_journal() {
                return RpcResponse::build_fail(id, cmd_type, &error.to_string());
            }
        }
        let Some(request) = cmd.content_request.clone() else {
            return RpcResponse::build_fail(id, cmd_type, "contentRequest is required");
        };
        return match state.session_manager.event_content_range(
            &cmd.session_id,
            &cmd.run_id,
            request,
        ) {
            Ok(data) => RpcResponse::ok(id, cmd_type, data),
            Err(error) => RpcResponse::build_fail(id, cmd_type, &error.to_string()),
        };
    }
    // ── Session-scoped commands: resolve the target session or fail.
    if matches!(
        cmd_type.as_str(),
        "list_tool_calls" | "get_tool_output" | "get_tool_call_args" | "get_reasoning"
    ) {
        // `get_tool_call_args` is the lean client's way back to a shell call's
        // arguments, which its history page deliberately omitted.
        let call_scoped = matches!(cmd_type.as_str(), "get_tool_output" | "get_tool_call_args");
        if cmd.session_id.is_empty()
            || cmd.run_id.is_empty()
            || (call_scoped && cmd.tool_call_id.as_deref().is_none_or(str::is_empty))
        {
            return RpcResponse::build_fail(
                id,
                cmd_type,
                "sessionId, runId and (for call-scoped reads) toolCallId are required",
            );
        }
        let result = match cmd_type.as_str() {
            "list_tool_calls" => state.session_manager.tool_page(
                &cmd.session_id,
                &cmd.run_id,
                cmd.offset.unwrap_or(0),
                cmd.limit.unwrap_or(100),
            ),
            "get_tool_call_args" => state.session_manager.tool_call_args(
                &cmd.session_id,
                &cmd.run_id,
                cmd.tool_call_id.as_deref().unwrap_or(""),
            ),
            // The reasoning sibling of `get_tool_call_args`: the lean lanes send
            // only a block's boundaries, so a row that is opened asks for the
            // body. `offset` carries which reasoning block of the run it is.
            "get_reasoning" => reasoning_command(state, &cmd),
            _ => state.session_manager.tool_output(
                &cmd.session_id,
                &cmd.run_id,
                cmd.tool_call_id.as_deref().unwrap_or(""),
            ),
        };
        return match result {
            Ok(data) => RpcResponse::ok(id, cmd_type, data),
            Err(error) => RpcResponse::build_fail(id, cmd_type, &error.to_string()),
        };
    }
    // History recall reads only persisted sessions, without instantiating a
    // model runtime or waiting for a compaction/run lease. The cross-session
    // variant takes no session_id: it scans the most recently updated ones.
    if matches!(
        cmd_type.as_str(),
        "search_session_history" | "search_all_session_history" | "get_session_history_entry"
    ) {
        let result = match cmd_type.as_str() {
            "search_session_history" => state.session_manager.search_history(
                &cmd.session_id,
                &cmd.message,
                cmd.limit.unwrap_or(5),
            ),
            "search_all_session_history" => state.session_manager.search_history_all(
                &cmd.message,
                cmd.limit.unwrap_or(5),
                cmd.max_sessions
                    .unwrap_or(crate::session::HISTORY_DEFAULT_SESSIONS),
            ),
            _ => state.session_manager.read_history_entry(
                &cmd.session_id,
                &cmd.entry_id,
                cmd.offset.unwrap_or(0),
                cmd.limit.unwrap_or(crate::session::HISTORY_DEFAULT_BYTES),
            ),
        };
        return match result {
            Ok(data) => RpcResponse::ok(id, cmd_type, data),
            Err(error) => RpcResponse::build_fail(id, cmd_type, &error.to_string()),
        };
    }
    // Browsing does not instantiate a model runtime or restore LLM context.
    if matches!(
        cmd_type.as_str(),
        "get_session_entries" | "get_session_entries_folded" | "get_session_exchange_entries"
    ) {
        let known = if cmd.session_id.is_empty() {
            false
        } else if state.sessions.read().contains_key(&cmd.session_id) {
            true
        } else {
            match state.session_manager.contains(&cmd.session_id) {
                Ok(known) => known,
                Err(error) => {
                    return RpcResponse::build_fail_code(
                        id,
                        cmd_type,
                        "session_storage_unavailable",
                        &format!("unable to inspect session storage: {error:#}"),
                        serde_json::json!({"retryable": true}),
                    );
                }
            }
        };
        if !known {
            // The same definitive answer as the general branch below, code and
            // all: a client may hold a row for a session that was never created
            // or has been deleted, and it needs to tell that apart from a
            // storage failure it should retry.
            return RpcResponse::build_fail_code(
                id,
                cmd_type,
                SESSION_NOT_FOUND_CODE,
                "session not found — pass a valid session_id (new_session creates one)",
                serde_json::json!({}),
            );
        }
        return match cmd_type.as_str() {
            "get_session_entries_folded" => session_lifecycle::cmd_read_session_entries_folded(
                &state.session_manager,
                &cmd.session_id,
                &cmd,
                id,
            ),
            "get_session_exchange_entries" => session_lifecycle::cmd_read_session_exchange_entries(
                &state.session_manager,
                &cmd.session_id,
                &cmd,
                id,
            ),
            _ => session_lifecycle::cmd_read_session_entries(
                &state.session_manager,
                &cmd.session_id,
                &cmd,
                id,
            ),
        };
    }
    // Suggestions are read-only and must not hydrate (or reconcile) a cold runtime.
    if cmd_type == "generate_session_title" {
        return session_title::handle(state, &cmd);
    }
    // No default-session fallback: an empty or unknown session_id is an
    // explicit error, never a silent redirect into another conversation. The
    // stable code marks it as definitive: clients holding a stale row for a
    // session the Agent never created (a prompt that never arrived) settle
    // that row instead of retrying it forever.
    let session = match state.try_get_session(&cmd.session_id) {
        Ok(Some(session)) => session,
        Ok(None) => {
            return RpcResponse::build_fail_code(
                id,
                cmd_type,
                SESSION_NOT_FOUND_CODE,
                "session not found — pass a valid session_id (new_session creates one)",
                serde_json::json!({}),
            );
        }
        Err(error) => {
            return RpcResponse::build_fail_code(
                id,
                cmd_type,
                "session_storage_unavailable",
                &format!("unable to load session: {error:#}"),
                serde_json::json!({"retryable": true}),
            );
        }
    };

    // Manual compaction owns a stable session snapshot until it commits or
    // fails. Commands that mutate the session must never wait behind that
    // snapshot: a client-side deadline would expire while the worker later
    // applied the mutation. Reject admission before any side effect so callers
    // can safely retry after the terminal event.
    //
    // `prompt` is deliberately absent. Writing a message into a session is not a
    // mutation of the transcript the summary reads: it is accepted, receipted
    // and queued like any prompt written while a run is in flight, and the
    // session's scheduler starts it when the compaction's fence opens
    // (`ServerSession::on_compaction_finished`). That window is exactly when a
    // reader watching a long conversation be summarised writes their next
    // message — refusing it there was the bug.
    const COMPACTION_CONFLICTS: &[&str] = &[
        "abort_session",
        "add_session_rule",
        "append_system_prompt",
        "cancel_queued_run",
        "release_queued_run",
        "edit_queued_run",
        "clone",
        "cycle_model",
        "cycle_thinking_level",
        "disable_builtin_tools",
        "disable_tools",
        "fork",
        "reload_config",
        "recover_session",
        "reset_session_history",
        "retry_persistence",
        "set_auto_compaction",
        "set_auto_retry",
        "set_session_multi_agent",
        "set_session_computer_use",
        "set_choice_cards",
        "set_context_files",
        "set_cwd",
        "set_ephemeral",
        "set_model",
        "set_permission_level",
        "set_sandbox_policy",
        "set_session_name",
        "set_system_prompt",
        "set_thinking_level",
        "set_tools",
        "shell",
    ];
    // A history reset rewrites the conversation wholesale, which a prompt cannot
    // join: `prompt` is therefore refused here too, even though the compaction
    // gate below accepts it (the queue is a safe place for a message; a
    // half-replaced transcript is not).
    if (COMPACTION_CONFLICTS.contains(&cmd_type.as_str()) || cmd_type == "prompt")
        && session
            .read()
            .history_reset_in_progress
            .load(std::sync::atomic::Ordering::Acquire)
    {
        return RpcResponse::build_fail_code(
            id,
            cmd_type,
            "session_busy",
            "session history reset is in progress",
            serde_json::json!({"busy_reason":"history_reset","retryable":true}),
        );
    }
    if COMPACTION_CONFLICTS.contains(&cmd_type.as_str())
        && session
            .read()
            .compaction_in_progress
            .load(std::sync::atomic::Ordering::Acquire)
    {
        return RpcResponse::build_fail_code(
            id,
            cmd_type,
            "session_busy",
            "session context compaction is in progress",
            serde_json::json!({
                "busy_reason": "compaction",
                "retryable": true,
            }),
        );
    }

    // Metadata and event observers must not pull LLM context into memory.
    // All other commands retain their existing fully hydrated semantics.
    //
    // A **paged** `get_messages` joins them: it resolves its `offset` against the
    // transcript and hydrates only that page, so loading the whole conversation
    // first is exactly the work it exists to avoid. It used to pay that load on
    // its first call per session — measured 384 ms of the 40-message page of a
    // 14,531-entry conversation while the page itself cost 14 ms. A `get_messages`
    // without a page still reads the in-memory list and still hydrates.
    let paged_messages =
        cmd_type == "get_messages" && (cmd.offset.is_some() || cmd.limit.is_some());
    if !paged_messages
        && !matches!(
            cmd_type.as_str(),
            "get_state"
                | "get_events_since"
                | "get_run_snapshot"
                | "get_session_events_since"
                | "get_runtime_metrics"
                | "abort"
                | "abort_session"
                | "cancel_queued_run"
                | "release_queued_run"
                | "edit_queued_run"
                | "approval_decision"
                | "prune_run_events"
                | "recover_session"
                | "set_session_name"
                | "set_cwd"
                | "set_permission_level"
                | "set_sandbox_policy"
                | "set_auto_retry"
                | "set_auto_compaction"
                | "get_session_multi_agent"
                | "set_session_multi_agent"
                | "get_session_computer_use"
                | "set_session_computer_use"
                | "set_thinking_level"
                | "cycle_thinking_level"
                | "set_tools"
                | "disable_tools"
                | "disable_builtin_tools"
        )
    {
        if let Err(error) = ServerSession::ensure_history_loaded_unlocked(&session) {
            return RpcResponse::build_fail(
                id,
                cmd_type,
                &format!("Unable to restore session context: {error}"),
            );
        }
    }
    match cmd_type.as_str() {
        "prompt" => run_control::handle_prompt(state, &session, &cmd, id),
        "cancel_queued_run" => run_control::handle_cancel_queued_run(&session, &cmd, id),
        "release_queued_run" => run_control::handle_release_queued_run(&session, &cmd, id),
        "edit_queued_run" => run_control::handle_edit_queued_run(&session, &cmd, id),
        "prune_run_events" => run_control::handle_prune_run_events(&session, &cmd, id),
        "abort_session" => run_control::handle_abort_session(&session, id),
        "retry_persistence" => run_control::handle_retry_persistence(&session, id),
        "recover_session" => run_control::handle_recover_session(&session, id),
        "reset_session_history" => {
            session_reset::handle_reset_session_history(state, &session, &cmd, id)
        }
        "abort" => run_control::handle_abort(state, &session, &cmd, id),
        "approval_decision" => run_control::handle_approval_decision(state, &cmd, id),
        "get_state" => observability::handle_get_state(state, &cmd, id),
        "get_system_prompt" => observability::handle_get_system_prompt(&session, id),
        "get_messages" => observability::handle_get_messages(&session, &cmd, id),
        "get_events_since" => observability::handle_get_events_since(&session, &cmd, id),
        "get_run_snapshot" => observability::handle_get_run_snapshot(&session, &cmd, id),
        "get_session_events_since" => {
            observability::handle_get_session_events_since(&session, &cmd, id)
        }
        "set_model" => settings::handle_set_model(&session, &cmd, id),
        "set_thinking_level" => settings::handle_set_thinking_level(&session, &cmd, id),
        "compact" => settings::handle_compact(&session, &cmd, id),
        "set_auto_compaction" => settings::handle_set_auto_compaction(&session, &cmd, id),
        "set_auto_retry" => settings::handle_set_auto_retry(&session, &cmd, id),
        "get_session_multi_agent" | "set_session_multi_agent" => {
            settings::handle_session_multi_agent(&session, &cmd, id)
        }
        "get_session_computer_use" => settings::handle_get_session_computer_use(&session, id),
        "set_session_computer_use" => settings::handle_set_session_computer_use(&session, &cmd, id),
        "set_context_files" => settings::handle_set_context_files(&session, &cmd, id),
        "set_choice_cards" => settings::handle_set_choice_cards(&session, &cmd, id),
        "set_system_prompt" => settings::handle_set_system_prompt(&session, &cmd, id),
        "set_tools" => settings::handle_set_tools(&session, &cmd, id),
        "disable_tools" => settings::handle_disable_tools(&session, id),
        "disable_builtin_tools" => settings::handle_disable_builtin_tools(&session, id),
        "append_system_prompt" => settings::handle_append_system_prompt(&session, &cmd, id),
        "set_ephemeral" => settings::handle_set_ephemeral(&session, &cmd, id),
        "shell" => settings::handle_shell(&session, &cmd, id),
        "get_session_stats" => observability::handle_get_session_stats(&session, id),
        "get_runtime_metrics" => observability::handle_get_runtime_metrics(&session, id),
        "fork" => session_lifecycle::cmd_fork(state, &session, &cmd, id),
        "get_last_assistant_text" => observability::handle_get_last_assistant_text(&session, id),
        "set_session_name" => settings::handle_set_session_name(&session, &cmd, id),
        "set_parent_session" => settings::handle_set_parent_session(state, &session, &cmd, id),
        "abort_retry" => run_control::handle_abort_retry(state, &session, id),
        "cycle_model" => settings::handle_cycle_model(state, &session, id),
        "cycle_thinking_level" => settings::handle_cycle_thinking_level(&session, id),
        "clone" => session_lifecycle::cmd_clone(state, &session, &cmd, id),
        "export_html" => observability::handle_export_html(&session, id),
        "reload_config" => settings::cmd_reload_config(state, &session, id),
        "set_cwd" => settings::handle_set_cwd(&session, &cmd, id),
        "add_session_rule" => settings::handle_add_session_rule(&session, &cmd, id),
        "set_sandbox_policy" => settings::handle_set_sandbox_policy(&session, &cmd, id),
        "set_permission_level" => settings::handle_set_permission_level(&session, &cmd, id),
        _ => RpcResponse::build_fail(id, cmd_type, &format!("unknown command: {}", cmd_type)),
    }
}

/// A reasoning block's text: the run's stored block when it has one, else the
/// block the run is still writing.
///
/// A reasoning block reaches the store with the entry that carries it, at the end
/// of the run, so a row opened while the model is still thinking has nothing
/// stored to read — and was told there was nothing, although the text is already
/// in the run's live projection (the fold a streaming reply is drawn from). This
/// answers with what has been written so far, and leaves the stored shape of the
/// reply (`runId`/`index`/`text`) alone.
fn reasoning_command(state: &AppState, cmd: &RpcCommand) -> anyhow::Result<serde_json::Value> {
    let index = cmd.offset.unwrap_or(0);
    let stored = state
        .session_manager
        .reasoning_block(&cmd.session_id, &cmd.run_id, index)?;
    if !stored["text"].is_null() {
        return Ok(stored);
    }
    let broadcaster = {
        let sessions = state.sessions.read();
        sessions
            .get(&cmd.session_id)
            .map(|session| session.read().broadcaster.clone())
    };
    let live = broadcaster
        .and_then(|broadcaster| broadcaster.live_reasoning_blocks(&cmd.run_id))
        .and_then(|blocks| {
            usize::try_from(index)
                .ok()
                .and_then(|index| blocks.get(index).cloned())
                .flatten()
        });
    match live {
        Some(text) => Ok(serde_json::json!({"runId": cmd.run_id, "index": index, "text": text})),
        None => Ok(stored),
    }
}
