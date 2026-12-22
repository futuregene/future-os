//! Run-lifecycle command handlers: prompt enqueue, cancellation, abort,
//! persistence recovery, and approval decisions.

use std::sync::Arc;

use crate::rpc::{
    AppState, ApprovalDecision, ApprovalDecisionStatus, RpcCommand, RpcResponse, ServerSession,
};

pub(crate) fn handle_prompt(
    state: &AppState,
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    if state
        .shutting_down
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return RpcResponse::build_fail(
            id,
            "prompt",
            "agent is shutting down; no new prompts accepted",
        );
    }
    // NOTE: `session` was already resolved by the session-scoped guard in the
    // dispatcher — re-fetching it here can never fail, so the old
    // "session does not exist" arm was unreachable dead code.
    let mut sess = session.write();
    if sess
        .history_reset_in_progress
        .load(std::sync::atomic::Ordering::Acquire)
    {
        return RpcResponse::build_fail_code(
            id,
            "prompt",
            "session_busy",
            "session history reset is in progress",
            serde_json::json!({"busy_reason":"history_reset","retryable":true}),
        );
    }
    let busy_policy = match crate::runtime::BusyPolicy::parse(&cmd.busy_policy) {
        Ok(policy) => policy,
        Err(error) => {
            return RpcResponse::build_fail_code(
                id,
                "prompt",
                "invalid_busy_policy",
                &error,
                serde_json::json!({
                    "provided": cmd.busy_policy,
                    "valid": crate::runtime::BusyPolicy::VALID_VALUES,
                }),
            );
        }
    };
    let client_request_id = if cmd.client_request_id.is_empty() {
        format!("request_{}", uuid::Uuid::new_v4().simple())
    } else {
        cmd.client_request_id.clone()
    };
    match sess.enqueue_prompt_with_model_context(
        crate::rpc::session_prompt::PromptText::new(&cmd.message, &cmd.model_context)
            .with_choice(cmd.choice.as_ref()),
        &cmd.images,
        &cmd.attachments,
        (!cmd.requested_run_id.is_empty()).then_some(cmd.requested_run_id.as_str()),
        &client_request_id,
        busy_policy,
    ) {
        Ok(ack) => {
            if crate::persistent::load(&sess.session_manager, &sess.session_id)
                .ok()
                .flatten()
                .is_some_and(|t| {
                    t.enabled
                        && matches!(
                            t.phase,
                            future_persistent::TaskPhase::Active
                                | future_persistent::TaskPhase::Waiting
                        )
                })
            {
                let cost = (*sess.cumulative_cost.lock() * 1_000_000.0)
                    .round()
                    .max(0.0) as i64;
                let _ = crate::persistent::bind_human_run(
                    &sess.session_manager,
                    &sess.session_id,
                    &ack.run_id,
                    cost,
                    &cmd.message,
                );
            }
            RpcResponse::ok(id, "prompt", serde_json::to_value(ack).unwrap_or_default())
        }
        Err(error) => {
            if let Some(queue_error) = error.downcast_ref::<crate::runtime::RunQueueError>() {
                let (code, details) = match queue_error {
                    crate::runtime::RunQueueError::DuplicateRequestConflict(_) => (
                        "duplicate_request_conflict",
                        serde_json::json!({"client_request_id": client_request_id}),
                    ),
                    crate::runtime::RunQueueError::QueueFull { limit }
                    | crate::runtime::RunQueueError::GlobalQueueFull { limit } => {
                        ("queue_full", serde_json::json!({"limit": limit}))
                    }
                    crate::runtime::RunQueueError::RequestTooLarge { actual, limit } => (
                        "request_too_large",
                        serde_json::json!({"actual_bytes": actual, "limit_bytes": limit}),
                    ),
                    crate::runtime::RunQueueError::QueueBytesExceeded { actual, limit }
                    | crate::runtime::RunQueueError::GlobalQueueBytesExceeded { actual, limit } => {
                        (
                            "queue_memory_limit",
                            serde_json::json!({"actual_bytes": actual, "limit_bytes": limit}),
                        )
                    }
                    crate::runtime::RunQueueError::Deleting => (
                        "deleting",
                        serde_json::json!({"session_id": cmd.session_id}),
                    ),
                    crate::runtime::RunQueueError::PersistenceUnavailable(reason) => (
                        "persistence_unavailable",
                        serde_json::json!({"reason": reason}),
                    ),
                    crate::runtime::RunQueueError::InvalidRunId(run_id) => {
                        ("invalid_run_id", serde_json::json!({"run_id": run_id}))
                    }
                    _ => ("scheduler_error", serde_json::json!({})),
                };
                RpcResponse::build_fail_code(id, "prompt", code, &queue_error.to_string(), details)
            } else {
                RpcResponse::build_fail(id, "prompt", &error.to_string())
            }
        }
    }
}

