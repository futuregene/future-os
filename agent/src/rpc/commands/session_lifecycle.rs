//! Session lifecycle handlers: create/list/switch/delete/fork/clone, plus the
//! session-entry and command/skill listing endpoints.

use std::sync::Arc;

use crate::rpc::{AppState, RpcCommand, RpcResponse, ServerSession, SseBroadcaster};

/// Longest parent chain a session may sit under, counted in edges from a root:
/// 0 is a root, 1 is a sub-session of a root. A session already at the limit
/// cannot become anyone's parent, which is what stops a sub-session from
/// starting its own.
///
/// One jump, not a tree. Every hop re-summarises the hop below it, so the
/// session that asked for the work can no longer check the answer against what
/// it asked for; past one jump delegation stops being verifiable and becomes
/// work that merely appears to have been done. Each level also multiplies the
/// spend and moves anything waiting on an approval one level further from
/// whoever could answer it.
///
/// A user can move a session out of this chain deliberately (`future session
/// set <id> --parent ""`); the guard only stops an agent from extending it on
/// its own.
pub(crate) const MAX_SUBSESSION_DEPTH: u32 = 1;

/// How deep `id` sits in the parent chain, in edges from a root.
///
/// The live sessions are consulted first: a session created with a parent has
/// one long before it first persists anything, and reading only the store would
/// miss it. The walk stops one step past the limit — enough for any caller to
/// compare against it — so a corrupt or cyclic chain cannot loop here.
pub(crate) fn subsession_depth(state: &AppState, id: &str) -> u32 {
    let mut depth = 0;
    let mut cursor = id.to_owned();
    while depth <= MAX_SUBSESSION_DEPTH {
        // The map's read lock is released at the end of this statement, so the
        // store lookup below never runs while every session is blocked on it.
        let live = state
            .sessions
            .read()
            .get(&cursor)
            .map(|session| session.read().parent_session_id.clone());
        let parent = match live {
            Some(parent) => parent,
            None => state
                .session_manager
                .parent_session_id(&cursor)
                .ok()
                .flatten()
                .unwrap_or_default(),
        };
        if parent.is_empty() {
            break;
        }
        depth += 1;
        cursor = parent;
    }
    depth
}

/// The failure message for a parent that would put a session past the limit,
/// or `None` when `parent` may take one.
///
/// `parent` need not exist: whether the caller wants an unknown parent rejected
/// is the caller's check, not this one's.
pub(crate) fn reject_deep_parent(state: &AppState, parent: &str) -> Option<String> {
    let depth = subsession_depth(state, parent);
    (depth >= MAX_SUBSESSION_DEPTH).then(|| {
        format!(
            "a session that already has a parent cannot be one: {parent} sits at \
             depth {depth} of {MAX_SUBSESSION_DEPTH}"
        )
    })
}

/// The tool permission a session is running with, or `None` when it is not
/// loaded.
///
/// Permission is runtime state (it is not written to `session_info`), so a
/// session that is only on disk has no level to read; callers fall back to the
/// settings default rather than inventing one.
fn live_permission_level(state: &AppState, session_id: &str) -> Option<String> {
    state
        .sessions
        .read()
        .get(session_id)
        .map(|session| session.read().get_permission_level().to_string())
}

pub(crate) fn cmd_storage_health(state: &AppState, id: &str) -> String {
    match state.session_manager.storage_health() {
        Ok(data) => RpcResponse::ok(id, "get_storage_health", data),
        Err(error) => RpcResponse::build_fail(id, "get_storage_health", &error.to_string()),
    }
}

/// Metadata-only capability preflight; do not load or create a conversation.
pub(crate) fn cmd_session_storage_format(state: &AppState, cmd: &RpcCommand, id: &str) -> String {
    let result = (|| -> anyhow::Result<serde_json::Value> {
        let store = state.session_manager.storage()?;
        let session = cmd.session_id.clone();
        let (exists, format) = store.db.read(move |db| {
            let tx = db.transaction()?;
            let session=crate::session::identity::BoundIdentity::session(&tx,&session)?;
            let exists: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM sessions s WHERE s.id=?1 AND NOT EXISTS(SELECT 1 FROM session_tombstones t WHERE t.session_id=s.id))", [&session], |row| row.get(0))?;
            let format = crate::session::content::format(&tx, &session)?;
            tx.commit()?;
            Ok((exists, format))
        })?;
        Ok(serde_json::json!({"exists":exists,"format":format,
            "new_session_format":crate::session::content::NEW_SESSION_FORMAT}))
    })();
    match result {
        Ok(data) => RpcResponse::ok(id, "get_session_storage_format", data),
        Err(error) => RpcResponse::build_fail(id, "get_session_storage_format", &error.to_string()),
    }
}

/// Database-wide run-journal cost and reclamation evidence. Sessionless on
/// purpose: the journal spans every session, and the question it answers ("is
/// this database growing?") is not about one conversation.
pub(crate) fn cmd_journal_stats(state: &AppState, id: &str) -> String {
    let result = state
        .session_manager
        .storage()
        .and_then(|store| store.journal_stats());
    match result {
        Ok(data) => RpcResponse::ok(id, "get_journal_stats", data),
        Err(error) => RpcResponse::build_fail(id, "get_journal_stats", &error.to_string()),
    }
}

/// One bounded step of the explicit reclaim sweep. `custom_instructions`
/// carries `dryRun` (any other value is rejected rather than guessed at, since
/// this command deletes rows), so the CLI controls it without a new field.
pub(crate) fn cmd_reclaim_run_journals(state: &AppState, cmd: &RpcCommand, id: &str) -> String {
    let dry_run = match cmd.custom_instructions.as_str() {
        "" => false,
        "dryRun" => true,
        _ => {
            return RpcResponse::build_fail_code(
                id,
                "reclaim_run_journals",
                "invalid_request",
                "reclaim_run_journals accepts only the `dryRun` mode marker",
                serde_json::json!({}),
            )
        }
    };
    let result = state.session_manager.storage().and_then(|store| {
        store.reclaim_settled_journals(crate::session::journal_reclaim::SWEEP_WORK_BUDGET, dry_run)
    });
    match result {
        Ok(data) => RpcResponse::ok(id, "reclaim_run_journals", data),
        Err(error) => RpcResponse::build_fail(id, "reclaim_run_journals", &error.to_string()),
    }
}

