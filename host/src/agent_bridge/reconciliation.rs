use std::collections::{HashMap, HashSet};

use super::client::run_control_command;
use super::*;

// ── Crash-recovery run reanimation ───────────────────────────────────────

/// The Agent's answer for a queued prompt that will never run on its own.
///
/// A prompt accepted while the conversation was busy is held in the Agent's
/// queue. Most of them run at the turn boundary, but two never do:
///
/// * `enqueue_coalescing` folds the consecutive ones into the run ahead — the
///   folded prompt's words are *inside* that run's message, and it comes back as
///   a terminal ack with reason `merged`;
/// * the reader deletes one from the panel, which cancels it before it starts.
///
/// Neither produces an `agent_end`, so their local rows would stay `running`
/// forever and keep the conversation's composer blocked on a run that will never
/// happen. This settles exactly those rows, from the Agent's own terminal acks —
/// never from absence alone, because a run the Agent has simply not started yet
/// looks the same as one that was folded if all we have is "not listed".
pub async fn settle_queued_runs(session_id: &str, thread_id: &str) {
    let Ok(runs) = crate::store::list_runs(thread_id) else {
        return;
    };
    let pending: Vec<String> = runs
        .iter()
        .filter(|run| !crate::store::is_terminal_run_status(&run.status))
        .map(|run| run.id.clone())
        .collect();
    if pending.is_empty() {
        return;
    }
    let Ok(mut client) = connect_agent().await else {
        return;
    };
    let Ok(response) = client
        .execute_command(get_state_command(session_id.to_string()))
        .await
    else {
        return;
    };
    let response = response.into_inner();
    if !response.success {
        return;
    }
    let state = future_rpc::decode::response_data(&response);
    let field =
        |value: &serde_json::Value, camel: &str, snake: &str| -> Option<serde_json::Value> {
            value.get(camel).or_else(|| value.get(snake)).cloned()
        };

    // What the Agent still owns: the run in flight and everything queued behind
    // it. Those rows are alive by definition and are left alone.
    let mut live: HashSet<String> = HashSet::new();
    if let Some(run_id) = field(&state, "activeRun", "active_run")
        .and_then(|run| field(&run, "runId", "run_id"))
        .and_then(|id| id.as_str().map(str::to_string))
    {
        live.insert(run_id);
    }
    for row in field(&state, "queuedRuns", "queued_runs")
        .and_then(|rows| rows.as_array().cloned())
        .unwrap_or_default()
    {
        if let Some(run_id) =
            field(&row, "runId", "run_id").and_then(|id| id.as_str().map(str::to_string))
        {
            live.insert(run_id);
        }
    }

    let mut acks: HashMap<String, (String, String)> = HashMap::new();
    for row in field(&state, "recentTerminalAcks", "recent_terminal_acks")
        .and_then(|rows| rows.as_array().cloned())
        .unwrap_or_default()
    {
        let Some(run_id) =
            field(&row, "runId", "run_id").and_then(|id| id.as_str().map(str::to_string))
        else {
            continue;
        };
        let ack_state = field(&row, "state", "state")
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default();
        let reason = field(&row, "reason", "reason")
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default();
        acks.insert(run_id, (ack_state, reason));
    }

    for run_id in pending {
        if live.contains(&run_id) {
            continue;
        }
        let Some((ack_state, reason)) = acks.get(&run_id) else {
            continue;
        };
        let settlement = match ack_state.as_str() {
            // Its words were folded into the run ahead, so nothing is lost and
            // nothing is stopped: the prompt arrived, as part of that turn.
            "terminal" => (
                "completed",
                "Folded into the preceding run.".to_string(),
                "queue_merged",
            ),
            "cancelled" => (
                "cancelled",
                if reason.is_empty() {
                    "Removed from the send queue.".to_string()
                } else {
                    format!("Removed from the send queue ({reason}).")
                },
                "queue_cancelled",
            ),
            "failed" => (
                "failed",
                if reason.is_empty() {
                    "Future Agent could not queue this message.".to_string()
                } else {
                    format!("Future Agent could not queue this message ({reason}).")
                },
                "queue_failed",
            ),
            _ => continue,
        };
        if let Err(error) =
            crate::store::update_run_status_if_active(crate::store::UpdateRunStatusInput {
                run_id: run_id.clone(),
                status: settlement.0.to_string(),
                error_message: Some(settlement.1),
                error_type: Some(settlement.2.to_string()),
            })
        {
            tracing::warn!(event = "settle_queued_runs", run_id = %run_id, error = %error,
                "FutureOS could not settle the queued run {run_id}: {error}");
        }
    }
}

/// Called after the Agent service is reachable: for every run that was
/// cancelled by startup convergence, check the agent's actual session state.
/// If the agent is still streaming, reanimate the run (back to "running") and
/// spawn a background event collector so the frontend's reattach poll picks up
/// the live preview. If it already finished, mirror its durable journal state.
pub async fn reconcile_interrupted_runs() {
    let Ok(runs) = crate::store::list_interrupted_runs() else {
        return;
    };
    if runs.is_empty() {
        return;
    }
    for run in runs {
        let session_id = run.session_id;
        let run_id = run.run_id;
        let thread_id = run.thread_id;
        match check_and_reanimate_run(&session_id, &run_id, &thread_id).await {
            Ok(()) => {}
            Err(error) => {
                tracing::warn!(event = "reconcile_interrupted_runs", run_id = %run_id, error = %error,"FutureOS run reanimation failed for {run_id}: {error}");
            }
        }
    }
}

/// Reconcile one run that the synchronous startup phase cancelled as
/// interrupted, against the Agent's authoritative view of its session.
///
/// The Agent's `get_state` reports `activeRun` (a live run) and `interruptedRun`
/// (a run that began but never committed — recovered as interrupted-by-restart).
/// The GUI passes its local run id as `requested_run_id` and the Agent adopts it
/// as the canonical id, so canonical == local here. Three cases:
///
/// 1. The Agent is still running THIS exact run (`activeRun.runId == run_id`):
///    reanimate it and spawn a collector so the live preview resumes. We match on
///    the run id, not just "the session is streaming", so a stale local run is
///    never reattached against a different run's stream.
/// 2. The Agent confirms THIS run as interrupted (`interruptedRun.runId ==
///    run_id`): it began but never committed. The sync phase already cancelled it
///    with `error_type='interrupted'`; keep that accurate terminal state rather
///    than falsely settling it as completed.
/// 3. Neither: use `requestedRun` to mirror the exact durable terminal state.
///    If the Agent has no marker for this id, conservatively leave interrupted.
pub(super) async fn check_and_reanimate_run(
    session_id: &str,
    run_id: &str,
    thread_id: &str,
) -> Result<(), String> {
    let mut client = connect_agent().await.map_err(|e| format!("connect: {e}"))?;
    super::verify_session_database(&mut client, session_id)
        .await
        .map_err(|error| format!("database source: {error}"))?;
    let state = client
        .execute_command(get_run_state_command(
            session_id.to_string(),
            run_id.to_string(),
        ))
        .await
        .map_err(|e| format!("get_state: {e}"))?
        .into_inner();
    if !state.success {
        // The Agent could not resolve this session (its JSONL is gone, or the
        // Agent cannot hydrate it). Treat the run as orphaned: leave it in the
        // interrupted state the synchronous phase set rather than asserting it
        // completed, so it stays visible as interrupted instead of vanishing
        // into a false "completed".
        tracing::warn!(event = "check_and_reanimate_run", run_id = %run_id,
            "FutureOS startup reconcile: get_state failed for run {run_id} ({}); leaving interrupted",
            state.error
        );
        return Ok(());
    }
    let state_value = future_rpc::decode::response_data(&state);
    let is_streaming = state_value
        .get("isStreaming")
        .and_then(|s| s.as_bool())
        .unwrap_or(false);
    let active_run_id = state_value
        .get("activeRun")
        .and_then(|run| run.get("runId"))
        .and_then(|id| id.as_str())
        .map(str::to_string);
    let interrupted_run_id = state_value
        .get("interruptedRun")
        .and_then(|run| run.get("runId"))
        .and_then(|id| id.as_str())
        .map(str::to_string);
    let requested_terminal = state_value
        .get("requestedRun")
        .filter(|value| value.is_object());

    if is_streaming && active_run_id.as_deref() == Some(run_id) {
        // canonical == local: the Agent adopted this run's requested_run_id.
        // CAS: only reanimate while still in the interrupted state. If the user
        // already aborted (or another path settled it) between listing and now,
        // the guard matches zero rows and we must NOT reattach against a run
        // whose terminal state would race the projection.
        let reanimated =
            crate::store::reanimate_run(run_id).map_err(|e| format!("reanimate: {e}"))?;
        if !reanimated {
            tracing::debug!(event = "check_and_reanimate_run", run_id = %run_id,
                "FutureOS startup reconcile: run {run_id} no longer interrupted; skipping reattach"
            );
            return Ok(());
        }
        // The session observer takes over from the local cursor: it projects
        // the remaining events (this run has no pipeline owner), mirrors them
        // to NATS, and settles the row at agent_end.
        observer::ensure_observer_for_thread(session_id, thread_id)?;
    } else if interrupted_run_id.as_deref() == Some(run_id) {
        // The Agent confirms this run began but never committed (interrupted by
        // the restart). The synchronous phase already cancelled it with
        // error_type='interrupted'; leave that accurate state in place.
        tracing::info!(event = "check_and_reanimate_run", run_id = %run_id,"FutureOS startup reconcile: run {run_id} confirmed interrupted by restart; leaving cancelled");
    } else if let Some(terminal) = requested_terminal {
        let state = terminal
            .get("status")
            .and_then(|value| value.as_str())
            .ok_or_else(|| "requestedRun omitted terminal state".to_string())?;
        let error = terminal.get("error").and_then(|value| value.as_str());
        crate::store::settle_interrupted_run_from_agent(run_id, state, error)
            .map_err(|e| format!("settle: {e}"))?;
    } else {
        tracing::warn!(event = "check_and_reanimate_run", run_id = %run_id,
            "FutureOS startup reconcile: no durable terminal for run {run_id}; leaving interrupted"
        );
    }
    Ok(())
}