pub(crate) fn handle_release_queued_run(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    if cmd.run_id.is_empty() {
        return RpcResponse::build_fail_code(
            id,
            "release_queued_run",
            "run_not_held",
            "run_id is required",
            serde_json::json!({}),
        );
    }
    match session.write().release_queued_run(&cmd.run_id) {
        Ok(()) => RpcResponse::ok(
            id,
            "release_queued_run",
            serde_json::json!({ "run_id": cmd.run_id, "state": "released" }),
        ),
        Err(error) => RpcResponse::build_fail_code(
            id,
            "release_queued_run",
            "run_not_held",
            &error.to_string(),
            serde_json::json!({"run_id": cmd.run_id}),
        ),
    }
}

/// Correct one waiting prompt's words, in the place it already holds.
///
/// Not a cancel and a re-send: that would put the corrected message at the back
/// of a queue the reader ordered. An empty message is refused here rather than
/// treated as a deletion — the panel's own bin is what removes a row, and an
/// edit that quietly removed one would be a surprise, not a correction.
///
/// `cmd.attachments` are files the reader added to the row. They are appended to
/// what the prompt was accepted with, in the same write as the words, so adding a
/// photo to a waiting message keeps the row where it is instead of taking it out
/// and sending it again at the back of the queue.
pub(crate) fn handle_edit_queued_run(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    if cmd.run_id.is_empty() {
        return RpcResponse::build_fail_code(
            id,
            "edit_queued_run",
            "run_not_queued",
            "run_id is required",
            serde_json::json!({}),
        );
    }
    if cmd.message.trim().is_empty() && cmd.attachments.is_empty() && cmd.choice.is_none() {
        return RpcResponse::build_fail_code(
            id,
            "edit_queued_run",
            "empty_message",
            "a queued message needs some text; remove it instead",
            serde_json::json!({"run_id": cmd.run_id}),
        );
    }
    match session.write().edit_queued_run_with_attachments(
        &cmd.run_id,
        &cmd.message,
        cmd.choice.clone(),
        cmd.attachments.clone(),
    ) {
        Ok(()) => RpcResponse::ok(
            id,
            "edit_queued_run",
            serde_json::json!({ "run_id": cmd.run_id, "state": "queued" }),
        ),
        Err(error) => match error.downcast_ref::<crate::runtime::RunQueueError>() {
            Some(crate::runtime::RunQueueError::RequestTooLarge { actual, limit }) => {
                RpcResponse::build_fail_code(
                    id,
                    "edit_queued_run",
                    "request_too_large",
                    &error.to_string(),
                    serde_json::json!({"actual_bytes": actual, "limit_bytes": limit}),
                )
            }
            Some(
                crate::runtime::RunQueueError::QueueBytesExceeded { actual, limit }
                | crate::runtime::RunQueueError::GlobalQueueBytesExceeded { actual, limit },
            ) => RpcResponse::build_fail_code(
                id,
                "edit_queued_run",
                "queue_memory_limit",
                &error.to_string(),
                serde_json::json!({"actual_bytes": actual, "limit_bytes": limit}),
            ),
            Some(crate::runtime::RunQueueError::RunNotQueued(_)) => RpcResponse::build_fail_code(
                id,
                "edit_queued_run",
                "run_not_queued",
                &error.to_string(),
                serde_json::json!({"run_id": cmd.run_id}),
            ),
            _ => RpcResponse::build_fail(id, "edit_queued_run", &error.to_string()),
        },
    }
}