pub(crate) fn cmd_session_presence(state: &AppState, cmd: &RpcCommand, id: &str) -> String {
    match state
        .session_manager
        .session_presence_snapshot(&cmd.session_ids, cmd.mode == crate::rpc::council::ANSWER_V1)
    {
        Ok(data) => RpcResponse::ok(id, "get_session_presence", data),
        Err(error) => RpcResponse::build_fail(id, "get_session_presence", &error.to_string()),
    }
}

pub(crate) fn cmd_shutdown(state: &AppState, id: &str) -> String {
    state
        .shutting_down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    RpcResponse::ok(
        id,
        "shutdown",
        serde_json::json!({"shutting_down": true, "note": "Existing runs continue; new prompts are rejected."}),
    )
}

pub(crate) fn cmd_list_sessions(state: &AppState, cmd: &RpcCommand, id: &str) -> String {
    // Propagate enumeration errors instead of coercing them to an empty list.
    // A directory that is momentarily unreadable must NOT be reported as "the
    // agent has zero sessions" — clients that reconcile their own mirrors
    // against this list (GUI orphan cleanup) would treat every known thread as
    // deleted and hard-delete them. Failure lets callers distinguish "could not
    // enumerate" (skip / retry) from "genuinely empty".
    let summaries = match state.session_manager.list_all() {
        Ok(summaries) => summaries,
        Err(error) => {
            return RpcResponse::build_fail(
                id,
                "list_sessions",
                &format!("failed to enumerate sessions: {error}"),
            );
        }
    };
    // Scope by the caller's cwd when provided (empty = all sessions).
    let cwd_filter = cmd.cwd.trim().to_string();

    // Flags have their own short-lived registry lock. A command waiting for
    // SQLite may hold ServerSession's write lock for seconds.
    let active_flags = state.control_plane.streaming_snapshot();

    // One canonical contract shared by every client.
    let fusion_children = crate::fusion::child_sessions();
    let sessions: Vec<serde_json::Value> = summaries
        .into_iter()
        // Fusion children are addressable for replay but not user conversations.
        .filter(|s| !fusion_children.contains(&s.id))
        .filter(|s| cwd_filter.is_empty() || s.cwd == cwd_filter)
        .map(|s| {
            let is_streaming = active_flags.get(&s.id).copied().unwrap_or(false);
            serde_json::to_value(crate::rpc::payloads::SessionSummaryPayload {
                id: s.id,
                session_name: s.name,
                model: s.model,
                cwd: s.cwd,
                updated_at_ms: s.updated_at.timestamp_millis(),
                created_at_ms: s.created_at.timestamp_millis(),
                parent_session_id: (!s.parent_session_id.is_empty()).then_some(s.parent_session_id),
                first_message: s.first_message,
                query_count: s.query_count,
                is_streaming,
            })
            .expect("serializable session summary")
        })
        .collect();
    RpcResponse::ok(
        id,
        "list_sessions",
        serde_json::json!({"sessions": sessions}),
    )
}

/// Enumeration of session ids by FILENAME ONLY — no file contents are read.
///
/// This is the reconciliation-safe variant of `list_sessions`: a session whose
/// JSONL is momentarily unreadable, truncated, or corrupt still exists on disk
/// and so is still reported as live here. Clients that reconcile their own
/// mirrors against this list (the GUI's orphan-thread cleanup) can never
/// mistake a transient read failure for a deleted session and hard-delete
/// local state. Only a genuine directory-listing error fails the command.
pub(crate) fn cmd_list_session_ids(state: &AppState, id: &str) -> String {
    let ids = match state.session_manager.list_ids() {
        Ok(ids) => ids,
        Err(error) => {
            return RpcResponse::build_fail(
                id,
                "list_session_ids",
                &format!("failed to enumerate session files: {error}"),
            );
        }
    };
    RpcResponse::ok(id, "list_session_ids", serde_json::json!({ "ids": ids }))
}

/// Lightweight streaming-status query: scans ONLY the in-memory session map
/// (hydrated sessions) — never touches disk and never hydrates.  A session
/// that isn't in the map can't be streaming (runs are always started through
/// a hydrated ServerSession), so this is the exact set of active runs.
pub(crate) fn cmd_list_streaming_sessions(state: &AppState, id: &str) -> String {
    let flags = state.control_plane.streaming_snapshot();
    let ids: Vec<String> = state
        .sessions
        .read()
        .keys()
        .filter(|id| flags.get(*id).copied().unwrap_or(false))
        .cloned()
        .collect();
    RpcResponse::ok(
        id,
        "list_streaming_sessions",
        serde_json::json!({"sessionIds": ids}),
    )
}

/// Bind a client to an existing session.  Sessions are equal peers, so
/// "switching" just means resolving (and hydrating) the target — the client
/// addresses it by id from then on.
pub(crate) fn cmd_switch_session(state: &AppState, cmd: &RpcCommand, id: &str) -> String {
    if cmd.session_id.is_empty() {
        return RpcResponse::build_fail(
            id,
            "switch_session",
            "No session selected. Choose a session from the list to switch to.",
        );
    }
    match state.try_get_session(&cmd.session_id) {
        Ok(Some(_)) => RpcResponse::ok(
            id,
            "switch_session",
            serde_json::json!({"cancelled": false}),
        ),
        Ok(None) => RpcResponse::build_fail(
            id,
            "switch_session",
            &format!("session `{}` not found", cmd.session_id),
        ),
        Err(error) => RpcResponse::build_fail_code(
            id,
            "switch_session",
            "session_storage_unavailable",
            &format!("unable to load session: {error:#}"),
            serde_json::json!({"retryable": true}),
        ),
    }
}

pub(crate) fn cmd_delete_session(state: &AppState, cmd: &RpcCommand, id: &str) -> String {
    if cmd.session_id.is_empty() {
        return RpcResponse::build_fail(
            id,
            "delete_session",
            "No session selected to delete. Choose a session first.",
        );
    }
    let result = delete_sessions(state, std::slice::from_ref(&cmd.session_id))
        .pop()
        .expect("single deletion has one outcome");
    if result.deleted {
        RpcResponse::ok(id, "delete_session", serde_json::json!({"deleted": true}))
    } else {
        RpcResponse::build_fail_code(
            id,
            "delete_session",
            &result.error_code,
            &result.error,
            result.error_data,
        )
    }
}

