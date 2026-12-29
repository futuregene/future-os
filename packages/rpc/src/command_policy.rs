//! Shared per-command execution policy for every Future Agent RPC client.
//!
//! Transport connection establishment is bounded separately. These deadlines
//! cover only one `ExecuteCommand` request; event streams deliberately do not
//! use this policy because they are governed by handshake and idle watchdogs.

use std::time::Duration;

use tonic::Request;

use crate::proto::RpcCommand;

pub const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);
pub const FAST_TIMEOUT: Duration = Duration::from_secs(10);
pub const PROMPT_ACK_TIMEOUT: Duration = Duration::from_secs(15);
pub const NETWORK_TIMEOUT: Duration = Duration::from_secs(20);
pub const STORAGE_TIMEOUT: Duration = Duration::from_secs(30);
/// Journal maintenance: one bounded reclaim step (see
/// `agent::session::journal_reclaim::SWEEP_WORK_BUDGET`) plus its integrity
/// check and page fold-back. Deliberately longer than [`STORAGE_TIMEOUT`] — it
/// is explicitly requested maintenance, not an interactive read.
pub const MAINTENANCE_TIMEOUT: Duration = Duration::from_secs(60);
pub const SHELL_EXECUTION_TIMEOUT: Duration = Duration::from_secs(120);
pub const SHELL_RPC_TIMEOUT: Duration = Duration::from_secs(125);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryPolicy {
    /// A read-only request may be retried once within the caller's operation budget.
    SafeRead,
    /// Retry only with the exact same request id/idempotency key.
    SameRequestId,
    /// A timeout leaves the mutation outcome unknown; never retry automatically.
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionKind {
    Immediate,
    Bounded,
    AsyncAck,
    ManagedProcess,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandPolicy {
    pub timeout: Duration,
    pub retry: RetryPolicy,
    pub execution: ExecutionKind,
}

const fn policy(timeout: Duration, retry: RetryPolicy, execution: ExecutionKind) -> CommandPolicy {
    CommandPolicy {
        timeout,
        retry,
        execution,
    }
}

/// Every command accepted by the Agent dispatcher. Keep the policy match and
/// its exhaustiveness test aligned with this list when adding a command.
pub const KNOWN_COMMANDS: &[&str] = &[
    "abort",
    "abort_retry",
    "abort_session",
    "add_session_rule",
    "append_system_prompt",
    "approval_decision",
    "cancel_queued_run",
    "clone",
    "codex_adapter",
    "compact",
    "cycle_model",
    "cycle_thinking_level",
    "delete_provider",
    "delete_session",
    "delete_sessions",
    "disable_builtin_tools",
    "disable_tools",
    "edit_queued_run",
    "export_html",
    "fork",
    "generate_session_title",
    "get_fusion_settings",
    "update_fusion_settings",
    "get_fusion_status",
    "get_fusion",
    "get_agent_info",
    "get_agent_readiness",
    "get_commands",
    "get_computer_use_setting",
    "get_computer_use_status",
    "get_session_computer_use",
    "get_session_multi_agent",
    "get_events_since",
    "get_event_content_range",
    "get_run_snapshot",
    "get_fork_messages",
    "get_fork_entries",
    "get_last_assistant_text",
    "get_journal_stats",
    "get_messages",
    "get_runtime_metrics",
    "get_session_entries",
    "get_session_entries_folded",
    "get_session_exchange_entries",
    "get_session_storage_format",
    "get_session_history_entry",
    "search_all_session_history",
    "search_session_history",
    "get_session_events_since",
    "get_session_stats",
    "get_state",
    "list_models",
    "list_installed_skills",
    "list_available_skills",
    "install_skill",
    "uninstall_skill",
    "sync_skills",
    "list_tool_calls",
    "get_tool_output",
    "get_tool_call_args",
    "get_reasoning",
    "get_system_prompt",
    "list_providers",
    "list_session_ids",
    "get_session_presence",
    "get_storage_health",
    "list_sessions",
    "list_streaming_sessions",
    "new_session",
    "open_computer_use_settings",
    "agy_adapter",
    "opencode_adapter",
    "probe_sandbox",
    "probe_thinking_level",
    "probe_windows_sandbox",
    "prompt",
    "prune_run_events",
    "refresh_skills",
    "reclaim_run_journals",
    "organize_database",
    "recover_session",
    "release_queued_run",
    "reload_auth",
    "reload_config",
    "request_computer_use_permissions",
    "request_future_models_refresh",
    "reset_session_history",
    "reset_windows_sandbox",
    "retry_persistence",
    "set_auth",
    "set_auto_compaction",
    "set_auto_retry",
    "set_choice_cards",
    "set_computer_use_enabled",
    "set_session_computer_use",
    "set_session_multi_agent",
    "set_context_files",
    "set_cwd",
    "set_default_model",
    "set_enabled_models",
    "set_ephemeral",
    "set_model",
    "set_parent_session",
    "set_permission_level",
    "set_sandbox_policy",
    "set_session_name",
    "set_system_prompt",
    "set_thinking_level",
    "set_tools",
    "shell",
    "shutdown",
    "switch_session",
    "sync_future_models",
    "upsert_provider",
];

pub fn command_policy(command: &str) -> Option<CommandPolicy> {
    let value = match command {
        "abort" | "abort_retry" | "abort_session" | "approval_decision" | "cancel_queued_run"
        | "edit_queued_run" | "release_queued_run" | "shutdown" => policy(
            CONTROL_TIMEOUT,
            RetryPolicy::Never,
            ExecutionKind::Immediate,
        ),
        // User-triggered model call; never retry automatically and spend twice.
        "generate_session_title" => policy(
            Duration::from_secs(60),
            RetryPolicy::Never,
            ExecutionKind::Bounded,
        ),
        "compact" => policy(
            CONTROL_TIMEOUT,
            RetryPolicy::SameRequestId,
            ExecutionKind::AsyncAck,
        ),
        "get_session_computer_use"
        | "get_session_multi_agent"
        | "get_fusion_settings"
        | "get_fusion_status"
        | "get_agent_info"
        | "get_agent_readiness"
        | "get_commands"
        | "get_computer_use_setting"
        | "get_computer_use_status"
        | "get_last_assistant_text"
        | "get_runtime_metrics"
        | "get_session_stats"
        | "get_state"
        | "get_system_prompt"
        | "list_models"
        | "list_providers"
        | "list_installed_skills"
        | "list_streaming_sessions" => policy(
            FAST_TIMEOUT,
            RetryPolicy::SafeRead,
            ExecutionKind::Immediate,
        ),
        "update_fusion_settings" => {
            policy(STORAGE_TIMEOUT, RetryPolicy::Never, ExecutionKind::Bounded)
        }
        "prompt" => policy(
            PROMPT_ACK_TIMEOUT,
            RetryPolicy::SameRequestId,
            ExecutionKind::Bounded,
        ),
        "agy_adapter" | "codex_adapter" | "opencode_adapter" | "sync_future_models" => {
            policy(NETWORK_TIMEOUT, RetryPolicy::Never, ExecutionKind::Bounded)
        }
        // Non-blocking catalogue refresh: it only starts a background fetch, so
        // it answers immediately and a timeout has nothing to retry.
        "request_future_models_refresh" => policy(
            CONTROL_TIMEOUT,
            RetryPolicy::Never,
            ExecutionKind::Immediate,
        ),
        "list_available_skills" => policy(
            NETWORK_TIMEOUT,
            RetryPolicy::SafeRead,
            ExecutionKind::Bounded,
        ),
        "install_skill" | "uninstall_skill" => policy(
            Duration::from_secs(120),
            RetryPolicy::Never,
            ExecutionKind::Bounded,
        ),
        "sync_skills" => policy(
            Duration::from_secs(600),
            RetryPolicy::Never,
            ExecutionKind::Bounded,
        ),
        // One provider round trip with a model call inside it: the probe's own
        // first-frame deadline (30 s) answers first, so this is only the outer
        // transport bound. Never retried — a retry would spend a second model
        // call against a level already known to be answered.
        "probe_thinking_level" => policy(
            Duration::from_secs(45),
            RetryPolicy::Never,
            ExecutionKind::Bounded,
        ),
        // External decision-model HTTP call with its own internal deadline; never retry
        // (a retried suggestion would spend a second model call).
        "suggest_skill" => policy(NETWORK_TIMEOUT, RetryPolicy::Never, ExecutionKind::Bounded),
        "shell" => policy(
            SHELL_RPC_TIMEOUT,
            RetryPolicy::Never,
            ExecutionKind::ManagedProcess,
        ),
        "get_fusion"
        | "get_events_since"
        | "get_event_content_range"
        | "get_run_snapshot"
        | "list_tool_calls"
        | "get_tool_output"
        | "get_tool_call_args"
        | "get_reasoning"
        | "get_fork_messages"
        | "get_fork_entries"
        | "get_messages"
        | "get_session_entries"
        | "get_session_entries_folded"
        | "get_session_exchange_entries"
        | "get_session_history_entry"
        | "search_session_history"
        | "search_all_session_history"
        | "get_session_events_since"
        | "list_session_ids"
        | "get_session_presence"
        | "get_session_storage_format"
        | "get_storage_health"
        | "list_sessions"
        | "probe_sandbox"
        | "probe_windows_sandbox" => policy(
            STORAGE_TIMEOUT,
            RetryPolicy::SafeRead,
            ExecutionKind::Bounded,
        ),
        // Diagnosis of the raw run journal. Unlike every read above, this one
        // scales with the journal it reports on: it sums the payload length of
        // every `run_events` row, which is the table that grows without bound.
        // Measured on one real 4.4 GiB store: 23.8 s the first time the pages
        // were not cached, and an earlier cold run hit the 30 s storage wall and
        // printed `Timeout expired` — the command failing on the very database
        // it exists to diagnose. Optional maintenance, so it gets the
        // maintenance deadline, and only a caller that asked for it waits.
        "get_journal_stats" => policy(
            MAINTENANCE_TIMEOUT,
            RetryPolicy::SafeRead,
            ExecutionKind::Bounded,
        ),
        // Explicit, resumable journal maintenance: each call takes the next
        // bounded slice, so a retry would only duplicate a slice already
        // applied — never retry automatically.
        "reclaim_run_journals" | "organize_database" => policy(
            MAINTENANCE_TIMEOUT,
            RetryPolicy::Never,
            ExecutionKind::Bounded,
        ),
        // Copying a whole conversation scales with its history. Fork/clone are
        // explicitly requested and idempotent (the receipt returns the same
        // child), so they get the maintenance deadline instead of the storage
        // read one: a 6k-entry transcript's fork already takes seconds, and the
        // 30 s storage wall turned a legitimate fork into a client timeout.
        "clone" | "fork" => policy(
            MAINTENANCE_TIMEOUT,
            RetryPolicy::Never,
            ExecutionKind::Bounded,
        ),
        "add_session_rule"
        | "append_system_prompt"
        | "cycle_model"
        | "cycle_thinking_level"
        | "delete_provider"
        | "delete_session"
        | "delete_sessions"
        | "disable_builtin_tools"
        | "disable_tools"
        | "export_html"
        | "new_session"
        | "open_computer_use_settings"
        | "prune_run_events"
        | "refresh_skills"
        | "reload_auth"
        | "reload_config"
        | "recover_session"
        | "request_computer_use_permissions"
        | "reset_session_history"
        | "reset_windows_sandbox"
        | "retry_persistence"
        | "set_auth"
        | "set_auto_compaction"
        | "set_auto_retry"
        | "set_session_computer_use"
        | "set_session_multi_agent"
        | "set_choice_cards"
        | "set_computer_use_enabled"
        | "set_context_files"
        | "set_cwd"
        | "set_default_model"
        | "set_enabled_models"
        | "set_ephemeral"
        | "set_model"
        | "set_parent_session"
        | "set_permission_level"
        | "set_sandbox_policy"
        | "set_session_name"
        | "set_system_prompt"
        | "set_thinking_level"
        | "set_tools"
        | "switch_session"
        | "upsert_provider" => policy(STORAGE_TIMEOUT, RetryPolicy::Never, ExecutionKind::Bounded),
        _ => return None,
    };
    Some(value)
}

/// Wrap one unary command with its command-specific gRPC deadline.
pub fn request_with_timeout(command: RpcCommand) -> Request<RpcCommand> {
    let timeout = if command.r#type == "shell" && command.shell_timeout_ms > 0 {
        // Mirror the server's 5s..30min clamp and retain transport headroom.
        Duration::from_millis(command.shell_timeout_ms.clamp(5_000, 30 * 60 * 1000) + 5_000)
    } else {
        command_policy(&command.r#type)
            .map(|policy| policy.timeout)
            // Unknown commands are rejected immediately by the Agent. Keep a
            // finite boundary for malformed/out-of-tree callers nonetheless.
            .unwrap_or(FAST_TIMEOUT)
    };
    let mut request = Request::new(command);
    request.set_timeout(timeout);
    request
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_declared_command_has_an_explicit_policy() {
        for command in KNOWN_COMMANDS {
            assert!(
                command_policy(command).is_some(),
                "missing policy for {command}"
            );
        }
    }

    #[test]
    fn cli_adapter_discovery_is_bounded_and_never_retried() {
        for command in ["agy_adapter", "codex_adapter", "opencode_adapter"] {
            let p = command_policy(command).unwrap();
            assert_eq!(p.timeout, NETWORK_TIMEOUT);
            assert_eq!(p.retry, RetryPolicy::Never);
            assert_eq!(p.execution, ExecutionKind::Bounded);
        }
    }

    #[test]
    fn history_recall_is_bounded_and_read_only() {
        for name in [
            "search_session_history",
            "search_all_session_history",
            "get_session_history_entry",
        ] {
            let p = command_policy(name).unwrap();
            assert_eq!(p.timeout, STORAGE_TIMEOUT);
            assert_eq!(p.retry, RetryPolicy::SafeRead);
            assert_eq!(p.execution, ExecutionKind::Bounded);
        }
    }

    #[test]
    fn long_work_is_not_mistaken_for_a_long_unary_rpc() {
        assert_eq!(command_policy("compact").unwrap().timeout, CONTROL_TIMEOUT);
        assert_eq!(command_policy("shell").unwrap().timeout, SHELL_RPC_TIMEOUT);
        assert!(command_policy("unknown").is_none());
    }

    /// The journal report scans the table it reports on, so it is sized like the
    /// reclamation next to it rather than like a storage read: on a large store
    /// the 30 s storage deadline is not enough to answer its own question.
    #[test]
    fn journal_report_gets_the_maintenance_deadline() {
        let stats = command_policy("get_journal_stats").unwrap();
        assert_eq!(stats.timeout, MAINTENANCE_TIMEOUT);
        assert_eq!(stats.retry, RetryPolicy::SafeRead);
        assert_eq!(
            stats.timeout,
            command_policy("reclaim_run_journals").unwrap().timeout
        );
        // The cheapest reads must not follow it into the longer deadline.
        assert_eq!(
            command_policy("list_sessions").unwrap().timeout,
            STORAGE_TIMEOUT
        );
    }

    #[test]
    fn shell_deadline_tracks_clamped_execution_timeout() {
        for (requested, expected_seconds) in [(600_000, 605), (u64::MAX, 1805), (1, 10), (0, 125)] {
            let request = request_with_timeout(RpcCommand {
                r#type: "shell".into(),
                shell_timeout_ms: requested,
                ..Default::default()
            });
            let mut expected = Request::new(());
            expected.set_timeout(Duration::from_secs(expected_seconds));
            assert_eq!(
                request.metadata().get("grpc-timeout"),
                expected.metadata().get("grpc-timeout")
            );
        }
    }

    #[test]
    fn request_deadline_is_encoded_in_grpc_metadata() {
        let request = request_with_timeout(RpcCommand {
            r#type: "compact".to_string(),
            ..Default::default()
        });
        assert!(request.metadata().contains_key("grpc-timeout"));
    }
}