pub(crate) fn handle_cancel_queued_run(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    if cmd.run_id.is_empty() {
        return RpcResponse::build_fail_code(
            id,
            "cancel_queued_run",
            "run_not_queued",
            "run_id is required",
            serde_json::json!({}),
        );
    }
    match session.write().cancel_queued_run(
        &cmd.run_id,
        crate::runtime::QueuedCancellationReason::Cancelled,
    ) {
        Ok(cancelled) => RpcResponse::ok(
            id,
            "cancel_queued_run",
            serde_json::json!({
                "run_id": cancelled.run_id,
                "run_sequence": cancelled.run_sequence,
                "state": "cancelled",
                "reason": "cancelled",
            }),
        ),
        Err(error) => RpcResponse::build_fail_code(
            id,
            "cancel_queued_run",
            "run_not_queued",
            &error.to_string(),
            serde_json::json!({"run_id": cmd.run_id}),
        ),
    }
}

pub(crate) fn handle_prune_run_events(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    if cmd.run_id.is_empty()
        || !cmd
            .run_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return RpcResponse::build_fail_code(
            id,
            "prune_run_events",
            "invalid_run_id",
            "run_id is required and must be a safe identifier",
            serde_json::json!({"run_id": cmd.run_id}),
        );
    }
    let session = session.read();
    if session
        .scheduler
        .active()
        .is_some_and(|(active, _)| active.run_id == cmd.run_id)
    {
        return RpcResponse::build_fail_code(
            id,
            "prune_run_events",
            "run_active",
            "cannot prune the journal of an active run",
            serde_json::json!({"run_id": cmd.run_id}),
        );
    }
    match session
        .session_manager
        .storage()
        .and_then(|store| store.prune_events(&cmd.session_id, &cmd.run_id))
    {
        Ok(()) => RpcResponse::ok(id, "prune_run_events", serde_json::json!({"pruned": true})),
        Err(error) => RpcResponse::build_fail_code(
            id,
            "prune_run_events",
            "prune_failed",
            &error.to_string(),
            serde_json::json!({"run_id": cmd.run_id, "retryable": true}),
        ),
    }
}

pub(crate) fn handle_abort_session(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    id: &str,
) -> String {
    let (active_run_id, cancelled) = {
        let mut sess = session.write();
        let cancelled =
            sess.cancel_all_queued_runs(crate::runtime::QueuedCancellationReason::Cancelled);
        let active_run_id = sess.runtime.snapshot().map(|active| active.run_id);
        if let Some(run_id) = active_run_id.as_deref() {
            if let Err(error) = sess.abort_run(Some(run_id)) {
                return RpcResponse::build_fail(id, "abort_session", &error.to_string());
            }
        }
        (active_run_id, cancelled)
    };
    RpcResponse::ok(
        id,
        "abort_session",
        serde_json::json!({
            "active_run_id": active_run_id,
            "queued_cancelled": cancelled.len(),
            "state": "cancelling",
        }),
    )
}

pub(crate) fn handle_retry_persistence(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    id: &str,
) -> String {
    match session.write().recover_persistence_degraded() {
        Ok(lease) => RpcResponse::ok(
            id,
            "retry_persistence",
            serde_json::json!({
                "run_id": lease.run_id,
                "state": "interrupted",
                "recovered": true,
            }),
        ),
        Err(error) => RpcResponse::build_fail_code(
            id,
            "retry_persistence",
            "persistence_recovery_failed",
            &error.to_string(),
            serde_json::json!({}),
        ),
    }
}