pub(crate) fn cmd_delete_sessions(state: &AppState, cmd: &RpcCommand, id: &str) -> String {
    use future_rpc::session_deletion::{DeleteSessionsResponse, MAX_DELETE_SESSIONS};
    let unique: std::collections::HashSet<_> = cmd.session_ids.iter().collect();
    if cmd.session_ids.is_empty()
        || cmd.session_ids.len() > MAX_DELETE_SESSIONS
        || unique.len() != cmd.session_ids.len()
        || cmd
            .session_ids
            .iter()
            .any(|session| session.trim().is_empty())
    {
        return RpcResponse::build_fail(
            id,
            "delete_sessions",
            "Provide 1..32 distinct, non-empty session IDs.",
        );
    }
    RpcResponse::ok(
        id,
        "delete_sessions",
        serde_json::to_value(DeleteSessionsResponse {
            results: delete_sessions(state, &cmd.session_ids),
        })
        .expect("serializable deletion outcomes"),
    )
}

fn deletion_failure(
    session_id: &str,
    code: &str,
    error: String,
    error_data: serde_json::Value,
) -> future_rpc::session_deletion::DeleteSessionResult {
    future_rpc::session_deletion::DeleteSessionResult {
        session_id: session_id.to_owned(),
        deleted: false,
        error_code: code.to_owned(),
        error,
        error_data,
    }
}

/// Fusion refuses a deletion for two reasons that need different answers.
/// Child runs still stopping are `session_busy`: wait for them, then retry.
/// A store that cannot be read is not busy — retrying cannot make a failing
/// `open` succeed — so it keeps the storage layer's identity as
/// `delete_failed`, carrying the numbers the layer below reported.
///
/// Measured under `ulimit -n 256` (bash sets the hard limit as well, so the
/// suite's descriptor raise cannot lift it): the full lib suite drove the
/// process to its descriptor ceiling, this cleanup failed to open `fusion.db`,
/// and the client was told `session_busy` for a deletion no retry could make
/// succeed.
fn fusion_cleanup_failure(
    session_id: &str,
    error: &anyhow::Error,
) -> future_rpc::session_deletion::DeleteSessionResult {
    if let Some(stopping) = error.downcast_ref::<FusionChildrenStopping>() {
        return deletion_failure(
            session_id,
            "session_busy",
            stopping.to_string(),
            serde_json::json!({"retryable":true}),
        );
    }
    let errno = error.chain().find_map(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::raw_os_error)
    });
    // SQLite hides a descriptor ceiling behind `SQLITE_CANTOPEN`, with no
    // errno of its own, so the SQLite code travels beside it.
    let sqlite_code =
        error
            .chain()
            .find_map(|cause| match cause.downcast_ref::<rusqlite::Error>() {
                Some(rusqlite::Error::SqliteFailure(failure, _)) => Some(failure.extended_code),
                _ => None,
            });
    let mut message = format!("Fusion cleanup failed: {error:#}");
    if let Some(errno) = errno {
        message.push_str(&format!(" (errno {errno})"));
    }
    if let Some(code) = sqlite_code {
        message.push_str(&format!(" (sqlite code {code})"));
    }
    let mut data = serde_json::json!({"session_id": session_id, "retryable": true});
    if let Some(errno) = errno {
        data["errno"] = errno.into();
    }
    if let Some(code) = sqlite_code {
        data["sqlite_code"] = code.into();
    }
    deletion_failure(session_id, "delete_failed", message, data)
}

/// Child runs are still stopping, so the deletion is retryable rather than
/// failed: this is the one cleanup outcome that really is `session_busy`.
#[derive(Debug)]
struct FusionChildrenStopping;

impl std::fmt::Display for FusionChildrenStopping {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Fusion child runs are stopping; retry session deletion")
    }
}

impl std::error::Error for FusionChildrenStopping {}

/// Fence live writers before deleting; busy sessions retain their durable
/// outbox intent while the remaining sessions share one transaction/reclaim.
fn delete_sessions(
    state: &AppState,
    session_ids: &[String],
) -> Vec<future_rpc::session_deletion::DeleteSessionResult> {
    let mut results = Vec::with_capacity(session_ids.len());
    let mut ready = Vec::new();
    for session_id in session_ids {
        match prepare_session_delete(state, session_id) {
            Some(error) => results.push(error),
            None => {
                let cleanup = (|| -> anyhow::Result<()> {
                    let Ok(store) = future_fusion::Store::existing(&crate::utils::future_home())
                    else {
                        return Ok(());
                    };
                    for run in store.runs_for_parent(session_id)? {
                        store.cancel(&run.id)?;
                        let children = store
                            .steps(&run.id)?
                            .into_iter()
                            .map(|s| s.session_id)
                            .filter(|s| !s.is_empty())
                            .collect::<std::collections::HashSet<_>>()
                            .into_iter()
                            .collect::<Vec<_>>();
                        let deleted = delete_sessions(state, &children);
                        if !deleted.iter().all(|r| r.deleted) {
                            return Err(FusionChildrenStopping.into());
                        }
                    }
                    Ok(())
                })();
                match cleanup {
                    Ok(()) => ready.push(session_id.clone()),
                    Err(error) => results.push(fusion_cleanup_failure(session_id, &error)),
                }
            }
        }
    }
    if ready.is_empty() {
        return results;
    }
    match state.session_manager.delete_many(&ready) {
        Ok(()) => {
            let catalogue = state.session_manager.session_presence(&[]).ok();
            let database_id = catalogue
                .as_ref()
                .and_then(|data| data["databaseId"].as_str());
            for session_id in ready {
                state.sessions.write().remove(&session_id);
                crate::llm::forget_cli_session(&session_id);
                if let Ok(store) = future_fusion::Store::existing(&crate::utils::future_home()) {
                    if let Err(error) = store.purge_parent(&session_id) {
                        tracing::error!("Fusion retention cleanup failed: {error:#}");
                    }
                }
                // Publish only after the whole database transaction committed.
                state
                    .control_plane
                    .publish_session_deleted(&session_id, database_id);
                results.push(future_rpc::session_deletion::DeleteSessionResult {
                    session_id,
                    deleted: true,
                    error: String::new(),
                    error_code: String::new(),
                    error_data: serde_json::Value::Null,
                });
            }
        }
        Err(error) => {
            // Keep fenced sessions in memory when storage fails. A retry must
            // not hydrate partially deleted state or admit another prompt.
            for session_id in ready {
                results.push(deletion_failure(
                    &session_id,
                    "delete_failed",
                    error.to_string(),
                    serde_json::json!({"session_id": session_id, "retryable": true}),
                ));
            }
        }
    }
    results
}