/// The Agent returned RunGone (`failed_precondition` / `not_found`) for
/// `canonical_run_id` on attach: it no longer recognizes the run. Settle the
/// local `local_run_id` row from the Agent's authoritative journal instead of
/// leaving it stranded as `running` or guessing `failed`.
///
/// The Agent is reachable (RunGone is a response, not a connect failure), so
/// `get_state` answers with `queuedRuns` / `activeRun` / `interruptedRun` /
/// `requestedRun`:
/// - queued (`queuedRuns` contains the id): the Agent accepted the prompt but
///   it still sits behind an older run — alive, not yet attachable (no
///   execution epoch). The session observer projects it from the journal once
///   it starts; the row stays non-terminal;
/// - still active (attach raced a `start_run`): leave running, let the live path
///   converge — do not mark failed;
/// - a durable terminal marker (`requestedRun`): mirror its exact state;
/// - confirmed interrupted-by-restart: settle cancelled/interrupted;
/// - no marker at all: the run is truly gone, settle failed so the UI frees up.
///
/// Every write goes through the compare-and-set writers, so a concurrent user
/// abort (cancelled) always wins.
pub(super) async fn reconcile_run_gone(
    local_run_id: &str,
    canonical_run_id: &str,
    session_id: &str,
    thread_id: &str,
    reason: &str,
) -> Result<(), String> {
    let mut client = connect_agent()
        .await
        .map_err(|e| format!("reconcile connect: {e}"))?;
    super::verify_session_database(&mut client, session_id)
        .await
        .map_err(|error| format!("database source: {error}"))?;
    let state = client
        .execute_command(get_run_state_command(
            session_id.to_string(),
            canonical_run_id.to_string(),
        ))
        .await
        .map_err(|e| format!("reconcile get_state: {e}"))?
        .into_inner();
    if !state.success {
        return Err(format!("reconcile get_state rejected: {}", state.error));
    }
    let state_value = future_rpc::decode::response_data(&state);

    // A RunGone on attach is not proof the run is gone: the Agent may have
    // accepted the prompt but QUEUED it behind an older run (a queued run
    // has no execution epoch to attach to yet). Confirm queued BEFORE any
    // terminal/orphan settling — the run is alive and the session observer
    // will project it from the journal once it starts.
    if queued_run_ids(&state_value).any(|run_id| run_id == canonical_run_id) {
        tracing::debug!(event = "reconcile_run_gone", local_run_id = %local_run_id, reason = %reason,
            "FutureOS run {local_run_id} is queued on the Agent; observer projects it on start ({reason})"
        );
        observer::ensure_observer_for_thread(session_id, thread_id)?;
        return Ok(());
    }

    let active = state_value
        .get("activeRun")
        .and_then(|run| run.get("runId"))
        .and_then(|id| id.as_str());
    if active == Some(canonical_run_id) {
        tracing::debug!(event = "reconcile_run_gone", local_run_id = %local_run_id, reason = %reason,
            "FutureOS run {local_run_id} still active on Agent after RunGone ({reason}); leaving running"
        );
        return Ok(());
    }

    if let Some(terminal) = state_value
        .get("requestedRun")
        .filter(|value| value.is_object())
    {
        let agent_state = terminal
            .get("status")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        let error = terminal.get("error").and_then(|value| value.as_str());
        settle_from_agent_terminal(local_run_id, agent_state, error)
            .map_err(|error| format!("reconcile terminal status: {error}"))?;
        crate::request_scope::release_run(session_id, canonical_run_id);
        return Ok(());
    }

    let interrupted = state_value
        .get("interruptedRun")
        .and_then(|run| run.get("runId"))
        .and_then(|id| id.as_str());
    if interrupted == Some(canonical_run_id) {
        crate::store::update_run_status_if_active(crate::store::UpdateRunStatusInput {
            run_id: local_run_id.to_string(),
            status: "cancelled".to_string(),
            error_message: Some("Interrupted because Future Agent restarted.".to_string()),
            error_type: Some("interrupted".to_string()),
        })
        .map_err(|error| format!("reconcile interrupted status: {error}"))?;
        crate::request_scope::release_run(session_id, canonical_run_id);
        return Ok(());
    }

    // No marker at all — the run is genuinely gone. Settle failed (CAS) so the
    // composer can't strand on a permanent "running".
    crate::store::fail_run_if_active(
        local_run_id,
        &format!("Future Agent run no longer active: {reason}"),
        "stream_interrupted",
    )
    .map_err(|error| format!("reconcile missing run: {error}"))?;
    // The local projection can fail closed without proving a remote terminal.
    // Retain submitted-run ownership when authoritative state has no marker.
    Ok(())
}

/// CAS-mirror the Agent journal's durable terminal marker onto a local run row.
/// Shared by attach-time RunGone reconciliation and the runtime watchdog.
/// Unknown states fall back to a generic failure — a row is never asserted
/// `completed` without positive evidence.
pub(super) fn settle_from_agent_terminal(
    local_run_id: &str,
    agent_state: &str,
    error: Option<&str>,
) -> Result<(), crate::Error> {
    let (status, error_type, default_message) = match agent_state {
        "completed" => ("completed", None, None),
        "cancelled" => ("cancelled", Some("cancelled"), Some("Run was cancelled.")),
        "error" | "failed" => (
            "failed",
            Some("agent_error"),
            Some("Future Agent run failed."),
        ),
        _ => (
            "failed",
            Some("stream_interrupted"),
            Some("Future Agent response ended before a clean terminal."),
        ),
    };
    crate::store::update_run_status_if_active(crate::store::UpdateRunStatusInput {
        run_id: local_run_id.to_string(),
        status: status.to_string(),
        error_message: error
            .map(str::to_string)
            .or_else(|| default_message.map(str::to_string)),
        error_type: error_type.map(str::to_string),
    })
    .map(|_| ())
}

// ── Live run watchdog ─────────────────────────────────────────────────────

/// Seconds between watchdog passes.
pub(super) const WATCHDOG_INTERVAL_SECS: u64 = 30;
/// A run younger than this is never inspected: the row is created before the
/// Agent acknowledges the prompt (and before the replica lease is acquired),
/// so a young row can legitimately have no Agent marker and no collector yet.
/// Must comfortably exceed the slowest prompt setup (session ensure, model
/// setup, the `capture_before` git fork), or the watchdog could fail a run
/// whose prompt is still being prepared.
pub(super) const WATCHDOG_GRACE_SECS: u64 = 45;
/// A row the Agent has no marker for at all is only settled as orphaned once
/// it is this old. Below the threshold it is skipped — same startup-window
/// hazard as the grace period, just for rows that survived several passes.
pub(super) const WATCHDOG_ORPHAN_SECS: u64 = 600;

/// What the watchdog should do with a non-terminal run, given the Agent's
/// authoritative view of it. Pure (no IO) — [`reconcile_active_run_once`]
/// applies it.
#[derive(Debug, PartialEq)]
pub(super) enum ActiveRunAction {
    /// The Agent is still executing this exact run. Reattach a collector if no
    /// live collector owns the replica lease (a failed acquire means healthy).
    Attach,
    /// A failed runtime lease must acknowledge cancellation, not be reattached
    /// as if a task were still producing events.
    RecoverFault,
    /// The Agent's journal has a durable terminal marker for this run: mirror
    /// its exact state onto the row.
    SettleTerminal {
        agent_state: String,
        error: Option<String>,
    },
    /// The Agent confirms this run began but never committed (restart).
    SettleInterrupted,
    /// The Agent has no marker at all and the row is past the orphan age.
    SettleOrphaned,
    /// Healthy, or not enough evidence yet — leave the row untouched.
    Skip,
}