pub(crate) fn handle_recover_session(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    id: &str,
) -> String {
    match session.write().recover_session_journal() {
        Ok(report) => RpcResponse::ok(id, "recover_session", report),
        Err(error) => RpcResponse::build_fail_code(
            id,
            "recover_session",
            "session_recovery_failed",
            &error.to_string(),
            serde_json::json!({"retryable": true}),
        ),
    }
}

pub(crate) fn handle_abort(
    state: &AppState,
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    // abort() only needs &self — take a read lock so a concurrent
    // reader (get_state polling) can never make the abort a no-op,
    // which a failed try_write() silently did.
    let abort_result = {
        let sess = session.read();
        tracing::info!(
            session_id = %sess.session_id,
            requested_run_id = %cmd.run_id,
            source = "rpc_abort",
            "session abort requested by RPC client"
        );
        let result = sess.abort_run((!cmd.run_id.is_empty()).then_some(cmd.run_id.as_str()));
        if result.is_ok() {
            // Keep the session lock through approval cancellation: the
            // scheduler requires its write lock to activate a follow-up run.
            // Releasing here could cancel that next client's new approvals.
            state.approval_gate.cancel_session(
                &sess.session_id,
                "Cancelled because the run was terminated.",
            );
        }
        result
    };
    if let Err(error) = abort_result {
        return RpcResponse::build_fail(id, "abort", &error.to_string());
    }
    RpcResponse::ok(id, "abort", serde_json::json!({"run_id": cmd.run_id}))
}

pub(crate) fn handle_approval_decision(state: &AppState, cmd: &RpcCommand, id: &str) -> String {
    let (approved, status) = match cmd.mode.as_str() {
        "approved" => (true, ApprovalDecisionStatus::Approved),
        "rejected" => (false, ApprovalDecisionStatus::Rejected),
        "cancelled" => (false, ApprovalDecisionStatus::Cancelled),
        _ => {
            return RpcResponse::build_fail(
                id,
                "approval_decision",
                "mode must be approved, rejected, or cancelled",
            );
        }
    };
    match state.approval_gate.decide(
        &cmd.entry_id,
        &cmd.session_id,
        ApprovalDecision {
            approved,
            note: cmd.message.clone(),
            status,
        },
    ) {
        Ok(()) => RpcResponse::ok(
            id,
            "approval_decision",
            serde_json::json!({"approvalRequestId": cmd.entry_id, "status": cmd.mode}),
        ),
        Err(error) => RpcResponse::build_fail(id, "approval_decision", &error),
    }
}

pub(crate) fn handle_abort_retry(
    state: &AppState,
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    id: &str,
) -> String {
    let session_id = {
        let sess = session.read();
        if let Err(error) = sess.abort_run(None) {
            return RpcResponse::build_fail(id, "abort_retry", &error.to_string());
        }
        sess.session_id.clone()
    };
    state
        .approval_gate
        .cancel_session(&session_id, "Cancelled because the run was terminated.");
    RpcResponse::ok(id, "abort_retry", serde_json::json!({}))
}

pub(crate) fn handle_persistent_get(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    id: &str,
) -> String {
    let sess = session.read();
    match crate::persistent::snapshot(&sess.session_manager, &sess.session_id) {
        Ok(value) => RpcResponse::ok(id, "persistent_get", value),
        Err(error) => RpcResponse::build_fail(id, "persistent_get", &error.to_string()),
    }
}

pub(crate) fn handle_persistent_control(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    let payload: serde_json::Value =
        serde_json::from_str(&cmd.message).unwrap_or(serde_json::json!({}));
    let mut sess = session.write();
    match crate::persistent::handle_control(&mut sess, payload) {
        Ok(value) => RpcResponse::ok(id, "persistent_control", value),
        Err(error) => RpcResponse::build_fail_code(
            id,
            "persistent_control",
            if error.to_string().starts_with("conflict") {
                "conflict"
            } else {
                "persistent_error"
            },
            &error.to_string(),
            serde_json::json!({}),
        ),
    }
}