fn prepare_session_delete(
    state: &AppState,
    session_id: &str,
) -> Option<future_rpc::session_deletion::DeleteSessionResult> {
    let live = state.sessions.read().get(session_id).cloned();
    if let Some(session) = live {
        if session
            .read()
            .compaction_in_progress
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Some(deletion_failure(
                session_id,
                "session_busy",
                "session context compaction is in progress".to_owned(),
                serde_json::json!({"busy_reason": "compaction", "retryable": true}),
            ));
        }
        let (active, cancelled_count) = {
            let mut session = session.write();
            if session
                .history_reset_in_progress
                .load(std::sync::atomic::Ordering::Acquire)
            {
                return Some(deletion_failure(
                    session_id,
                    "session_busy",
                    "session history reset is in progress".to_owned(),
                    serde_json::json!({"busy_reason":"history_reset","retryable":true}),
                ));
            }
            session.deleting = true;
            let cancelled = session
                .cancel_all_queued_runs(crate::runtime::QueuedCancellationReason::SessionDeleted);
            let active = session.runtime.snapshot();
            if let Some(active) = &active {
                let _ = session.runtime.request_abort(Some(&active.run_id));
            }
            (active, cancelled.len())
        };
        if let Some(active) = active.filter(|active| {
            session.read().runtime.has_owned_task()
                || !matches!(
                    active.phase,
                    crate::runtime::RunPhase::CancellationStuck
                        | crate::runtime::RunPhase::PersistenceDegraded
                )
        }) {
            return Some(deletion_failure(
                session_id,
                "deleting",
                "session deletion is waiting for the active run to stop; retry delete_session"
                    .to_owned(),
                serde_json::json!({"session_id": session_id, "active_run_id": active.run_id,
                    "queued_cancelled": cancelled_count, "retryable": true}),
            ));
        }
        session.read().stop_scheduler();
        session.read().runtime.stop_cancellation_timer();
        // Closing both ordered writers fences late broadcasts before deletion.
        let session = session.write();
        if let Err(error) = session.persistence.close() {
            return Some(deletion_failure(
                session_id,
                "delete_failed",
                format!("failed to close session persistence: {error}"),
                serde_json::json!({"session_id": session_id, "retryable": true}),
            ));
        }
        session.broadcaster.close_journal();
    }
    None
}