/// Decide the watchdog action for one non-terminal run from the Agent's
/// `get_run_state` payload. Mirrors the marker precedence of
/// [`reconcile_run_gone`]: live active run first, then the durable terminal
/// marker, then the interrupted-by-restart marker, then age-based orphaning.
pub(super) fn plan_active_run_reconciliation(
    state: &serde_json::Value,
    canonical_run_id: &str,
    age_secs: u64,
) -> ActiveRunAction {
    let is_streaming = state
        .get("isStreaming")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let active_run_id = state
        .get("activeRun")
        .and_then(|run| run.get("runId"))
        .and_then(|id| id.as_str());
    if is_streaming && active_run_id == Some(canonical_run_id) {
        if matches!(
            state
                .pointer("/activeRun/state")
                .and_then(serde_json::Value::as_str),
            Some("cancellation_stuck" | "persistence_degraded")
        ) {
            return ActiveRunAction::RecoverFault;
        }
        return ActiveRunAction::Attach;
    }
    if queued_run_ids(state).any(|run_id| run_id == canonical_run_id) {
        // Queued behind an older run: no execution epoch to attach to yet, but
        // the Agent owns the run — never orphan-settle it.
        return ActiveRunAction::Skip;
    }
    if let Some(terminal) = state.get("requestedRun").filter(|value| value.is_object()) {
        return ActiveRunAction::SettleTerminal {
            agent_state: terminal
                .get("status")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string(),
            error: terminal
                .get("error")
                .and_then(|value| value.as_str())
                .map(str::to_string),
        };
    }
    let interrupted_run_id = state
        .get("interruptedRun")
        .and_then(|run| run.get("runId"))
        .and_then(|id| id.as_str());
    if interrupted_run_id == Some(canonical_run_id) {
        return ActiveRunAction::SettleInterrupted;
    }
    if age_secs >= WATCHDOG_ORPHAN_SECS {
        return ActiveRunAction::SettleOrphaned;
    }
    ActiveRunAction::Skip
}

/// Ids of runs the Agent has accepted but not yet started (the session's
/// `queuedRuns` list). A run on this list is alive: it has no execution epoch
/// to attach to yet, but it must never be settled as gone or orphaned.
fn queued_run_ids(state: &serde_json::Value) -> impl Iterator<Item = &str> {
    state
        .get("queuedRuns")
        .and_then(|runs| runs.as_array())
        .into_iter()
        .flatten()
        .filter_map(|run| run.get("runId").and_then(|id| id.as_str()))
}

/// Tonic's Display includes response metadata (including the changing HTTP
/// Date header). Those headers are not a new diagnosis and must not restart
/// the watchdog's consecutive-failure count.
fn reconcile_probe_error(error: &tonic::Status) -> String {
    format!(
        "get_run_state: status: {:?}, message: {:?}, details: {:?}",
        error.code(),
        error.message(),
        error.details()
    )
}

/// Reconcile one non-terminal run row against the Agent's authoritative state.
pub(super) async fn reconcile_active_run_once(
    run: &crate::store::ActiveRun,
    canonical_run_id: &str,
    age_secs: u64,
) -> Result<(), String> {
    if crate::store::get_thread(&run.thread_id)
        .map_err(|error| error.to_string())?
        .is_none()
    {
        return settle_orphaned_run(
            &run.run_id,
            "The conversation for this run no longer exists.",
        );
    }
    let mut client = connect_agent().await.map_err(|e| format!("connect: {e}"))?;
    super::verify_session_database(&mut client, &run.session_id)
        .await
        .map_err(|error| format!("database source: {error}"))?;
    // Query by the canonical id (not the local row id): remote-attached runs
    // carry a synthetic local id the Agent never saw, while its durable
    // journal marker is keyed by the canonical id it adopted. For GUI runs
    // the two are identical.
    let state = client
        .execute_command(get_run_state_command(
            run.session_id.clone(),
            canonical_run_id.to_string(),
        ))
        .await
        .map_err(|error| reconcile_probe_error(&error))?
        .into_inner();
    if !state.success {
        // The Agent could not resolve this session. For a session it merely
        // failed to load that is transient, so leave the row for a later pass.
        // For one it has no record of it is definitive: the row can never be
        // reconciled against a run, because no session was ever created (the
        // prompt never reached the Agent) or it was deleted. Left alone, such a
        // row keeps its conversation reading as "generating" forever and blocks
        // that conversation's own deletion, which waits for the session to
        // stop. Past the orphan age it is settled like a run the Agent has no
        // marker for.
        if !is_session_not_found(&state) || age_secs < WATCHDOG_ORPHAN_SECS {
            return Ok(());
        }
        return settle_orphaned_run(
            &run.run_id,
            "The session for this run does not exist on Future Agent.",
        );
    }
    let state_value = future_rpc::decode::response_data(&state);
    match plan_active_run_reconciliation(&state_value, canonical_run_id, age_secs) {
        ActiveRunAction::Skip => Ok(()),
        ActiveRunAction::RecoverFault => {
            // The Agent verifies task ownership and commits cancellation before
            // releasing a dead lease. Do not infer completion from the ACK.
            let response = client
                .execute_command(run_control_command(
                    "abort",
                    run.session_id.clone(),
                    Some(canonical_run_id.to_owned()),
                ))
                .await
                .map_err(|error| error.to_string())?
                .into_inner();
            if !response.success {
                return Err(response.error);
            }
            let response = client
                .execute_command(get_run_state_command(
                    run.session_id.clone(),
                    canonical_run_id.to_owned(),
                ))
                .await
                .map_err(|error| error.to_string())?
                .into_inner();
            if response.success {
                let state = future_rpc::decode::response_data(&response);
                if state
                    .pointer("/activeRun/runId")
                    .and_then(serde_json::Value::as_str)
                    != Some(canonical_run_id)
                {
                    if let Some(terminal) = state.get("requestedRun") {
                        return settle_from_agent_terminal(
                            &run.run_id,
                            terminal["status"].as_str().unwrap_or(""),
                            terminal["error"].as_str(),
                        )
                        .map_err(|error| error.to_string());
                    }
                }
            }
            Ok(())
        }
        ActiveRunAction::Attach => {
            // The Agent is still streaming this run but no pipeline collector
            // owns it (a crashed collector, a run started by another client,
            // or one reanimated out from under a dead lease). The session
            // observer projects it from its local cursor — idempotent, and
            // never races a pipeline collector (single-writer rule).
            observer::ensure_observer_for_thread(&run.session_id, &run.thread_id)?;
            Ok(())
        }
        ActiveRunAction::SettleTerminal { agent_state, error } => {
            settle_from_agent_terminal(&run.run_id, &agent_state, error.as_deref())
                .map_err(|e| format!("settle terminal: {e}"))
        }
        ActiveRunAction::SettleInterrupted => {
            crate::store::update_run_status_if_active(crate::store::UpdateRunStatusInput {
                run_id: run.run_id.clone(),
                status: "cancelled".to_string(),
                error_message: Some("Interrupted because Future Agent restarted.".to_string()),
                error_type: Some("interrupted".to_string()),
            })
            .map(|_| ())
            .map_err(|e| format!("settle interrupted: {e}"))
        }
        ActiveRunAction::SettleOrphaned => settle_orphaned_run(
            &run.run_id,
            "Future Agent run is no longer active on the agent.",
        ),
    }
}

/// Settle a non-terminal row the Agent will never answer for: there is no run
/// to attach to and no terminal marker to mirror. `message` says which evidence
/// was missing, so the user sees why the run ended rather than only that it did.
fn settle_orphaned_run(run_id: &str, message: &str) -> Result<(), String> {
    crate::store::fail_run_if_active(run_id, message, "stream_interrupted")
        .map(|_| ())
        .map_err(|e| format!("settle orphaned: {e}"))
}