/// Load user entries of a session from disk (fork-point picker).  Reads the
/// file directly — no in-memory session required.
pub(crate) fn cmd_get_fork_messages(state: &AppState, cmd: &RpcCommand, id: &str) -> String {
    let user_entries: Vec<serde_json::Value> = state
        .session_manager
        .load(&cmd.session_id)
        .map(|s| {
            s.entries
                .iter()
                .filter(|e| e.entry_type == crate::session::ENTRY_TYPE_USER)
                .map(|e| {
                    let content_text = entry_text(e);
                    serde_json::json!({
                        "id": e.id,
                        "role": e.role,
                        "kind":"user",
                        "blocks": [{"kind":"text","text":content_text}],
                        "createdAtMs": e.timestamp.timestamp_millis(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    RpcResponse::ok(
        id,
        "get_fork_messages",
        serde_json::json!({"messages": user_entries}),
    )
}

/// The display text of a persisted entry: its first text block.
///
/// Later text blocks are the agent-injected attachment-path list, so only the
/// first one is what the reader typed or the model wrote. A pre-block-array
/// journal stored the content as a bare string, which is the fallback.
fn entry_text(entry: &crate::session::SessionEntry) -> String {
    entry
        .content
        .as_ref()
        .map(|content| {
            if let Some(blocks) = content.as_array() {
                blocks
                    .iter()
                    .filter_map(|block| block.get("text").and_then(serde_json::Value::as_str))
                    .next()
                    .unwrap_or("")
                    .to_string()
            } else {
                content.as_str().unwrap_or("").to_string()
            }
        })
        .unwrap_or_default()
}

/// Where a fork may end: the entries before this index.
///
/// A run owns everything from its `run_started` on. While one is in flight —
/// its start has no terminal after it — the entries it is still writing are not
/// fork points: there is no answer to branch *at* yet, and the only point of
/// that turn a fork can name is the prompt that started it, which sits before
/// the start.
fn fork_settled_end(entries: &[crate::session::SessionEntry]) -> usize {
    let last_started = entries
        .iter()
        .rposition(|entry| entry.entry_type == crate::session::ENTRY_TYPE_RUN_STARTED);
    let last_terminal = entries
        .iter()
        .rposition(|entry| entry.entry_type == crate::session::ENTRY_TYPE_RUN_TERMINAL);
    match (last_started, last_terminal) {
        (Some(started), terminal) if terminal.is_none_or(|terminal| started > terminal) => started,
        _ => entries.len(),
    }
}

/// Load the session's fork points — every question and every answer it has
/// persisted, in transcript order, each one a place a `/fork` can stop at.
///
/// `get_fork_messages` answers the older question ("which user turns can a fork
/// start from"), which is what `session forks` and the desktop's fork button
/// list. This one answers the surface's own picker: choose *any* message — the
/// reader's or the model's — and the child ends right after it. So assistant
/// entries are candidates too, and the ones still being written are left out
/// (see [`fork_settled_end`]).
///
/// Entries without text are not listed: a pure tool step, a compaction marker
/// or an attachment-only prompt has no line to show in the picker and is not a
/// place a reader means to stop at.
pub(crate) fn cmd_get_fork_entries(state: &AppState, cmd: &RpcCommand, id: &str) -> String {
    let entries: Vec<serde_json::Value> = state
        .session_manager
        .load(&cmd.session_id)
        .map(|session| {
            let end = fork_settled_end(&session.entries);
            session.entries[..end]
                .iter()
                .filter(|entry| {
                    matches!(
                        entry.entry_type.as_str(),
                        crate::session::ENTRY_TYPE_USER | crate::session::ENTRY_TYPE_ASSISTANT
                    )
                })
                .filter_map(|entry| {
                    let text = entry_text(entry);
                    if text.trim().is_empty() {
                        return None;
                    }
                    let role = if entry.entry_type == crate::session::ENTRY_TYPE_USER {
                        "user"
                    } else {
                        "assistant"
                    };
                    Some(serde_json::json!({
                        "id": entry.id,
                        "role": role,
                        "kind": role,
                        "blocks": [{"kind": "text", "text": text}],
                        "createdAtMs": entry.timestamp.timestamp_millis(),
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    RpcResponse::ok(
        id,
        "get_fork_entries",
        serde_json::json!({"entries": entries}),
    )
}

pub(crate) fn cmd_get_commands(id: &str) -> String {
    // Return commands from skills (similar to Go's extensions + prompts)
    let skills = crate::skills::discover_skills_cached(&crate::skills::global_skill_dirs());

    let mut commands: Vec<serde_json::Value> = skills
        .into_iter()
        .map(|s| {
            serde_json::json!({
                "name": s.name,
                "description": s.description,
                "nameZh": s.name_zh,
                "descriptionZh": s.description_zh,
                "source": "skill"
            })
        })
        .collect();
    commands.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .cmp(b["name"].as_str().unwrap_or(""))
    });

    RpcResponse::ok(
        id,
        "get_commands",
        serde_json::json!({"commands": commands}),
    )
}

pub(crate) fn cmd_new_session(state: &AppState, cmd: &RpcCommand, id: &str) -> String {
    let creation_started = std::time::Instant::now();
    let mut stage_started = creation_started;
    // Create a new session with shared agent_loop, preserving model/thinking
    // Use TUI-provided cwd if available, otherwise default workspace.
    // Trim trailing whitespace / separators so the saved cwd doesn't
    // produce a phantom workspace name (e.g. "project/ " → name " ").
    let session_cwd = if !cmd.cwd.is_empty() {
        crate::utils::normalize_cwd(&cmd.cwd)
    } else {
        crate::rpc::session::default_workspace()
    };
    // No active/default session to inherit from — everything comes from
    // AppState-level singletons and the loop template.  The fresh loop is
    // minted from the template (never used for runs), so creation succeeds
    // even while every existing session is mid-stream.
    let broadcaster = Arc::new(SseBroadcaster::new());
    let approval_gate = state.approval_gate.clone();
    // Reuse the AppState's session manager rather than minting a new one via
    // `Manager::default_for`: the session store is a single flat directory
    // (`default_session_dir` ignores its cwd argument), so both point at the
    // same place in production — and reusing keeps tests (whose AppState uses
    // an isolated temp dir) from writing into the real session store.
    let session_manager = state.session_manager.clone();
    let inherit_model = state.loop_template.model.clone();

    let fresh_loop = state.loop_template.independent_copy();

    let new_session_id = if cmd.session_id.is_empty() {
        crate::utils::generate_id()
    } else {
        cmd.session_id.clone()
    };

    // If this session ID already exists on disk (e.g. a forked session),
    // load the existing entries and restore them after creating the session.
    let existing_entries = match session_manager.contains(&new_session_id) {
        Ok(false) => None,
        Ok(true) => match session_manager.load(&new_session_id) {
            Ok(session) => Some((session.entries, session.model)),
            Err(error) => {
                return RpcResponse::build_fail_code(
                    id,
                    "new_session",
                    "session_storage_unavailable",
                    &format!("Unable to load existing session: {error:#}"),
                    serde_json::json!({"sessionId": new_session_id}),
                );
            }
        },
        Err(error) => {
            return RpcResponse::build_fail_code(
                id,
                "new_session",
                "session_storage_unavailable",
                &format!("Unable to inspect session storage: {error:#}"),
                serde_json::json!({"sessionId": new_session_id}),
            );
        }
    };
    let is_new = existing_entries.is_none();
    tracing::debug!(
        event = "new_session_stage",
        stage = "inspect_storage",
        session_id = new_session_id,
        elapsed_ms = stage_started.elapsed().as_millis() as u64
    );
    stage_started = std::time::Instant::now();

    let nfs_creation = is_new
        && session_manager
            .storage()
            .is_ok_and(|store| store.db.is_nfs());
    let constructor = if nfs_creation {
        ServerSession::new_for_creation
    } else {
        ServerSession::new_with_queue_budget
    };
    let mut new_sess = constructor(
        new_session_id.clone(),
        Arc::new(tokio::sync::RwLock::new(fresh_loop)),
        session_manager.clone(),
        &session_cwd,
        broadcaster,
        approval_gate,
        state.model_registry.clone(),
        state.queue_budget.clone(),
    );
    tracing::debug!(
        event = "new_session_stage",
        stage = "bind_journal",
        session_id = new_session_id,
        elapsed_ms = stage_started.elapsed().as_millis() as u64
    );
    stage_started = std::time::Instant::now();
    // Resolve the default model from the cached registry (not inherited from
    // the active session) so that CLI one-shot runs always start from the
    // preferred default.  GUI/TUI explicitly set model_id on the command,
    // which overrides this below.
    let default_model = crate::models::get_default_model_with(&state.model_registry.read())
        .unwrap_or_else(|| inherit_model.clone());
    // Apply via set_model: it records the canonical identity and installs an
    // identity-only client that resolves the authoritative provider/model
    // snapshot for each request. A bare `loop_.model = bare_id` would retain
    // the template's static startup client.
    // Install the dynamic client once, after command/disk overrides below.
    new_sess.model = default_model;
    // Start new sessions at the product default thinking level, NOT at some
    // remembered preference: `DEFAULT_THINKING_LEVEL` is `"default"`, i.e. send
    // no thinking/effort parameter and let the provider decide. Clients that
    // want a level (GUI/TUI pickers, `future goal run` when it inherits the
    // supervisor's configuration) set it explicitly on this command or through
    // `set_thinking_level` right after.
    new_sess.thinking_level =
        new_sess.normalize_thinking_level(crate::rpc::session::DEFAULT_THINKING_LEVEL);

    // Apply user settings (previously applied only to the startup "default
    // session" — with sessions as equal peers, every new session gets them).
    let settings_path = std::path::PathBuf::from(crate::models::settings_path());
    if let Ok(settings) = crate::config::load_settings(&settings_path) {
        if !settings.default_permission_level.is_empty() {
            new_sess.set_permission_level(&settings.default_permission_level);
        }
        new_sess.set_auto_compaction(settings.compaction_enabled());
        new_sess.set_auto_retry(settings.retry_enabled());
        new_sess.set_output_continuation(settings.output_continuation_enabled());
    }

    // Default created_by to "tui" for sessions created without explicit
    // source info (e.g. TUI, channels); clients pass their identity via the
    // typed created_by field.
    new_sess.created_by = "tui".to_string();
    if !cmd.parent_session.is_empty() {
        // Lineage is also what stops a sub-session from starting its own: the
        // refusal happens here rather than only in the prompt, because a prompt
        // can be talked around and this cannot.
        if let Some(error) = reject_deep_parent(state, &cmd.parent_session) {
            return RpcResponse::build_fail(id, "new_session", &error);
        }
        new_sess.parent_session_id = cmd.parent_session.clone();
        // A sub-session must not outrank the session that created it. The
        // settings default applied above is `all` unless the user changed it,
        // so a parent running approval-gated (`workspace`) or with its tools
        // denied (`none`) that delegates would otherwise mint a child with more
        // tool access than the parent has — the user's gate bypassed by the act
        // of splitting the work. The parent is necessarily live (it is the one
        // running the command), so its level is readable; a parent that is only
        // on disk has no recorded level to inherit, because permission is
        // runtime state rather than part of `session_info`.
        if let Some(level) = live_permission_level(state, &cmd.parent_session) {
            new_sess.set_permission_level(&level);
        }
    }

    // Session provenance: typed created_by/source_meta fields first.
    if !cmd.created_by.is_empty() {
        new_sess.created_by = cmd.created_by.clone();
    }
    new_sess.creator_id = cmd.creator_id.clone();
    if !cmd.source_meta.is_empty() {
        if let Ok(meta) = serde_json::from_str::<serde_json::Value>(&cmd.source_meta) {
            new_sess.source_meta = meta;
        }
    }
    // Legacy fallback: old clients smuggle {"createdBy":...,"sourceMeta":...}
    // JSON through custom_instructions (which belongs to the compact command).
    if new_sess.created_by == "tui" && !cmd.custom_instructions.is_empty() {
        if let Ok(meta) = serde_json::from_str::<serde_json::Value>(&cmd.custom_instructions) {
            if let Some(src) = meta
                .get("createdBy")
                .or_else(|| meta.get("source"))
                .and_then(|v| v.as_str())
            {
                new_sess.created_by = src.to_string();
            }
            if new_sess.source_meta.is_null() {
                if let Some(m) = meta.get("sourceMeta").or_else(|| meta.get("meta")) {
                    new_sess.source_meta = m.clone();
                }
            }
        }
    }
    // Apply model and thinking level from the command if provided
    // (client sends these during session creation so the session
    // starts with the user's selection, without needing a separate
    // set_model/set_thinking_level RPC).
    if !cmd.model_id.is_empty() {
        new_sess.model = cmd.model_id.clone();
    }
    if !cmd.level.is_empty() {
        new_sess.thinking_level = new_sess.normalize_thinking_level(&cmd.level);
    }

    // Initial persistent system-prompt append segment (same storage as
    // `append_system_prompt`). Carried on the generic `system_prompt` field:
    // `new_session` has no other use for it, and reusing it keeps a session
    // created with rules and one that sets them right after creation on the
    // same path.
    if !cmd.system_prompt.is_empty() {
        new_sess.set_append_system_prompt(&cmd.system_prompt);
    }

    // Automation-minted sessions (goal control plane, channels) may pass an
    // initial human-readable title in `name` (same proto field as
    // set_session_name). Empty name keeps the default — the name stays empty
    // until the user renames or a client derives one from the first message.
    if !cmd.name.is_empty() {
        new_sess.set_session_name(&cmd.name);
    }

    // Restore entries from a pre-existing session (forked or persisted).
    if let Some((entries, disk_model)) = existing_entries {
        // Gate image re-hydration on the model that will actually run
        // (disk model wins over the command's default).
        let effective_model = if disk_model.is_empty() {
            new_sess.model.clone()
        } else {
            disk_model.clone()
        };
        let supports_images = state
            .model_registry
            .read()
            .request_model_input_modalities(&effective_model);
        let mut msgs = new_sess.messages.write();
        *msgs = crate::session::entries_to_agent_messages(&entries, supports_images);
        if !disk_model.is_empty() {
            new_sess.model = disk_model.clone();
        }
    }

    // Sync the final session model into the fresh agent loop (may differ
    // from the default model set above due to cmd.model_id or disk_model
    // overrides).
    if let Err(e) = new_sess.set_model(&new_sess.model.clone()) {
        tracing::warn!("[new_session] could not sync agent loop model: {e}");
    }

    tracing::debug!(
        event = "new_session_stage",
        stage = "configure",
        session_id = new_session_id,
        elapsed_ms = stage_started.elapsed().as_millis() as u64
    );
    stage_started = std::time::Instant::now();
    // Commit a new session before announcing it or returning its identity.
    // Journal binding only reserves a revision=-1 row; clients verify the
    // durable catalogue before the first prompt, so waiting until that prompt
    // to save the transcript would make every fresh session look missing.
    if is_new {
        let info = crate::session::SessionEntry::session_info(
            serde_json::json!({
                "cwd": new_sess.cwd,
                "model": new_sess.model,
                "thinking_level": new_sess.thinking_level,
                "session_name": new_sess.session_name(),
                "parent_session_id": new_sess.parent_session_id,
                "created_by": new_sess.created_by,
                "creator_id": new_sess.creator_id,
                "source_meta": new_sess.source_meta,
                "auto_compaction": new_sess.auto_compaction,
                "system_prompt": new_sess.custom_system_prompt,
                "append_system_prompt": new_sess.append_system_prompt,
            }),
            new_sess.model.clone(),
            new_sess.thinking_level.clone(),
        );
        let snapshot = crate::session::Session::snapshot(
            new_session_id.clone(),
            new_sess.cwd.clone(),
            new_sess.model.clone(),
            new_sess.session_name().to_string(),
            new_sess.parent_session_id.clone(),
            vec![info],
        );
        let saved = if nfs_creation {
            session_manager.create_initial(&snapshot)
        } else {
            session_manager.save(&snapshot)
        };
        if let Err(error) = saved {
            return RpcResponse::build_fail_code(
                id,
                "new_session",
                "session_storage_unavailable",
                &format!("Unable to persist new session: {error:#}"),
                serde_json::json!({"sessionId": new_session_id}),
            );
        }
    }

    tracing::debug!(
        event = "new_session_stage",
        stage = "persist",
        session_id = new_session_id,
        elapsed_ms = stage_started.elapsed().as_millis() as u64
    );
    if nfs_creation {
        if let Err(error) = new_sess
            .broadcaster
            .configure_created_journal(new_session_id.clone(), &session_manager)
        {
            return RpcResponse::build_fail_code(
                id,
                "new_session",
                "session_storage_unavailable",
                &format!("Unable to attach new session journal: {error:#}"),
                serde_json::json!({"sessionId":new_session_id}),
            );
        }
        new_sess.initializing = false;
    }
    // Add to sessions map only after durable creation succeeds.
    let new_id = state.create_session(new_sess);

    tracing::debug!(
        event = "new_session_completed",
        session_id = new_id,
        elapsed_ms = creation_started.elapsed().as_millis() as u64
    );
    RpcResponse::ok(id, "new_session", serde_json::json!({"sessionId": new_id}))
}

pub(crate) fn cmd_read_session_entries_folded(
    session_manager: &crate::session::Manager,
    session_id: &str,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    match session_manager.read_folded_history_page(session_id, cmd.before, cmd.limit) {
        Ok(page) => RpcResponse::ok(id, "get_session_entries_folded", page),
        Err(error) => RpcResponse::build_fail_code(
            id,
            "get_session_entries_folded",
            "session_history_unreadable",
            &format!("Unable to load folded session history: {error}"),
            serde_json::json!({"sessionId": session_id}),
        ),
    }
}

pub(crate) fn cmd_read_session_exchange_entries(
    session_manager: &crate::session::Manager,
    session_id: &str,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    let start = cmd.offset.unwrap_or(0).max(0);
    let end = cmd.before.unwrap_or(start).max(start);
    match session_manager.read_exchange_entries_page(
        session_id,
        start,
        end,
        cmd.limit,
        cmd.fragment_offset,
    ) {
        Ok(page) => RpcResponse::ok(id, "get_session_exchange_entries", page),
        Err(error) => RpcResponse::build_fail_code(
            id,
            "get_session_exchange_entries",
            "session_history_unreadable",
            &format!("Unable to load session exchange entries: {error}"),
            serde_json::json!({"sessionId": session_id}),
        ),
    }
}

pub(crate) fn cmd_read_session_entries(
    session_manager: &crate::session::Manager,
    session_id: &str,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    if cmd.before.is_some() || cmd.offset.is_some() {
        return match session_manager.read_history_page(
            session_id,
            cmd.before,
            cmd.offset,
            cmd.limit,
            cmd.fragment_offset,
        ) {
            Ok(page) => RpcResponse::ok(id, "get_session_entries", page),
            Err(error) => RpcResponse::build_fail_code(
                id,
                "get_session_entries",
                "session_history_unreadable",
                &format!("Unable to load session history: {error}"),
                serde_json::json!({"sessionId":session_id}),
            ),
        };
    }
    if matches!(session_manager.contains(session_id), Ok(false)) {
        return RpcResponse::ok(
            id,
            "get_session_entries",
            serde_json::json!({"entries": []}),
        );
    }
    match session_manager.storage().and_then(|store|store.storage_format(session_id)) {
        Ok(crate::session::content::FORMAT_VERSION)=>return RpcResponse::build_fail_code(
            id,"get_session_entries","history_paging_required",
            "Canonical history requires an explicit offset or before cursor; assemble its bounded pages for a full transcript.",
            serde_json::json!({"sessionId":session_id})),
        Err(error)=>return RpcResponse::build_fail_code(id,"get_session_entries","session_history_unreadable",&error.to_string(),serde_json::json!({"sessionId":session_id})),
        _=>{},
    }
    let revision_before = session_manager.session_revision(session_id).ok();
    let cached = revision_before
        .as_ref()
        .and_then(|revision| session_manager.cached_display_projection(session_id, revision));
    let entries = if let Some(entries) = cached {
        entries
    } else {
        let loaded = match session_manager.load(session_id) {
            Ok(session) => session,
            Err(error) => {
                return RpcResponse::build_fail_code(
                    id,
                    "get_session_entries",
                    "session_history_unreadable",
                    &format!("Unable to load session history: {error}"),
                    serde_json::json!({"sessionId": session_id}),
                );
            }
        };
        let projected = crate::session::history::project_entries(&loaded.entries);
        let projected = std::sync::Arc::new(projected);
        let revision_after = session_manager.session_revision(session_id).ok();
        if let (Some(before), Some(after)) = (revision_before.as_ref(), revision_after) {
            if *before == after {
                session_manager.cache_display_projection(session_id, after, projected.clone());
            }
        }
        projected
    };
    RpcResponse::ok(
        id,
        "get_session_entries",
        serde_json::json!({"entries": entries.as_ref()}),
    )
}

pub(crate) fn cmd_fork(
    state: &AppState,
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    let (session_manager, current_session_id, parent_created_by) = {
        let sess = session.read();
        (
            sess.session_manager.clone(),
            sess.session_id.clone(),
            sess.created_by.clone(),
        )
    };
    let parent_id = if !cmd.parent_session.is_empty() {
        cmd.parent_session.clone()
    } else {
        current_session_id.clone()
    };

    let child_created_by = if cmd.created_by.is_empty() {
        parent_created_by.as_str()
    } else {
        cmd.created_by.as_str()
    };
    let point = match crate::session::ForkPoint::from_rpc(&cmd.mode, &cmd.entry_id) {
        Ok(point) => point,
        Err(error) => return RpcResponse::build_fail(id, "fork", &error.to_string()),
    };
    let request_key = if cmd.client_request_id.trim().is_empty() {
        id.to_string()
    } else {
        cmd.client_request_id.clone()
    };
    let request_id = format!("fork:{request_key}");
    let result = match session_manager.create_fork_identity(crate::session::ForkRequest {
        request_id,
        parent_session_id: parent_id,
        point,
        created_by: child_created_by.to_string(),
        creator_id: cmd.creator_id.clone(),
    }) {
        Ok(result) => result,
        Err(error) => return RpcResponse::build_fail(id, "fork", &error.to_string()),
    };
    let forked_id = result.session_id;
    if let Err(error) = state.activate_persisted_session(&forked_id) {
        return RpcResponse::build_fail(
            id,
            "fork",
            &format!("fork committed but could not be activated: {error}"),
        );
    }

    RpcResponse::ok(
        id,
        "fork",
        serde_json::json!({"sessionId": forked_id, "created": result.created}),
    )
}

pub(crate) fn cmd_clone(
    state: &AppState,
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    let (session_manager, session_id, parent_created_by) = {
        let sess = session.read();
        (
            sess.session_manager.clone(),
            sess.session_id.clone(),
            sess.created_by.clone(),
        )
    };
    let child_created_by = if cmd.created_by.is_empty() {
        parent_created_by.as_str()
    } else {
        cmd.created_by.as_str()
    };
    let request_key = if cmd.client_request_id.trim().is_empty() {
        id.to_string()
    } else {
        cmd.client_request_id.clone()
    };
    let request_id = format!("clone:{request_key}");
    let result = match session_manager.create_fork_identity(crate::session::ForkRequest {
        request_id,
        parent_session_id: session_id,
        point: crate::session::ForkPoint::LatestSettled,
        created_by: child_created_by.to_string(),
        creator_id: cmd.creator_id.clone(),
    }) {
        Ok(result) => result,
        Err(error) => return RpcResponse::build_fail(id, "clone", &error.to_string()),
    };
    let forked_id = result.session_id;
    if let Err(error) = state.activate_persisted_session(&forked_id) {
        return RpcResponse::build_fail(
            id,
            "clone",
            &format!("clone committed but could not be activated: {error}"),
        );
    }
    RpcResponse::ok(
        id,
        "clone",
        serde_json::json!({
            "cancelled": false,
            "sessionId": forked_id,
            "created": result.created,
        }),
    )
}

#[cfg(test)]
mod failure_reporting_tests {
    //! The two places below are private to this module, and each one turns an
    //! error the storage layer raised into the answer a client reads: the
    //! deletion failure a Fusion cleanup produces, and the display text of a
    //! persisted entry. Both are asserted by their output, not by being called.
    use super::*;

    /// Child runs still stopping are the one cleanup outcome a retry can fix, so
    /// it must not be reported as a failed deletion.
    #[test]
    fn fusion_children_still_stopping_report_a_retryable_busy_session() {
        let result = fusion_cleanup_failure("child-1", &anyhow::Error::new(FusionChildrenStopping));
        assert!(!result.deleted);
        assert_eq!(result.session_id, "child-1");
        assert_eq!(result.error_code, "session_busy");
        assert_eq!(result.error_data["retryable"], true);
        assert!(
            result.error.contains("Fusion child runs are stopping"),
            "the client has to be told to retry: {}",
            result.error
        );
        assert_eq!(
            FusionChildrenStopping.to_string(),
            "Fusion child runs are stopping; retry session deletion"
        );
    }

    /// A cleanup that failed for a reason no retry can clear keeps the storage
    /// layer's own identity, plus the numbers the layer reported — a client
    /// cannot reconstruct `errno 24` from "delete failed".
    #[test]
    fn a_cleanup_failure_carries_the_errno_and_the_sqlite_code() {
        let io =
            anyhow::anyhow!(std::io::Error::from_raw_os_error(24)).context("opening fusion.db");
        let result = fusion_cleanup_failure("child-2", &io);
        assert!(!result.deleted);
        assert_eq!(result.error_code, "delete_failed");
        assert!(result.error.contains("(errno 24)"), "{}", result.error);
        assert_eq!(result.error_data["session_id"], "child-2");
        assert_eq!(result.error_data["retryable"], true);
        assert_eq!(result.error_data["errno"], 24);
        assert!(
            result.error_data.get("sqlite_code").is_none(),
            "an error with no SQLite failure must not invent a code: {}",
            result.error_data
        );

        // SQLITE_CANTOPEN hides a descriptor ceiling behind a code with no errno
        // of its own, which is why the code travels beside the message.
        let sqlite = anyhow::Error::new(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(14),
            None,
        ));
        let result = fusion_cleanup_failure("child-3", &sqlite);
        assert!(
            result.error.contains("(sqlite code 14)"),
            "{}",
            result.error
        );
        assert_eq!(result.error_data["sqlite_code"], 14);
        assert!(
            result.error_data.get("errno").is_none(),
            "a SQLite failure carries no errno: {}",
            result.error_data
        );
    }

    /// The display text is what a reader typed or the model wrote: the first text
    /// block, because later ones are the agent's injected attachment list. A
    /// pre-block-array journal stored the content as a bare string, and both
    /// other shapes read as empty rather than as debug output.
    #[test]
    fn entry_text_prefers_the_first_text_block_and_falls_back_to_a_bare_string() {
        let bare_string = crate::session::SessionEntry {
            content: Some(serde_json::json!("plain legacy text")),
            ..crate::session::SessionEntry::new_user("user", serde_json::json!("unused"))
        };
        assert_eq!(entry_text(&bare_string), "plain legacy text");

        let blocks = crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!([
                {"type": "text", "text": "what the reader typed"},
                {"type": "text", "text": "agent-injected attachment list"}
            ]),
        );
        assert_eq!(entry_text(&blocks), "what the reader typed");

        let no_text = crate::session::SessionEntry::new_user(
            "user",
            serde_json::json!([{"type": "tool_result", "toolCallId": "call-1"}]),
        );
        assert_eq!(entry_text(&no_text), "");

        let no_content = crate::session::SessionEntry {
            content: None,
            ..crate::session::SessionEntry::new_user("user", serde_json::json!("unused"))
        };
        assert_eq!(entry_text(&no_content), "");
    }
}