/// Launch the runtime watchdog for run rows the GUI cannot settle on its own: a
/// periodic pass reconciling every non-terminal run row against the Agent's
/// authoritative state, plus the rows the GUI already settled **without** the
/// Agent's evidence. The backstop for rows whose owning pipeline/collector
/// never settled them:
///
/// - The webview was suspended (hidden/occluded window) and never applied the
///   `agent_prompt` invoke response, so the frontend's status write never ran
///   — the backend settles these rows itself now, but this pass repairs rows
///   created by older builds and any future settlement gap.
/// - A collector task died or wedged while the run was still streaming
///   Agent-side: the replica lease probe finds no owner and reattaches one,
///   resuming live projection from the last persisted cursor.
/// - The Agent lost the run (restart/rollover) without the GUI noticing: the
///   durable journal marker (or its absence) settles the row.
/// - The Agent outlived the client's read of a run: an accepted-but-queued
///   submission returns its invoke response at the ack, so a row can reach a
///   terminal state the Agent then contradicts by going on to complete that
///   run (`reconcile_settled_runs`).
///
/// All writes go through the compare-and-set writers, so a healthy collector,
/// a concurrent user abort, and the normal pipeline are never clobbered. The
/// pass self-gates on Agent reachability; Agent downtime is left for startup
/// convergence on the next launch.
pub fn spawn_active_run_watchdog() {
    crate::runtime::spawn(async move {
        // Watchdog memory lives with the loop rather than in a global, so each
        // watchdog instance — and each test — starts clean.
        let mut memory = WatchdogMemory::default();
        loop {
            tokio::time::sleep(watchdog_interval()).await;
            #[cfg(test)]
            if TEST_WATCHDOG_STOP.swap(false, std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            if connect_agent().await.is_err() {
                continue;
            }
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            active_run_watchdog_pass(now_ms, &mut memory).await;
        }
    });
}

/// How many consecutive passes may report the *same* reconcile error for one
/// run before the watchdog stops believing the run is recoverable. At the 30 s
/// pass interval this is a quarter of an hour of a persistently identical
/// failure — long past anything transient, and far short of the incident that
/// motivated it: two runs retried every pass from 06:21 to 14:54 on 2026-11-01
/// (91 log lines), settled only by restarting the Agent.
pub(super) const WATCHDOG_RECONCILE_GIVE_UP_PASSES: u32 = 30;

/// Per-run record of a reconcile that keeps failing, so the pass can tell
/// "this always fails" from "this failed once". A *different* error restarts
/// the count: a run whose failures keep changing shape is not one diagnosis.
struct ReconcileFailure {
    error: String,
    passes: u32,
}

/// Memory the watchdog carries between passes.
#[derive(Default)]
pub(super) struct WatchdogMemory {
    /// Run ids already compared against the Agent ledger with nothing to
    /// correct, for the lifetime of this process (see
    /// `reconcile_settled_runs`).
    settled_verified: HashSet<String>,
    /// Consecutive identical reconcile failures, per run id.
    reconcile_failures: HashMap<String, ReconcileFailure>,
}

impl WatchdogMemory {
    /// How many runs this process has confirmed consistent with the Agent
    /// ledger. Exposed so the repair tests can assert what stays unverified.
    #[cfg(test)]
    pub(super) fn settled_verified_count(&self) -> usize {
        self.settled_verified.len()
    }
}

/// One watchdog pass: reconcile every non-terminal run row against the
/// Agent's authoritative state, then the rows the GUI settled on its own, then
/// the pending approvals. Extracted from the spawn loop so tests can drive it
/// with a synthetic clock (run rows cannot be backdated through the store API).
pub(super) async fn active_run_watchdog_pass(now_ms: i64, memory: &mut WatchdogMemory) {
    crate::request_scope::reconcile_owned_runs().await;
    let Ok(active_runs) = crate::store::list_active_runs() else {
        return;
    };
    for run in &active_runs {
        let age_secs = now_ms.saturating_sub(run.created_at).max(0) as u64 / 1000;
        if age_secs < WATCHDOG_GRACE_SECS {
            continue;
        }
        let canonical = AGENT_REPLICAS
            .canonical_for_local(&run.run_id)
            .unwrap_or_else(|| run.run_id.clone());
        match reconcile_active_run_once(run, &canonical, age_secs).await {
            Ok(()) => {
                memory.reconcile_failures.remove(&run.run_id);
            }
            Err(error) => {
                let failure = memory
                    .reconcile_failures
                    .entry(run.run_id.clone())
                    .or_insert_with(|| ReconcileFailure {
                        error: error.clone(),
                        passes: 0,
                    });
                if failure.error != error {
                    failure.error = error.clone();
                    failure.passes = 0;
                }
                failure.passes += 1;
                let passes = failure.passes;
                if passes >= WATCHDOG_RECONCILE_GIVE_UP_PASSES {
                    // A run the journal will never confirm cannot heal by being
                    // asked again: settle it once, with the reason, instead of
                    // retrying forever and leaving the row `running` (which
                    // gates the composer and the sidebar spinner).
                    memory.reconcile_failures.remove(&run.run_id);
                    match settle_orphaned_run(
                        &run.run_id,
                        &format!(
                            "FutureOS could not reconcile this run after {passes} watchdog passes: {error}"
                        ),
                    ) {
                        Ok(()) => tracing::warn!(event = "active_run_watchdog_pass", run_id = %run.run_id, passes = passes, error = %error,
                            "FutureOS run watchdog gave up on {} after {passes} passes: {error}",
                            run.run_id
                        ),
                        Err(settle_error) => tracing::error!(event = "active_run_watchdog_pass", run_id = %run.run_id, passes = passes, error = %error, settle_error = %settle_error,
                            "FutureOS run watchdog could not settle {} after {passes} passes: {settle_error}",
                            run.run_id
                        ),
                    }
                } else if passes == 1 {
                    // One line when it starts, one when it stops trying. The
                    // 30-second heartbeat in between says nothing new.
                    tracing::warn!(event = "active_run_watchdog_pass", run_id = %run.run_id, error = %error,
                        "FutureOS run watchdog could not reconcile {}: {error}",
                        run.run_id
                    );
                }
            }
        }
    }
    // Forget runs that left the active set, so the map is bounded by what the
    // store currently holds rather than by everything this process ever saw.
    memory
        .reconcile_failures
        .retain(|run_id, _| active_runs.iter().any(|run| &run.run_id == run_id));
    reconcile_settled_runs(now_ms, &mut memory.settled_verified).await;
    // Approvals outlive their collectors (the Agent stays parked while
    // the GUI restarts), so reconcile them against the Agent's pending
    // set on every tick — not just at startup.
    approval::reconcile_pending_approvals().await;
}

// ── Settled-run repair ────────────────────────────────────────────────────

/// How long after its last write a locally-settled row stays a repair
/// candidate. The window bounds what the first pass after a launch may re-read
/// (a row confirmed consistent is remembered for the rest of the process, so a
/// candidate costs at most one ledger read per launch), while staying long
/// enough to cover the case this pass exists for: the GUI marked the row while
/// the Agent was still working on the run, and the user does not look again
/// until the next day.
pub(super) const SETTLED_RUN_RECHECK_SECS: u64 = 7 * 24 * 60 * 60;

/// What the Agent's ledger says about a run the GUI settled on its own. Pure
/// (no IO) — [`reconcile_settled_run_once`] applies it.
#[derive(Debug, PartialEq)]
pub(super) enum SettledRunLedger {
    /// The Agent is executing this run (`activeRun`). A terminal row is wrong.
    Alive,
    /// The Agent holds this run in `queuedRuns` behind the one executing. The row
    /// is wrong too, but it must be restored as `queued`: that is the status
    /// which keeps it off the "latest run" seat, so the conversation keeps
    /// watching the run that is actually streaming instead of opening a live
    /// preview for this one.
    Held,
    /// The Agent's journal carries a durable terminal marker for this run.
    Terminal {
        /// The Agent's own terminal state (`run_terminal`'s mapped status).
        state: String,
        error: Option<String>,
        /// The Agent's own measured duration, when its marker carries one.
        duration_ms: Option<i64>,
    },
    /// Nothing to correct: the Agent reports the same outcome, or has no record
    /// of this run at all.
    Consistent,
}

/// Read the Agent's ledger for one locally-settled run. Mirrors the marker
/// precedence of [`plan_active_run_reconciliation`]: the live/queued marker
/// first (it is the in-memory truth), then the durable terminal marker.
pub(super) fn plan_settled_run_reconciliation(
    state: &serde_json::Value,
    canonical_run_id: &str,
) -> SettledRunLedger {
    let active_run_id = state
        .get("activeRun")
        .and_then(|run| run.get("runId"))
        .and_then(|id| id.as_str());
    if active_run_id == Some(canonical_run_id) {
        return SettledRunLedger::Alive;
    }
    if queued_run_ids(state).any(|run_id| run_id == canonical_run_id) {
        return SettledRunLedger::Held;
    }
    if let Some(terminal) = state.get("requestedRun").filter(|value| value.is_object()) {
        return SettledRunLedger::Terminal {
            state: terminal
                .get("status")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string(),
            error: terminal
                .get("error")
                .and_then(|value| value.as_str())
                .map(str::to_string),
            duration_ms: terminal.get("durationMs").and_then(|value| value.as_i64()),
        };
    }
    SettledRunLedger::Consistent
}

/// Outcome of one settled-row ledger read.
enum SettledRunOutcome {
    /// The row now mirrors the Agent ledger; carries the status to notify with.
    Repaired(&'static str),
    /// Nothing to correct — no reason to ask about this run again in this
    /// process (a terminal row cannot settle twice, and the Agent's own verdict
    /// on the two terminal shapes above is what we just read).
    Verified,
    /// The Agent could not be asked (unreachable, or it does not know this
    /// session): leave the row and ask again on a later tick.
    Unknown,
}

/// Re-read the Agent ledger for the rows the GUI settled on its own and repair
/// the ones it contradicts.
///
/// A row can be wrong without anyone noticing because **nothing drives a
/// terminal run**: the send pipeline settles its own run and never reads the
/// Agent again, so a run the Agent accepted while the session was busy (queued
/// behind an older run) stays `failed` for the rest of the run's life, and the
/// Agent's later `completed` marker never reaches the row — the durable
/// correction has to come from the outside. That is what this pass is: for every
/// still-recent unverified row, read the Agent ledger and
/// - `Alive`: restore the row, so the active-run watchdog and the re-attach path
///   resume and settle it from the Agent's own terminal marker;
/// - `completed`: settle it, with the Agent's own duration anchored on the row's
///   start time (the run really did produce a reply, and its assistant entry is
///   already durable on the Agent);
/// - anything else: the row and the ledger agree it did not succeed. A row is
///   never asserted `completed` without the Agent's positive evidence, and this
///   pass never converts one failure flavour into another — nor into a user
///   stop the user never asked for.
async fn reconcile_settled_runs(now_ms: i64, verified: &mut HashSet<String>) {
    let since_ms = now_ms.saturating_sub((SETTLED_RUN_RECHECK_SECS as i64) * 1000);
    let Ok(rows) = crate::store::list_unverified_settled_runs(since_ms) else {
        return;
    };
    let candidates: HashSet<&str> = rows.iter().map(|row| row.run_id.as_str()).collect();
    for row in &rows {
        if verified.contains(&row.run_id) {
            continue;
        }
        let canonical = AGENT_REPLICAS
            .canonical_for_local(&row.run_id)
            .unwrap_or_else(|| row.run_id.clone());
        match reconcile_settled_run_once(row, &canonical).await {
            Ok(SettledRunOutcome::Repaired(status)) => {
                tracing::info!(event = "reconcile_settled_runs", status = %status,
                    "FutureOS settled run {} repaired from the Agent ledger to {status}",
                    row.run_id
                );
                // The sidebar reduces the status push; `remote-activity` is what
                // makes an OPEN view re-read this thread's run — the same signal
                // used when another client drives the session, because that is
                // exactly the situation: the run moved outside this view.
                crate::emit_thread_runtime_updated(
                    row.thread_id.clone(),
                    row.run_id.clone(),
                    status.to_string(),
                    false,
                );
                crate::emit_remote_activity(&row.thread_id);
            }
            Ok(SettledRunOutcome::Verified) => {
                verified.insert(row.run_id.clone());
            }
            Ok(SettledRunOutcome::Unknown) => {}
            Err(error) => tracing::warn!(event = "reconcile_settled_runs", error = %error,
                "FutureOS settled run watchdog could not reconcile {}: {error}",
                row.run_id
            ),
        }
    }
    // Bound the memo by the current candidate window: rows older than seven
    // days leave the query, and a process that runs for weeks must not keep
    // every run id it ever verified.
    verified.retain(|run_id| candidates.contains(run_id.as_str()));
}

/// Reconcile one locally-settled run row against the Agent's ledger.
async fn reconcile_settled_run_once(
    row: &crate::store::UnverifiedRun,
    canonical_run_id: &str,
) -> Result<SettledRunOutcome, String> {
    let mut client = connect_agent().await.map_err(|e| format!("connect: {e}"))?;
    super::verify_session_database(&mut client, &row.session_id)
        .await
        .map_err(|error| format!("database source: {error}"))?;
    let state = client
        .execute_command(get_run_state_command(
            row.session_id.clone(),
            canonical_run_id.to_string(),
        ))
        .await
        .map_err(|e| format!("get_run_state: {e}"))?
        .into_inner();
    if !state.success {
        // The Agent cannot resolve this session. Its ledger says nothing about
        // the row either way, so leave it — do not memoize a non-answer.
        return Ok(SettledRunOutcome::Unknown);
    }
    let state_value = future_rpc::decode::response_data(&state);
    let ledger = plan_settled_run_reconciliation(&state_value, canonical_run_id);
    match ledger {
        // Which live shape the ledger reported is what the row has to wear:
        // `running` for the run being executed, `queued` for the turn the Agent
        // is holding behind it. Restoring both as `running` let a held turn take
        // the "latest run" seat from the run that was streaming, and the open
        // view then drew a second, empty reply bubble for it (2026-11-26).
        SettledRunLedger::Alive => {
            revive_settled_run(row, crate::store::RevivedRunState::Executing)
        }
        SettledRunLedger::Held => revive_settled_run(row, crate::store::RevivedRunState::Queued),
        SettledRunLedger::Terminal {
            state, duration_ms, ..
        } if state == "completed" => {
            // Anchor the Agent's own duration on the row's start: the local
            // `started_at` is stamped just before the prompt is delivered, so it
            // is the closest start this row will ever have. A zero duration means
            // the Agent measured nothing — then the row keeps the end time it
            // already carried rather than claiming an instant run.
            let ended_at = row
                .started_at
                .zip(duration_ms)
                .filter(|(_, duration)| *duration > 0)
                .map(|(start, duration)| start + duration);
            let settled =
                crate::store::settle_unverified_run_from_agent(&row.run_id, &state, None, ended_at)
                    .map_err(|e| format!("settle: {e}"))?;
            Ok(if settled {
                SettledRunOutcome::Repaired("completed")
            } else {
                SettledRunOutcome::Verified
            })
        }
        // The Agent agrees the run did not succeed (or reports a state this pass
        // does not repair): keep the row as the desktop settled it.
        SettledRunLedger::Terminal { .. } | SettledRunLedger::Consistent => {
            Ok(SettledRunOutcome::Verified)
        }
    }
}

/// Restore a row the Agent still owns, in the shape the ledger reported, and
/// hand its projection to the session observer.
fn revive_settled_run(
    row: &crate::store::UnverifiedRun,
    state: crate::store::RevivedRunState,
) -> Result<SettledRunOutcome, String> {
    let revived = crate::store::revive_unverified_run(&row.run_id, state)
        .map_err(|e| format!("revive: {e}"))?;
    if !revived {
        // Another writer moved the row (a concurrent abort, or the pipeline
        // settling it again): its state is no longer ours.
        return Ok(SettledRunOutcome::Verified);
    }
    // The run is live again and has no pipeline owner of its own — the session
    // observer projects it from the local cursor and settles the row at
    // `agent_end`, exactly as for a reanimated interrupted run. A held turn
    // needs it just as much: the observer is what projects the turn once the
    // Agent starts it.
    observer::ensure_observer_for_thread(&row.session_id, &row.thread_id)?;
    Ok(SettledRunOutcome::Repaired(state.status()))
}

#[cfg(test)]
pub(super) static TEST_WATCHDOG_STOP: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Watchdog tick interval; tests shrink it via env (a cfg(test)-only seam).
pub(super) fn watchdog_interval() -> std::time::Duration {
    #[cfg(test)]
    if let Some(ms) = std::env::var("FUTURE_TEST_WATCHDOG_INTERVAL_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    {
        return std::time::Duration::from_millis(ms);
    }
    std::time::Duration::from_secs(WATCHDOG_INTERVAL_SECS)
}

// ── Remote-stream attach (cross-client streaming) ─────────────────────────

/// Called when the GUI opens a thread whose agent session is being driven by
/// another client (TUI, CLI, phone). Ensures the session observer is live (it
/// projects the run's events, mirrors them to NATS, and settles the run),
/// then returns the local run row for the agent's active run so the existing
/// reattach machinery picks up live previews immediately.
pub async fn attach_remote_stream(thread_id: &str) -> Result<String, String> {
    let thread = crate::store::get_thread(thread_id)
        .map_err(|e| format!("get_thread: {e}"))?
        .ok_or_else(|| "Thread not found".to_string())?;
    let session_id = thread
        .agent_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Thread has no agent session".to_string())?;

    let mut client = connect_agent().await.map_err(|e| format!("connect: {e}"))?;
    super::verify_session_database(&mut client, session_id)
        .await
        .map_err(|error| format!("database source: {error}"))?;

    // Don't create a duplicate run if one is already active or waiting on an
    // approval decision — the observer is already projecting it.
    fn is_active(status: &str) -> bool {
        status == "running" || status == "waiting_approval"
    }
    let existing_runs = crate::store::list_runs(thread_id).unwrap_or_default();
    if let Some(active) = existing_runs.iter().find(|r| is_active(&r.status)) {
        observer::ensure_observer_for_thread(session_id, thread_id)?;
        return Ok(active.id.clone());
    }
    let state = client
        .execute_command(get_state_command(session_id.to_string()))
        .await
        .map_err(|e| format!("get_state: {e}"))?
        .into_inner();
    let state_value = future_rpc::decode::response_data(&state);
    let canonical_run_id = state_value
        .get("activeRun")
        .and_then(|run| run.get("runId"))
        .and_then(|id| id.as_str())
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "Agent session has no active canonical run".to_string())?
        .to_string();

    observer::ensure_observer_for_thread(session_id, thread_id)?;
    // Get-or-create the local row NOW (id == canonical run id) so the frontend
    // gets a concrete run id back instead of waiting for the observer's first
    // event. The observer reuses this row via the same binding path.
    observer::ensure_run_binding(session_id, &canonical_run_id, thread_id)
        .ok_or_else(|| "Unable to create local run for the agent's active run".to_string())
}

/// When the agent session's cwd changes (via TUI /cwd, the CLI — `future
/// session set <id> --cwd` — or another client), file the thread under the
/// workspace that matches the new cwd.
///
/// The rule itself is `future_app_workspaces::file_session_for_cwd`, shared with
/// the CLI so a cwd changed from either side lands identically whether or not
/// this app was running to notice it. What stays here is the app's own view of
/// the outcome: an unimported session is an error the UI shows, and a write
/// marks the catalogue dirty for this process's publisher.
pub fn reconcile_thread_workspace(session_id: &str, new_cwd: &str) -> Result<(), String> {
    let filing = crate::store::file_session_workspace(session_id, new_cwd)
        .map_err(|error| format!("reconcile: {error}"))?;
    match filing {
        Some(future_app_workspaces::CwdFiling::NotImported) => {
            Err("No thread found for this session".to_string())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod settled_run_tests {
    #[test]
    fn probe_diagnosis_ignores_transport_headers_but_preserves_the_failure() {
        let status = |date: &'static str, message: &'static str| {
            let mut metadata = tonic::metadata::MetadataMap::new();
            metadata.insert("date", date.parse().unwrap());
            tonic::Status::with_metadata(tonic::Code::Unavailable, message, metadata)
        };
        let first = status("Mon, 02 Nov 2026 11:22:47 GMT", "still down");
        let later = status("Mon, 02 Nov 2026 11:22:48 GMT", "still down");
        assert_ne!(first.to_string(), later.to_string());
        assert_eq!(
            super::reconcile_probe_error(&first),
            super::reconcile_probe_error(&later)
        );
        assert_ne!(
            super::reconcile_probe_error(&first),
            super::reconcile_probe_error(&status(
                "Mon, 02 Nov 2026 11:22:48 GMT",
                "different diagnosis"
            ))
        );
        assert_ne!(
            super::reconcile_probe_error(&first),
            super::reconcile_probe_error(&tonic::Status::permission_denied("still down"))
        );
    }

    use super::super::test_support::{
        break_home, mock_agent, restore_home, seed_run, seed_thread, seed_workspace, Reply,
        TestHome,
    };
    use super::*;
    use crate::store;

    #[tokio::test]
    async fn foreign_database_cannot_reanimate_settle_or_terminate_local_runs() {
        let home = TestHome::new("reconciliation-source-fence");
        let workspace = seed_workspace(home.path(), "source");
        let thread = seed_thread(&workspace.id, Some("session"));
        store::record_thread_source(&thread.id, "session", "original-database", "generation")
            .unwrap();
        let run = seed_run(&thread.id);
        let mock = mock_agent();
        // The default mock reports a different database. No get_state or abort
        // may follow that mismatch, even when the run id exists in both copies.
        assert!(check_and_reanimate_run("session", &run.id, &thread.id)
            .await
            .is_err());
        assert!(
            reconcile_run_gone(&run.id, &run.id, "session", &thread.id, "lost stream")
                .await
                .is_err()
        );
        let active = store::ActiveRun {
            run_id: run.id.clone(),
            thread_id: thread.id.clone(),
            session_id: "session".into(),
            created_at: run.created_at,
        };
        assert!(
            reconcile_active_run_once(&active, &run.id, WATCHDOG_ORPHAN_SECS)
                .await
                .is_err()
        );
        assert!(attach_remote_stream(&thread.id).await.is_err());
        assert_eq!(store::get_run(&run.id).unwrap().unwrap().status, "running");
        store::fail_run_if_active(&run.id, "lost stream", "stream_interrupted").unwrap();
        let settled = store::UnverifiedRun {
            run_id: run.id.clone(),
            thread_id: thread.id.clone(),
            session_id: "session".into(),
            started_at: run.started_at,
        };
        assert!(reconcile_settled_run_once(&settled, &run.id).await.is_err());
        assert!(attach_remote_stream(&thread.id).await.is_err());
        assert_eq!(store::get_run(&run.id).unwrap().unwrap().status, "failed");
        assert!(mock.requests_of("get_state").is_empty());
        assert!(mock.requests_of("abort").is_empty());
    }

    /// Seed a thread with an Agent session and one run the desktop settled in an
    /// unverified shape — the only rows the repair pass considers.
    fn settled_failure(tag: &str, session: &str) -> (TestHome, crate::store::ThreadRecord, String) {
        let home = TestHome::new(tag);
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some(session));
        let run = seed_run(&thread.id);
        let targeted = store::update_run_status_if_active(store::UpdateRunStatusInput {
            run_id: run.id.clone(),
            status: "failed".to_string(),
            error_message: Some("stream ended before the answer".to_string()),
            error_type: None,
        })
        .expect("settle the row");
        assert!(
            targeted,
            "the seeded run must be running before it is settled"
        );
        (home, thread, run.id)
    }

    /// A store that cannot be opened is not a repair: the pass returns at once
    /// (its candidate query is the first thing it asks for) so the startup path
    /// never fails over the watchdog.
    #[tokio::test]
    async fn the_watchdog_returns_when_its_candidate_query_fails() {
        let _home = TestHome::new("reconcile-settled-broken-home");
        let _mock = mock_agent();
        let previous = break_home();
        let mut verified = HashSet::new();
        reconcile_settled_runs(store::now_millis(), &mut verified).await;
        restore_home(previous);
        assert!(
            verified.is_empty(),
            "nothing may be memoized from a query that never ran"
        );
    }

    /// The verified-run memo is bounded by the seven-day candidate window: an
    /// id that left the window is dropped, and a row still in it stays.
    #[tokio::test]
    async fn verified_settled_runs_are_pruned_when_they_leave_the_candidate_window() {
        let (_home, _thread, run_id) = settled_failure("reconcile-settled-prune", "sess-prune");
        let _mock = mock_agent();
        let now = store::now_millis();
        let mut verified = HashSet::new();
        verified.insert("a-run-from-an-older-window".to_string());
        verified.insert(run_id.clone());

        reconcile_settled_runs(now, &mut verified).await;
        assert!(
            verified.contains(&run_id),
            "a row still in the window keeps its memo: {verified:?}"
        );
        assert!(
            !verified.contains("a-run-from-an-older-window"),
            "the memo must be bounded by the current candidate set: {verified:?}"
        );

        // Once the row is older than the window, the candidate query no longer
        // returns it and its memo is released too.
        let after_window = now + (SETTLED_RUN_RECHECK_SECS as i64 + 1) * 1000;
        reconcile_settled_runs(after_window, &mut verified).await;
        assert!(
            verified.is_empty(),
            "no memo may outlive its candidate window: {verified:?}"
        );
    }

    /// The Agent answering `success = false` means its ledger says nothing about
    /// the row: the pass reports `Unknown`, leaves the row alone, and does *not*
    /// memoize it as verified — the next tick asks again.
    #[tokio::test]
    async fn an_unanswerable_ledger_read_leaves_the_row_for_the_next_tick() {
        let (_home, _thread, run_id) = settled_failure("reconcile-settled-unknown", "sess-unknown");
        let mock = mock_agent();
        // A *reply-level* failure (`success = false`), which is the shape the
        // Agent uses when it cannot resolve the session — not a data payload
        // carrying a `success` key, which arrives as a successful reply.
        mock.push(
            &format!("get_state#{run_id}"),
            Reply::Reject("session is not mine".into()),
        );

        let mut verified = HashSet::new();
        reconcile_settled_runs(store::now_millis(), &mut verified).await;

        assert!(
            verified.is_empty(),
            "a non-answer must not be memoized: {verified:?}"
        );
        assert_eq!(
            store::get_run(&run_id).expect("get").expect("some").status,
            "failed",
            "the row is untouched by a ledger read that failed"
        );
    }

    /// Two writers can move a row between the ledger read and the repair write.
    /// Both CAS writes then match nothing, and the pass records the row as
    /// `Verified` (its state was someone else's to settle) rather than erroring.
    #[tokio::test]
    async fn a_row_moved_by_another_writer_is_read_as_verified() {
        let home = TestHome::new("reconcile-settled-moved");
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-moved"));
        let run = seed_run(&thread.id);
        // The row is a live run: it is not in an unverified shape, so neither CAS
        // can touch it — exactly the state a concurrent pipeline settle leaves.
        let candidate = crate::store::UnverifiedRun {
            run_id: run.id.clone(),
            thread_id: thread.id.clone(),
            session_id: "sess-moved".to_string(),
            started_at: run.started_at,
        };
        let mock = mock_agent();

        // The Agent says the run is alive, so the revive path is the one taken.
        mock.push_run_state(&run.id, serde_json::json!({"activeRun": {"runId": run.id}}));
        let outcome = reconcile_settled_run_once(&candidate, &run.id)
            .await
            .expect("a moved row is not an error");
        assert!(
            matches!(outcome, SettledRunOutcome::Verified),
            "an unrevivable row is verified, not repaired"
        );
        assert_eq!(
            store::get_run(&run.id).expect("get").expect("some").status,
            "running",
            "the other writer's state stands"
        );

        // The Agent says it completed: the settle CAS also matches nothing.
        mock.push_run_state(
            &run.id,
            serde_json::json!({"requestedRun": {"runId": run.id, "status": "completed",
                "durationMs": 1500}}),
        );
        let outcome = reconcile_settled_run_once(&candidate, &run.id)
            .await
            .expect("a moved row is not an error");
        assert!(
            matches!(outcome, SettledRunOutcome::Verified),
            "a settle that changed no row is verified, not repaired"
        );
        assert_eq!(
            store::get_run(&run.id).expect("get").expect("some").status,
            "running",
            "a row another writer owns is never rewritten from this pass"
        );
    }

    /// A settled row the Agent is *holding* is restored as `queued`, not
    /// `running`.
    ///
    /// Both shapes mean "the Agent still owns this run", so both must be revived
    /// from the row the desktop guessed wrong; only the status may differ, and
    /// that difference is the whole fix. `running` would make this row the
    /// conversation's "latest run" — the view then opens a live preview for a run
    /// with no events, which is the second, empty 未来助手 bubble (2026-11-26).
    #[tokio::test]
    async fn a_settled_row_the_agent_holds_queued_is_revived_queued() {
        let (_home, _thread, run_id) = settled_failure("reconcile-settled-held", "sess-held");
        let mock = mock_agent();
        mock.push_run_state(
            &run_id,
            serde_json::json!({"activeRun": {"runId": "run-ahead"},
                "queuedRuns": [{"runId": run_id, "queuePosition": 1}]}),
        );

        let mut verified = HashSet::new();
        reconcile_settled_runs(store::now_millis(), &mut verified).await;

        let row = store::get_run(&run_id).expect("get").expect("some");
        assert_eq!(
            row.status,
            store::QUEUED_RUN_STATUS,
            "a held turn is queued again, not running: {row:?}"
        );
        assert_eq!(row.error_type.as_deref(), Some("queue_accepted"));
        assert_eq!(row.error_message, None);
        assert_eq!(row.ended_at, None, "a queued row has not ended");
    }

    /// The contrast case: the same repair, for a row whose run the Agent is
    /// actually executing. `running` is right here, and only here.
    #[tokio::test]
    async fn a_settled_row_the_agent_executes_is_revived_running() {
        let (_home, _thread, run_id) =
            settled_failure("reconcile-settled-executing", "sess-executing");
        let mock = mock_agent();
        mock.push_run_state(
            &run_id,
            serde_json::json!({"isStreaming": true, "activeRun": {"runId": run_id}}),
        );

        let mut verified = HashSet::new();
        reconcile_settled_runs(store::now_millis(), &mut verified).await;

        let row = store::get_run(&run_id).expect("get").expect("some");
        assert_eq!(row.status, "running", "{row:?}");
        assert_eq!(row.error_message, None);
        assert_eq!(row.error_type, None);
        assert_eq!(row.ended_at, None);
    }

    /// The repair side of the same pass, for contrast: a row that *is* still
    /// unverified is settled from the Agent's ledger, with the Agent's duration
    /// anchored on the row's own start time.
    #[tokio::test]
    async fn an_unverified_row_is_settled_from_the_agents_ledger() {
        let (_home, _thread, run_id) = settled_failure("reconcile-settled-repair", "sess-repair");
        let mock = mock_agent();
        mock.push_run_state(
            &run_id,
            serde_json::json!({"requestedRun": {"runId": run_id, "status": "completed",
                "durationMs": 1500}}),
        );

        let mut verified = HashSet::new();
        reconcile_settled_runs(store::now_millis(), &mut verified).await;

        let row = store::get_run(&run_id).expect("get").expect("some");
        assert_eq!(row.status, "completed", "{row:?}");
        let started = row.started_at.expect("the seeded row has a start");
        assert_eq!(
            row.ended_at,
            Some(started + 1500),
            "the ledger's duration is anchored on the row's start"
        );
    }

    // ── Fault recovery: abort, then read the marker back ───────────────────

    /// One live run row plus the `ActiveRun` snapshot the watchdog is handed.
    fn faulted_run(tag: &str, session: &str) -> (TestHome, store::ActiveRun, String) {
        let home = TestHome::new(tag);
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some(session));
        let run = seed_run(&thread.id);
        let active = store::ActiveRun {
            run_id: run.id.clone(),
            thread_id: thread.id.clone(),
            session_id: session.to_string(),
            created_at: run.created_at,
        };
        (home, active, run.id)
    }

    /// The Agent's ACK releases a dead lease; it does not say the run finished.
    /// The watchdog therefore aborts, reads the run state again, and settles the
    /// row only from the terminal marker that read returns.
    #[tokio::test]
    async fn a_faulted_lease_is_aborted_and_settled_from_the_marker_it_then_reports() {
        let (_home, active, run_id) = faulted_run("reconcile-fault", "sess-fault");
        let mock = mock_agent();
        mock.push_run_state(
            &run_id,
            serde_json::json!({
                "isStreaming": true,
                "activeRun": {"runId": run_id, "state": "cancellation_stuck"},
            }),
        );
        mock.push_run_state(
            &run_id,
            serde_json::json!({
                "requestedRun": {
                    "runId": run_id,
                    "status": "cancelled",
                    "error": "The runtime lease was released.",
                },
            }),
        );

        reconcile_active_run_once(&active, &run_id, WATCHDOG_GRACE_SECS)
            .await
            .expect("a recoverable fault is not an error");

        let aborts = mock.requests_of("abort");
        assert_eq!(aborts.len(), 1, "exactly one abort: {aborts:?}");
        assert_eq!(
            aborts[0].run_id, run_id,
            "the abort names the canonical run"
        );
        assert_eq!(
            mock.requests_of("get_state").len(),
            2,
            "one read to detect the fault, one to see what the abort left behind"
        );
        let row = store::get_run(&run_id).expect("get").expect("some");
        assert_eq!(row.status, "cancelled", "{row:?}");
        assert_eq!(row.error_type.as_deref(), Some("cancelled"));
        assert_eq!(
            row.error_message.as_deref(),
            Some("The runtime lease was released."),
            "the Agent's own error text is what the user sees"
        );
    }

    /// A refused abort is a fact the caller has to see: the row is left exactly
    /// as it was, and no second read claims a terminal state the Agent never
    /// agreed to.
    #[tokio::test]
    async fn a_refused_abort_is_an_error_and_leaves_the_row_alone() {
        let (_home, active, run_id) = faulted_run("reconcile-fault-refused", "sess-refused");
        let mock = mock_agent();
        mock.push_run_state(
            &run_id,
            serde_json::json!({
                "isStreaming": true,
                "activeRun": {"runId": run_id, "state": "cancellation_stuck"},
            }),
        );
        mock.push(
            "abort",
            Reply::Reject("run is not owned by this client".into()),
        );

        let error = reconcile_active_run_once(&active, &run_id, WATCHDOG_GRACE_SECS)
            .await
            .expect_err("a refused abort cannot be read as a repaired run");
        assert_eq!(error, "run is not owned by this client");
        assert_eq!(
            mock.requests_of("get_state").len(),
            1,
            "no read-back after a refusal"
        );
        assert_eq!(
            store::get_run(&run_id).expect("get").expect("some").status,
            "running",
            "the row keeps the state the lease left it in"
        );
    }

    /// The read-back can be a non-answer. Then nothing settles the row here: the
    /// pass returns `Ok` and the next tick asks again.
    #[tokio::test]
    async fn a_read_back_that_fails_settles_nothing() {
        let (_home, active, run_id) = faulted_run("reconcile-fault-silent", "sess-silent");
        let mock = mock_agent();
        mock.push_run_state(
            &run_id,
            serde_json::json!({
                "isStreaming": true,
                "activeRun": {"runId": run_id, "state": "persistence_degraded"},
            }),
        );
        mock.push(
            &format!("get_state#{run_id}"),
            Reply::Reject("ledger busy".into()),
        );

        reconcile_active_run_once(&active, &run_id, WATCHDOG_GRACE_SECS)
            .await
            .expect("a non-answer is not an error");

        assert_eq!(mock.requests_of("abort").len(), 1, "the abort still ran");
        assert_eq!(
            store::get_run(&run_id).expect("get").expect("some").status,
            "running"
        );
    }

    /// A conversation deleted while the watchdog held its snapshot is settled
    /// once, with the reason the user needs; the Agent is never asked about a
    /// run no session can carry.
    #[tokio::test]
    async fn a_run_whose_conversation_is_gone_is_settled_with_that_reason() {
        let home = TestHome::new("reconcile-thread-gone");
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-gone"));
        let run = seed_run(&thread.id);
        // The snapshot is taken first: the delete below is the race this arm
        // exists for.
        let active = store::ActiveRun {
            run_id: run.id.clone(),
            thread_id: thread.id.clone(),
            session_id: "sess-gone".to_string(),
            created_at: run.created_at,
        };
        store::delete_thread(&thread.id).expect("delete the conversation");
        let mock = mock_agent();

        reconcile_active_run_once(&active, &run.id, WATCHDOG_GRACE_SECS)
            .await
            .expect("an orphaned row is settled, not an error");

        assert!(
            store::get_run(&run.id).expect("get").is_none(),
            "the delete took the row with it"
        );
        assert!(
            mock.requests_of("get_state").is_empty(),
            "a run with no conversation is never put to the Agent: {:?}",
            mock.requests_of("get_state")
        );
    }

    /// A queued prompt that was folded into the run ahead never runs on its own
    /// (the Agent answers it with a `merged` terminal ack), and one the reader
    /// deleted never starts. Neither produces an `agent_end`, so their rows are
    /// settled from the Agent's own acks — and only those: a prompt still waiting
    /// its turn, or the run in flight, is left exactly as it is.
    #[tokio::test]
    async fn a_folded_or_dropped_queued_prompt_settles_and_a_waiting_one_does_not() {
        let home = TestHome::new("settle-queued-runs");
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-queue"));
        let folded = seed_run(&thread.id);
        let dropped = seed_run(&thread.id);
        let waiting = seed_run(&thread.id);
        let live = seed_run(&thread.id);
        let mock = mock_agent();
        mock.push_data(
            "get_state",
            serde_json::json!({
                "activeRun": {"runId": live.id},
                "queuedRuns": [
                    {"runId": waiting.id, "queuePosition": 1, "displayText": "not yet"}
                ],
                "recentTerminalAcks": [
                    {"runId": folded.id, "state": "terminal", "reason": "merged"},
                    {"runId": dropped.id, "state": "cancelled", "reason": "cancelled"}
                ]
            }),
        );

        settle_queued_runs("sess-queue", &thread.id).await;

        let status = |id: &str| store::get_run(id).expect("get run").expect("exists").status;
        assert_eq!(
            status(&folded.id),
            "completed",
            "a folded prompt arrived inside the run ahead — it is not lost"
        );
        assert_eq!(
            status(&dropped.id),
            "cancelled",
            "a prompt taken back out of the queue never ran"
        );
        assert_eq!(status(&waiting.id), "running", "its turn has not come yet");
        assert_eq!(
            status(&live.id),
            "running",
            "the run in flight is untouched"
        );
    }

    /// The scan costs one `get_state` per call, so it must not pay for calls it
    /// cannot use: a conversation with nothing running is answered from the
    /// store alone, and a row that cannot even be looked up is left exactly as
    /// it was rather than settled on an absence the scan never observed.
    ///
    /// What this pins, measured: the store read failing (`list_runs`) is the arm
    /// this drives — with `HOME` removed the scan cannot list the conversation's
    /// runs at all, so it gives up before asking anyone. The Agent-side arms of
    /// the same function (`connect_agent` failing, `execute_command` failing, a
    /// `success: false` reply) need a socket path that points nowhere instead of
    /// a missing `HOME`, and stay OPEN until one is built.
    #[tokio::test]
    async fn a_quiet_conversation_and_an_unreadable_store_settle_nothing() {
        let home = TestHome::new("settle-queued-quiet");
        let workspace = seed_workspace(home.path(), "ws");
        let quiet = seed_thread(&workspace.id, Some("sess-quiet"));
        let mock = mock_agent();

        settle_queued_runs("sess-quiet", &quiet.id).await;
        assert!(
            mock.requests_of("get_state").is_empty(),
            "nothing is running, so the Agent is not asked: {:?}",
            mock.requests_of("get_state")
        );

        // Now with a row that is not terminal, but no Agent listening: the scan
        // gives up quietly. Settling here would report a run the Agent may still
        // own as finished.
        let unreached = seed_thread(&workspace.id, Some("sess-unreached"));
        let queued = seed_run(&unreached.id);
        let previous = break_home();
        settle_queued_runs("sess-unreached", &unreached.id).await;
        restore_home(previous);
        let record = store::get_run(&queued.id)
            .expect("get run")
            .expect("exists");
        assert_eq!(
            record.status, "running",
            "an unreachable Agent is not evidence that the prompt died"
        );
    }

    /// A queued prompt the Agent answers with `cancelled` or `failed` never ran,
    /// and the reader is owed the reason it did not: the Agent's own wording when
    /// it gave one, and the queue's plain sentence when it did not. An ack that
    /// names no run belongs to nobody and must not stop the scan.
    #[tokio::test]
    async fn a_dropped_prompt_carries_the_agents_reason_or_the_queues_own() {
        let home = TestHome::new("settle-queued-reasons");
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-reasons"));
        let dropped = seed_run(&thread.id);
        let broken = seed_run(&thread.id);
        let explained = seed_run(&thread.id);
        let unnamed = seed_run(&thread.id);
        let mock = mock_agent();
        mock.push_data(
            "get_state",
            serde_json::json!({
                "recentTerminalAcks": [
                    {"runId": dropped.id, "state": "cancelled"},
                    {"runId": broken.id, "state": "failed"},
                    {"runId": explained.id, "state": "failed", "reason": "provider down"},
                    {"state": "cancelled", "reason": "no run identity"}
                ]
            }),
        );

        settle_queued_runs("sess-reasons", &thread.id).await;

        let record = |id: &str| store::get_run(id).expect("get run").expect("exists");
        let dropped = record(&dropped.id);
        assert_eq!(dropped.status, "cancelled");
        assert_eq!(
            dropped.error_message.as_deref(),
            Some("Removed from the send queue."),
            "a cancellation without a reason still says what happened"
        );
        let broken = record(&broken.id);
        assert_eq!(broken.status, "failed");
        assert_eq!(
            broken.error_message.as_deref(),
            Some("Future Agent could not queue this message."),
            "a failure without a reason still says what happened"
        );
        let explained = record(&explained.id);
        assert_eq!(
            explained.error_message.as_deref(),
            Some("Future Agent could not queue this message (provider down)."),
            "the Agent's own reason travels with the failure"
        );
        assert_eq!(
            record(&unnamed.id).status,
            "running",
            "an ack naming no run settles nothing — and does not stop the scan"
        );
    }

    /// The scan's three Agent-side refusals: an endpoint nothing answers on, a
    /// transport error, and an Agent that answers `success: false`.
    ///
    /// All three look identical from the store's side — rows that are not
    /// terminal — and none of them is evidence that a prompt died. The Agent may
    /// still own the run, so every row is left exactly as it was rather than
    /// settled on a refusal that says nothing about the work.
    #[tokio::test]
    async fn an_agent_that_refuses_the_scan_leaves_the_queue_alone() {
        let home = TestHome::new("settle-queued-agent-refusals");
        let workspace = seed_workspace(home.path(), "ws");
        // The mock guard is also the process-wide lock every test that drives the
        // shared channel holds, so moving the endpoint below cannot race another
        // test's connection. The endpoint is restored before this test returns.
        let mock = mock_agent();
        let endpoint = std::env::var("FUTURE_AGENT_GRPC_ADDR").expect("mock endpoint");
        let status = |id: &str| store::get_run(id).expect("get run").expect("exists").status;

        // (a) Nothing listens: `connect_agent` fails before any request exists.
        let unreachable = seed_thread(&workspace.id, Some("sess-unreachable-agent"));
        let queued = seed_run(&unreachable.id);
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", "http://[::1");
        settle_queued_runs("sess-unreachable-agent", &unreachable.id).await;
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", &endpoint);
        assert_eq!(
            status(&queued.id),
            "running",
            "an endpoint nothing answers on is not a verdict about the prompt"
        );

        // (b) The connection is refused in transport: same conclusion.
        let transport = seed_thread(&workspace.id, Some("sess-transport-refused"));
        let queued = seed_run(&transport.id);
        mock.push(
            "get_state",
            Reply::Status(tonic::Code::Unavailable, "agent is down"),
        );
        settle_queued_runs("sess-transport-refused", &transport.id).await;
        assert_eq!(
            status(&queued.id),
            "running",
            "a transport error carries no acknowledgement to settle from"
        );

        // (c) The Agent answers, and answers "no": it named no ack, so there is
        // nothing to settle the row from either.
        let refusing = seed_thread(&workspace.id, Some("sess-answer-refused"));
        let queued = seed_run(&refusing.id);
        mock.push("get_state", Reply::Reject("no session".to_string()));
        settle_queued_runs("sess-answer-refused", &refusing.id).await;
        assert_eq!(
            status(&queued.id),
            "running",
            "a refused state read is not an empty acknowledgement list"
        );
    }

    /// An ack whose state this build does not know is not folded into any of the
    /// four it does: a newer Agent naming a fifth outcome must leave the row
    /// where it is, to be settled once both ends agree on what it means.
    #[tokio::test]
    async fn an_ack_state_this_build_does_not_know_leaves_the_row_alone() {
        let home = TestHome::new("settle-queued-runs-unknown-ack");
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-unknown"));
        let run = seed_run(&thread.id);
        let mock = mock_agent();
        mock.push_data(
            "get_state",
            serde_json::json!({
                "queuedRuns": [],
                "recentTerminalAcks": [
                    {"runId": run.id, "state": "superseded", "reason": "a state from a newer Agent"}
                ]
            }),
        );

        settle_queued_runs("sess-unknown", &thread.id).await;

        let row = store::get_run(&run.id).expect("get").expect("exists");
        assert_eq!(
            row.status, "running",
            "an unrecognised ack settles nothing: {row:?}"
        );
        assert!(
            row.error_type.is_none(),
            "and it writes no reason a client would render: {row:?}"
        );
    }

    /// The sweep never invents a state: a row the Agent has no ack for is left
    /// alone, because "not in the queue any more" cannot tell a folded run from
    /// one the Agent simply has not started.
    #[tokio::test]
    async fn a_row_without_a_terminal_ack_is_left_alone() {
        let home = TestHome::new("settle-queued-runs-no-ack");
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-noack"));
        let run = seed_run(&thread.id);
        let mock = mock_agent();
        mock.push_data("get_state", serde_json::json!({ "queuedRuns": [] }));

        settle_queued_runs("sess-noack", &thread.id).await;

        assert_eq!(
            store::get_run(&run.id)
                .expect("get")
                .expect("exists")
                .status,
            "running"
        );
    }
}
