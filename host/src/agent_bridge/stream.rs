//! Consumes the Future Agent event stream for a single prompt: accumulates
//! assistant text, drives the approval wait-state, and forwards every event to
//! the persistence projection. Returns the assembled assistant text once the
//! agent signals `agent_end`.

use tokio::time::{sleep, timeout, Duration};
use tonic::Code;

use super::{
    connect_agent,
    persist::{persist_run_event, requires_gui_projection},
};
use future_rpc::proto::StreamRequest;

const AGENT_EVENT_STREAM_TIMEOUT_SECS: u64 = 600;

/// Idle timeout for one stream read while the run is not parked on an
/// approval. The 600s production budget is unexercisable in real time, so
/// tests override it via env (a cfg(test)-only seam).
fn agent_event_stream_timeout() -> Duration {
    #[cfg(test)]
    if let Some(ms) = std::env::var("FUTURE_TEST_AGENT_STREAM_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    {
        return Duration::from_millis(ms);
    }
    Duration::from_secs(AGENT_EVENT_STREAM_TIMEOUT_SECS)
}

/// Outcome of collecting one canonical Agent run. `RunGone` is distinct from a
/// transient/`App` failure: the Agent explicitly does not recognize the run
/// (it rolled over, restarted, or already settled and dropped the ring), so the
/// caller must reconcile the local row from the Agent's journal (`get_state`)
/// instead of retrying the attach or marking the run failed.
#[derive(Debug)]
pub(super) enum CollectError {
    App(crate::Error),
    RunGone(String),
}

impl From<crate::Error> for CollectError {
    fn from(error: crate::Error) -> Self {
        CollectError::App(error)
    }
}

impl From<String> for CollectError {
    fn from(error: String) -> Self {
        CollectError::App(error.into())
    }
}

impl From<CollectError> for crate::Error {
    fn from(error: CollectError) -> Self {
        match error {
            CollectError::App(error) => error,
            CollectError::RunGone(reason) => {
                crate::Error::from(format!("Future Agent run no longer active: {reason}"))
            }
        }
    }
}

/// Why an `atomic_attach` failed. Only `FailedPrecondition` / `NotFound` mean the
/// run is gone; everything else (connect failure, unknown code) is a transient
/// the reconnect loop should retry.
enum AttachFailure {
    Transient(String),
    RunGone(String),
    Fatal(String),
}

/// Transport and server-lifecycle failures are recoverable: the Agent
/// supervisor may still be restarting, or the machine may just have resumed
/// from sleep. Contract/auth/request-shape failures cannot improve by waiting.
fn retryable_stream_code(code: Code) -> bool {
    matches!(
        code,
        Code::Cancelled
            | Code::Unknown
            | Code::DeadlineExceeded
            | Code::ResourceExhausted
            | Code::Aborted
            | Code::Internal
            | Code::Unavailable
            | Code::DataLoss
    )
}

/// Project GUI-owned run state on a blocking thread. Raw events are already
/// durable in the Agent journal, so token-heavy events bypass this work and
/// only invalidate the live frontend projection. Projection-bearing events are
/// awaited to preserve their SQLite/tool lifecycle order.
pub(super) async fn persist_run_event_off_thread(
    thread_id: &str,
    run_id: Option<&str>,
    event_type: String,
    data: String,
    sequence: i64,
) {
    let Some(run_id) = run_id else {
        return;
    };
    let status = if event_type == "agent_end" {
        "finalizing"
    } else {
        "running"
    }
    .to_string();

    if !requires_gui_projection(&event_type) {
        crate::emit_thread_runtime_updated(
            thread_id.to_string(),
            run_id.to_string(),
            status,
            false,
        );
        return;
    }

    let thread_id = thread_id.to_string();
    let run_id = run_id.to_string();
    let emitted_run_id = run_id.clone();
    let _ = crate::runtime::run_blocking(move || {
        persist_run_event(Some(&run_id), &event_type, &data, sequence);
        crate::emit_thread_runtime_updated(thread_id, emitted_run_id, status, false);
    })
    .await;
}

pub(super) async fn replace_projection_off_thread(
    thread_id: &str,
    local_run_id: Option<&str>,
    events: Vec<(String, String, i64)>,
) {
    let thread_id = thread_id.to_string();
    let local_run_id = local_run_id.map(str::to_string);
    let emitted_run_id = local_run_id.clone();
    let terminal = events
        .iter()
        .any(|(event_type, _, _)| event_type == "agent_end");
    let _ = crate::runtime::run_blocking(move || {
        if let Some(run_id) = local_run_id.as_deref() {
            // The Agent snapshot is already its canonical journal projection.
            // Fold it only into derived SQLite records; GUI raw-event JSONL is
            // legacy read-only and must never be rewritten here.
            for (event_type, data, sequence) in events {
                persist_run_event(Some(run_id), &event_type, &data, sequence);
            }
        }
        if let Some(run_id) = emitted_run_id {
            crate::emit_thread_runtime_updated(
                thread_id,
                run_id,
                if terminal { "finalizing" } else { "running" }.to_string(),
                true,
            );
        }
    })
    .await;
}

/// The assembled assistant text plus whether the stream reached a clean
/// `agent_end`. `complete == false` means the stream ended (server closed it,
/// agent restarted mid-reply) before signalling completion — the text is a
/// prefix, not the whole answer, and the caller must mark the run `failed`
/// rather than persist a silently truncated reply as `completed`.
#[derive(Debug)]
pub(super) struct AgentResponse {
    pub content: String,
    pub complete: bool,
    pub termination_kind: Option<String>,
    /// The reply closed by offering the reader a choice (see
    /// [`crate::prompt::choice_card`]). Carried on `agent_end` by the Agent; a
    /// stream that ended before one carries it is `false`, which reads as "no
    /// card" — the same answer every producer before the field gave.
    pub offers_choice: bool,
}

pub(super) async fn collect_agent_response(
    local_run_id: Option<&str>,
    canonical_run_id: &str,
    session_id: &str,
    thread_id: &str,
) -> Result<AgentResponse, CollectError> {
    let mut content = String::new();
    let mut waiting_for_approval = false;
    // The collector only runs for freshly accepted prompts: the Agent journal
    // holds no earlier events for this run, so attach from the start. The GUI
    // keeps no durable event copy to resume from (the Agent journal is the
    // source of truth); a mid-collect reconnect resumes from `last_idx` below,
    // and a forced re-attach replays through the gap check.
    let mut last_idx: i64 = -1;
    let mut content_cursors = future_rpc::content_range::ContentCursors::default();
    let mut reconnect_attempt = 0_u32;

    let (clean_end, termination_kind, offers_choice) = 'attach: loop {
        let attach_result = async {
            let mut client = connect_agent()
                .await
                .map_err(|error| AttachFailure::Transient(error.to_string()))?;
            client
                .stream_events(StreamRequest {
                    event_types: vec![],
                    session_id: session_id.to_string(),
                    run_id: canonical_run_id.to_string(),
                    after_idx: last_idx,
                    atomic_attach: true,
                    global_events: false,
                })
                .await
                .map(|response| response.into_inner())
                .map_err(|status| match status.code() {
                    // The Agent no longer has this run (rolled over, restarted,
                    // or settled and dropped the ring). Not retryable: the run is
                    // gone, so the caller must reconcile from the journal.
                    Code::FailedPrecondition | Code::NotFound => {
                        AttachFailure::RunGone(status.to_string())
                    }
                    code if retryable_stream_code(code) => {
                        AttachFailure::Transient(status.to_string())
                    }
                    _ => AttachFailure::Fatal(status.to_string()),
                })
        }
        .await;

        let mut stream = match attach_result {
            Ok(stream) => stream,
            Err(AttachFailure::RunGone(reason)) => return Err(CollectError::RunGone(reason)),
            Err(AttachFailure::Fatal(reason)) => return Err(reason.into()),
            Err(AttachFailure::Transient(stream_error)) => {
                reconnect_attempt = reconnect_attempt.saturating_add(1);
                if reconnect_attempt == 1 {
                    tracing::warn!(event = "agent_stream_interrupted", run_id = canonical_run_id,
                        last_idx, error = %stream_error, "Agent stream interrupted; reattaching");
                }
                tracing::debug!(event = "collect_agent_response", canonical_run_id = %canonical_run_id, last_idx = last_idx, reconnect_attempt = reconnect_attempt, error = %stream_error,
                    "FutureOS reattaching Agent run {canonical_run_id} after idx {last_idx} \
                     (attempt {reconnect_attempt}): {stream_error}"
                );
                sleep(reconnect_delay(reconnect_attempt)).await;
                continue;
            }
        };

        let stream_error = loop {
            let next_event = if waiting_for_approval {
                stream.message().await
            } else {
                match timeout(agent_event_stream_timeout(), stream.message()).await {
                    Ok(result) => result,
                    Err(_) => {
                        break "Future Agent response timed out.".to_string();
                    }
                }
            };

            let next_event = match next_event {
                Ok(event) => event,
                Err(error) => {
                    if !retryable_stream_code(error.code()) {
                        return Err(format!("Future Agent event stream failed: {error}").into());
                    }
                    break format!("Future Agent event stream failed: {error}");
                }
            };

            let Some(event) = next_event else {
                break "Future Agent event stream closed before the run terminal.".to_string();
            };
            reconnect_attempt = 0;

            // `StreamEvents` attaches to one session broadcaster. Even an
            // atomic run attachment therefore continues to receive settings
            // changes, which are deliberately session-scoped (`run_id == ""`
            // with their own monotonic `session_idx`). The long-lived observer
            // owns forwarding those events to the UI/remote clients; this
            // collector must leave the active run untouched and keep waiting
            // for its next run-scoped event. In particular, changing model or
            // thinking level applies to the session's next LLM request without
            // interrupting the response already streaming.
            //
            // A frame with no run id is session- or transport-scoped: a
            // settings broadcast carries its own `session_idx`, a keepalive
            // `ping` carries `-1` because it is not journaled, and any other
            // unrecorded session frame does the same. None of them can name the
            // run this collector waits on (its id is non-empty), so only a
            // frame that carries a run id can belong to another run.
            if event.run_id.is_empty() {
                continue;
            }

            if event.run_id != canonical_run_id {
                return Err(format!(
                    "Future Agent sent event for run {}, expected {canonical_run_id}",
                    event.run_id
                )
                .into());
            }

            if event.projection_snapshot {
                if event.snapshot_cursor < last_idx {
                    continue;
                }
                let snapshot_events: Vec<(String, String, i64)> = event
                    .snapshot_events
                    .iter()
                    .map(|projected| {
                        (
                            projected.r#type.clone(),
                            future_rpc::decode::projected_event_data_json(projected),
                            projected.idx,
                        )
                    })
                    .collect();
                replace_projection_off_thread(thread_id, local_run_id, snapshot_events).await;

                content.clear();
                content_cursors.clear();
                waiting_for_approval = false;
                let mut snapshot_terminal = None;
                for projected in &event.snapshot_events {
                    let projected_data = future_rpc::decode::projected_event_data_json(projected);
                    let mut data: serde_json::Value =
                        serde_json::from_str(&projected_data).map_err(|error| error.to_string())?;
                    content_cursors.apply(
                        canonical_run_id,
                        event.epoch,
                        &projected.r#type,
                        &mut data,
                    )?;
                    let projected_data = data.to_string();
                    match fold_response_event(
                        &projected.r#type,
                        &projected_data,
                        &mut content,
                        &mut waiting_for_approval,
                    )? {
                        FoldOutcome::Continue => {}
                        FoldOutcome::Terminal {
                            clean,
                            termination_kind,
                            offers_choice,
                        } => {
                            snapshot_terminal = Some((clean, termination_kind, offers_choice));
                        }
                    }
                }
                last_idx = event.snapshot_cursor;
                if let Some(terminal) = snapshot_terminal {
                    break 'attach terminal;
                }
                continue;
            }

            if event.r#type == "stream_gap" {
                break "Future Agent reported a legacy stream gap without a projection snapshot"
                    .to_string();
            }
            if event.idx <= last_idx {
                continue;
            }
            let mut range_data: serde_json::Value =
                serde_json::from_str(&future_rpc::decode::event_data_json(&event))
                    .unwrap_or(serde_json::Value::Null);
            if !future_rpc::content_range::covers_next(
                &range_data,
                last_idx.saturating_add(1),
                event.idx,
            ) {
                // Drop this stream and atomically reattach from the last
                // confirmed cursor. The Agent will return either the missing
                // tail or a full projection snapshot if the ring rolled over.
                break format!(
                    "Future Agent event gap for run {canonical_run_id}: expected {}, received {}",
                    last_idx.saturating_add(1),
                    event.idx
                );
            }
            if future_rpc::content_body::needs_hydration(&event.r#type, &range_data) {
                let mut client = connect_agent().await?;
                future_rpc::content_body::hydrate_required(
                    &mut client,
                    session_id,
                    canonical_run_id,
                    &event.r#type,
                    &mut range_data,
                )
                .await
                .map_err(crate::Error::from)?;
            }
            last_idx = event.idx;

            // Canonical event payload (byte-stable while the agent dual-writes
            // `data`; the typed reconstruction takes over once `data` is
            // retired). Persistence and the content fold read the same string.
            content_cursors.apply(
                canonical_run_id,
                event.epoch,
                &event.r#type,
                &mut range_data,
            )?;
            let event_data = range_data.to_string();
            persist_run_event_off_thread(
                thread_id,
                local_run_id,
                event.r#type.clone(),
                event_data.clone(),
                event.idx,
            )
            .await;
            // Remote mirroring is owned by the session observer (sole NATS
            // publisher — its atomic-attach replay keeps the mirrored sequence
            // gap-free, which two independent publishers could not guarantee).
            match fold_response_event(
                &event.r#type,
                &event_data,
                &mut content,
                &mut waiting_for_approval,
            )? {
                FoldOutcome::Continue => {}
                FoldOutcome::Terminal {
                    clean,
                    termination_kind,
                    offers_choice,
                } => {
                    crate::request_scope::release_run(session_id, canonical_run_id);
                    break 'attach (clean, termination_kind, offers_choice);
                }
            }
        };

        reconnect_attempt = reconnect_attempt.saturating_add(1);
        if reconnect_attempt == 1 {
            tracing::warn!(event = "agent_stream_interrupted", run_id = canonical_run_id,
                        last_idx, error = %stream_error, "Agent stream interrupted; reattaching");
        }
        tracing::debug!(event = "collect_agent_response", canonical_run_id = %canonical_run_id, last_idx = last_idx, reconnect_attempt = reconnect_attempt, error = %stream_error,
            "FutureOS reattaching Agent run {canonical_run_id} after idx {last_idx} \
             (attempt {reconnect_attempt}): {stream_error}"
        );
        sleep(reconnect_delay(reconnect_attempt)).await;
    };

    crate::request_scope::release_run(session_id, canonical_run_id);
    Ok(AgentResponse {
        content,
        complete: clean_end,
        termination_kind,
        offers_choice,
    })
}

fn reconnect_delay(attempt: u32) -> Duration {
    Duration::from_millis((100_u64 << attempt.min(4)).min(2_000))
}

enum FoldOutcome {
    Continue,
    Terminal {
        clean: bool,
        termination_kind: Option<String>,
        offers_choice: bool,
    },
}

fn fold_response_event(
    event_type: &str,
    data: &str,
    content: &mut String,
    waiting_for_approval: &mut bool,
) -> Result<FoldOutcome, crate::Error> {
    match event_type {
        "approval_request" => {
            *waiting_for_approval = true;
        }
        "approval_decision" => {
            *waiting_for_approval = false;
        }
        "text_chunk" => {
            if let Some(text) = event_text(data) {
                content.push_str(&text);
            }
        }
        "agent_end" => {
            let value: serde_json::Value =
                serde_json::from_str(data).unwrap_or(serde_json::Value::Null);
            if matches!(
                value.get("state").and_then(|state| state.as_str()),
                Some("error" | "failed")
            ) {
                return Err(value
                    .get("error")
                    .and_then(|error| error.as_str())
                    .unwrap_or("[SOFTWARE_ERROR] Agent failed to finalize the response")
                    .into());
            }
            return Ok(FoldOutcome::Terminal {
                clean: !agent_end_incomplete(data),
                termination_kind: agent_end_termination_kind(data),
                offers_choice: value
                    .get("offers_choice")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
            });
        }
        "error" => {
            return Err(event_error(data)
                .unwrap_or_else(|| "Future Agent returned an error event.".to_string())
                .into());
        }
        _ => {}
    }
    Ok(FoldOutcome::Continue)
}

/// How an `agent_end` says the run ended.
///
/// One predicate, three readers: [`agent_end_incomplete`] (may this reply be
/// persisted as a clean completion?), the settlement of the run row, and the
/// termination classification. They used to be derived separately, which is how
/// a run the Agent had *cancelled* was recorded as an unexplained failure by the
/// observer and as `cancelled` by the watchdog — 29 rows, 12 of them in one
/// morning (2026-11-02).
pub(super) enum AgentEndOutcome {
    /// The Agent finished on its own.
    Completed,
    /// Not a clean finish. `state` is the state the Agent named, or empty when
    /// it named none (or named a finish it then contradicted with an error), so
    /// the settlement falls back to its conservative generic failure.
    Unfinished {
        state: String,
        error: Option<String>,
    },
}

/// Returns true when an `agent_end` event's data marks the reply as incomplete —
/// i.e. the LLM stream was truncated before a genuine finish. Such a reply is a
/// prefix and must not be persisted as a clean completion.
///
/// `cancelled` and `interrupted_by_restart` belong here, and used to be missing:
/// the Agent labels a run it had cut off exactly that way, and the two states
/// fell through to "clean", so a run a restarted Agent had killed was recorded
/// as `completed` with an empty answer and no trace of why (2026-10-27: an
/// hourly sweep lost its whole turn to an Agent restart and the ledger said
/// `completed`). A terminal that carries an `error` is not a success either,
/// whatever `state` it names.
pub(super) fn agent_end_incomplete(data: &str) -> bool {
    matches!(agent_end_outcome(data), AgentEndOutcome::Unfinished { .. })
}

/// Whether a settled run's reply closed by offering the reader a choice.
///
/// The Agent commits this with the run (`agent_end.offers_choice`), for the
/// clients that list conversations without holding their text. Absent means no
/// card — every producer that predates the field, and every reply that ends in
/// prose.
pub(super) fn agent_end_offers_choice(data: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(data)
        .ok()
        .and_then(|value| {
            value
                .get("offers_choice")
                .and_then(serde_json::Value::as_bool)
        })
        .unwrap_or(false)
}

/// The same decision as [`agent_end_incomplete`], keeping the state and error
/// it was derived from so a caller can mirror the Agent's own ending onto the
/// run row instead of flattening every non-finish into one generic failure.
pub(super) fn agent_end_outcome(data: &str) -> AgentEndOutcome {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(data) else {
        // Unparseable terminal data cannot vouch for a finished answer.
        return AgentEndOutcome::Unfinished {
            state: String::new(),
            error: None,
        };
    };
    let state = value.get("state").and_then(|state| state.as_str());
    let error = value
        .get("error")
        .and_then(|error| error.as_str())
        .filter(|error| !error.trim().is_empty());
    let named_incomplete =
        value.get("reason").and_then(|reason| reason.as_str()) == Some("incomplete");
    // The states that mean the Agent finished on its own. `complete` is the
    // same answer under the spelling older producers used. An `agent_end` with
    // no `state` at all is the older shape every other client still produces,
    // and is read as a clean end: absence is not evidence of a cut-off run,
    // only a named non-finish state is.
    let clean_state = matches!(state, Some("completed" | "complete") | None);
    if clean_state && error.is_none() && !named_incomplete {
        return AgentEndOutcome::Completed;
    }
    // A clean-looking state that still carries an error or an explicit
    // `reason: incomplete` is not evidence of a finish. Drop the state so the
    // settlement cannot read it as `completed`, exactly as before this split.
    //
    // Every other state — `incomplete` | `interrupted` |
    // `interrupted_by_restart` | `cancelled` | `error` | `failed`, and any
    // state a later Agent adds — is passed through. An unknown state is read as
    // *not* finished on purpose: a new non-finish state then fails loudly (one
    // word to add here) instead of quietly passing as a completed run, which is
    // the bug this list exists to prevent.
    AgentEndOutcome::Unfinished {
        state: if clean_state {
            String::new()
        } else {
            state.unwrap_or_default().to_string()
        },
        error: error.map(str::to_string),
    }
}

fn agent_end_termination_kind(data: &str) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(data).ok()?;
    if !agent_end_incomplete(data) {
        return None;
    }
    let state = value.get("state").and_then(|state| state.as_str());
    // The run's own ending outranks how the model stream was cut: a cancelled
    // or restarted run must not be reported as a provider problem.
    match state {
        Some("cancelled") => return Some("run_cancelled".to_string()),
        Some("interrupted_by_restart") => return Some("interrupted_by_restart".to_string()),
        _ => {}
    }
    let detected_by = value
        .get("truncation")
        .and_then(|truncation| truncation.get("detected_by"))
        .and_then(|reason| reason.as_str())
        .unwrap_or_default();
    let kind = match detected_by {
        "upstream_disconnected" => "upstream_disconnected",
        "request_timeout" | "idle_timeout" => "response_timeout",
        "finish_length" => "output_limit",
        "finish_content_filter" => "model_content_filter",
        "finish_error" | "model_response_error" => "model_response_error",
        "model_paused" => "model_paused",
        "provider_cancelled" => "provider_cancelled",
        _ => match state {
            Some("error" | "failed") => "agent_failed",
            _ => "response_unconfirmed",
        },
    };
    Some(kind.to_string())
}

pub(super) fn termination_error(kind: Option<&str>) -> &'static str {
    match kind {
        Some("run_cancelled") => "[RUN_CANCELLED] run was cancelled before it answered",
        Some("interrupted_by_restart") => {
            "[INTERRUPTED_BY_RESTART] the Agent restarted before this run answered"
        }
        Some("agent_failed") => "[AGENT_FAILED] the Agent failed to finish the response",
        Some("upstream_disconnected") => "[UPSTREAM_DISCONNECTED] response interrupted",
        Some("response_timeout") => "[RESPONSE_TIMEOUT] response timed out",
        Some("output_limit") => "[OUTPUT_LIMIT] model output limit reached",
        Some("model_content_filter") => "[MODEL_CONTENT_FILTER] provider restricted output",
        Some("model_response_error") => "[MODEL_RESPONSE_ERROR] invalid model response",
        Some("model_paused") => "[MODEL_PAUSED] provider paused generation",
        Some("provider_cancelled") => "[PROVIDER_CANCELLED] provider cancelled generation",
        Some("run_queued") => "[RUN_QUEUED] run accepted and queued behind an older run",
        _ => "[RESPONSE_UNCONFIRMED] response ended without confirmed completion",
    }
}

fn event_text(data: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(data)
        .ok()
        .and_then(|value| {
            value
                .get("text")
                .and_then(|text| text.as_str())
                .map(str::to_string)
        })
}

fn event_error(data: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(data)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .or_else(|| value.get("message"))
                .and_then(|error| error.as_str())
                .map(str::to_string)
        })
}

#[cfg(test)]
mod tests {
    use super::{
        agent_end_incomplete, agent_end_offers_choice, fold_response_event, reconnect_delay,
        FoldOutcome,
    };

    #[test]
    fn terminal_reason_categories_survive_live_and_snapshot_paths() {
        for (reason, code) in [
            ("eof_no_terminal", "RESPONSE_UNCONFIRMED"),
            ("finish_incomplete", "RESPONSE_UNCONFIRMED"),
            ("finish_unknown", "RESPONSE_UNCONFIRMED"),
            ("upstream_disconnected", "UPSTREAM_DISCONNECTED"),
            ("request_timeout", "RESPONSE_TIMEOUT"),
            ("finish_length", "OUTPUT_LIMIT"),
            ("finish_content_filter", "MODEL_CONTENT_FILTER"),
            ("model_paused", "MODEL_PAUSED"),
            ("provider_cancelled", "PROVIDER_CANCELLED"),
        ] {
            let data =
                serde_json::json!({"state":"incomplete","truncation":{"detected_by":reason}})
                    .to_string();
            assert!(agent_end_incomplete(&data));
            let kind = super::agent_end_termination_kind(&data);
            assert!(super::termination_error(kind.as_deref()).starts_with(&format!("[{code}]")));
        }
        let mut content = "kept".to_string();
        assert!(fold_response_event(
            "agent_end",
            r#"{"state":"error","error":"Session persistence failed"}"#,
            &mut content,
            &mut false
        )
        .is_err());
        assert_eq!(content, "kept");
    }

    #[test]
    fn incomplete_reason_marks_truncated() {
        // Truncated stream: run loop emits agent_end reason "incomplete".
        assert!(agent_end_incomplete(r#"{"reason":"incomplete"}"#));
        assert!(agent_end_incomplete(
            r#"{"reason":"incomplete","stop_reason":"truncated"}"#
        ));
    }

    #[test]
    fn clean_reasons_are_not_truncated() {
        assert!(!agent_end_incomplete(r#"{"reason":"complete"}"#));
        assert!(!agent_end_incomplete(r#"{"reason":"stop_condition"}"#));
        assert!(!agent_end_incomplete(r#"{"reason":"interrupted"}"#));
        // Legacy valid terminal events can omit reason. Invalid JSON cannot
        // establish successful completion.
        assert!(!agent_end_incomplete(r#"{"usage":{}}"#));
        assert!(agent_end_incomplete("not json"));
    }

    #[test]
    fn projection_events_rebuild_response_and_terminal_state() {
        let mut content = String::new();
        let mut waiting = false;
        assert!(matches!(
            fold_response_event(
                "text_chunk",
                r#"{"text":"restored answer"}"#,
                &mut content,
                &mut waiting
            )
            .unwrap(),
            FoldOutcome::Continue
        ));
        assert_eq!(content, "restored answer");
        assert!(matches!(
            fold_response_event(
                "agent_end",
                r#"{"reason":"complete"}"#,
                &mut content,
                &mut waiting
            )
            .unwrap(),
            FoldOutcome::Terminal { clean: true, .. }
        ));
    }

    #[test]
    fn incomplete_agent_end_preserves_the_user_facing_failure_kind() {
        let mut content = String::new();
        let mut waiting = false;
        let outcome = fold_response_event(
            "agent_end",
            r#"{"reason":"incomplete","truncation":{"detected_by":"upstream_disconnected"}}"#,
            &mut content,
            &mut waiting,
        )
        .unwrap();
        assert!(matches!(
            outcome,
            FoldOutcome::Terminal {
                clean: false,
                termination_kind: Some(kind),
                ..
            } if kind == "upstream_disconnected"
        ));
    }

    #[test]
    fn reconnect_backoff_is_bounded() {
        assert!(reconnect_delay(1) < reconnect_delay(2));
        assert_eq!(
            reconnect_delay(u32::MAX),
            std::time::Duration::from_millis(1_600)
        );
    }

    // ── collect_agent_response against the scripted mock ────────────────

    use super::super::test_support::{
        mock_agent, seed_run, seed_thread, seed_workspace, stream_event, StreamScript, TestHome,
    };
    use super::{collect_agent_response, CollectError};
    use future_rpc::proto::ProjectedRunEvent;

    fn projected(event_type: &str, data: &str, idx: i64) -> ProjectedRunEvent {
        ProjectedRunEvent {
            r#type: event_type.to_string(),
            data: data.to_string(),
            idx,
            payload: None,
        }
    }

    fn snapshot_event(
        run_id: &str,
        cursor: i64,
        events: Vec<ProjectedRunEvent>,
    ) -> future_rpc::proto::StreamEvent {
        future_rpc::proto::StreamEvent {
            projection_snapshot: true,
            snapshot_cursor: cursor,
            snapshot_events: events,
            run_id: run_id.to_string(),
            ..Default::default()
        }
    }

    fn session_event(
        event_type: &str,
        session_idx: i64,
        data: &str,
    ) -> future_rpc::proto::StreamEvent {
        future_rpc::proto::StreamEvent {
            r#type: event_type.to_string(),
            data: data.to_string(),
            run_id: String::new(),
            idx: -1,
            session_idx,
            ..Default::default()
        }
    }

    /// A clean one-shot run: text then a complete agent_end.
    #[tokio::test]
    async fn collect_clean_run_assembles_content() {
        let mock = mock_agent();
        mock.push_stream(StreamScript::Events(
            vec![
                stream_event("run-1", 0, "text_chunk", r#"{"text":"hello"}"#),
                stream_event("run-1", 1, "text_chunk", r#"{"text":" world"}"#),
                stream_event("run-1", 2, "agent_end", r#"{"reason":"complete"}"#),
            ],
            None,
        ));
        let response = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect("collect");
        assert_eq!(response.content, "hello world");
        assert!(response.complete);
        // The collector attaches atomically from the start.
        let attaches: Vec<_> = mock
            .stream_requests()
            .into_iter()
            .filter(|request| request.atomic_attach)
            .collect();
        assert_eq!(attaches.len(), 1);
        assert!(attaches[0].atomic_attach);
        assert_eq!(attaches[0].after_idx, -1);
    }

    #[tokio::test]
    async fn collect_ignores_session_settings_changes_during_active_run() {
        let mock = mock_agent();
        mock.push_stream(StreamScript::Events(
            vec![
                stream_event("run-1", 0, "text_chunk", r#"{"text":"before"}"#),
                session_event("model_changed", 4, r#"{"model":"provider/next"}"#),
                session_event("thinking_level_changed", 5, r#"{"level":"high"}"#),
                stream_event("run-1", 1, "text_chunk", r#"{"text":" after"}"#),
                stream_event("run-1", 2, "agent_end", r#"{"reason":"complete"}"#),
            ],
            None,
        ));

        let response = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect("session settings must not interrupt the active run");

        assert_eq!(response.content, "before after");
        assert!(response.complete);
    }

    #[tokio::test]
    async fn collect_ignores_session_stream_heartbeat_pings() {
        let mock = mock_agent();
        let ping = future_rpc::proto::StreamEvent {
            r#type: "ping".to_string(),
            data: r#"{"type":"ping"}"#.to_string(),
            run_id: String::new(),
            idx: 0,
            session_idx: -1,
            ..Default::default()
        };
        mock.push_stream(StreamScript::Events(
            vec![
                stream_event("run-1", 0, "text_chunk", r#"{"text":"before"}"#),
                ping,
                stream_event("run-1", 1, "text_chunk", r#"{"text":" after"}"#),
                stream_event("run-1", 2, "agent_end", r#"{"reason":"complete"}"#),
            ],
            None,
        ));

        let response = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect("heartbeat ping must not interrupt the active run");

        assert_eq!(response.content, "before after");
        assert!(response.complete);
    }

    /// A frame without a run id is not this run's frame, whatever its type or
    /// `session_idx`: an unjournaled session frame (`session_idx == -1`) must
    /// not be mistaken for an event of some other run and fail the collector.
    #[tokio::test]
    async fn collect_ignores_unnamed_session_stream_frames() {
        let mock = mock_agent();
        let unnamed = future_rpc::proto::StreamEvent {
            r#type: "model_changed".to_string(),
            data: r#"{"type":"model_changed"}"#.to_string(),
            run_id: String::new(),
            idx: -1,
            session_idx: -1,
            ..Default::default()
        };
        mock.push_stream(StreamScript::Events(
            vec![
                stream_event("run-1", 0, "text_chunk", r#"{"text":"before"}"#),
                unnamed,
                stream_event("run-1", 1, "text_chunk", r#"{"text":" after"}"#),
                stream_event("run-1", 2, "agent_end", r#"{"reason":"complete"}"#),
            ],
            None,
        ));

        let response = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect("a frame without a run id must not fail the run-id check");

        assert_eq!(response.content, "before after");
        assert!(response.complete);
    }

    /// The lease-coupled collector path (replica.rs collect) end to end.
    #[tokio::test]
    async fn collect_through_replica_lease_binds_and_releases() {
        let home = TestHome::new("stream-lease");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-1"));
        let run = seed_run(&thread.id);

        mock.push_stream(StreamScript::Events(
            vec![
                stream_event(&run.id, 0, "text_chunk", r#"{"text":"via lease"}"#),
                stream_event(&run.id, 1, "agent_end", r#"{"reason":"complete"}"#),
            ],
            None,
        ));
        let manager = &super::super::replica::AGENT_REPLICAS;
        let lease = manager.acquire(&run.id).expect("lease");
        let response = lease
            .collect(Some(&run.id), &run.id, "sess-1", &thread.id)
            .await
            .expect("collect");
        assert_eq!(response.content, "via lease");
        assert!(
            manager.canonical_for_local(&run.id).is_none(),
            "the binding drops with the lease"
        );
        assert!(
            manager.is_owned_or_recently_released(&run.id),
            "the grace window marks the run recently released"
        );
        // The agent_end off-thread persist flipped the run to finalizing
        // bookkeeping without a pipeline settle; the row stays non-terminal
        // until the caller settles it.
    }

    #[tokio::test]
    async fn collect_marks_incomplete_agent_end() {
        let mock = mock_agent();
        mock.push_stream(StreamScript::Events(
            vec![
                stream_event("run-1", 0, "text_chunk", r#"{"text":"prefix"}"#),
                stream_event("run-1", 1, "agent_end", r#"{"reason":"incomplete"}"#),
            ],
            None,
        ));
        let response = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect("collect");
        assert_eq!(response.content, "prefix");
        assert!(!response.complete);
    }

    #[tokio::test]
    async fn collect_error_event_aborts_with_its_message() {
        let mock = mock_agent();
        mock.push_stream(StreamScript::Events(
            vec![stream_event(
                "run-1",
                0,
                "error",
                r#"{"error":"model exploded"}"#,
            )],
            None,
        ));
        let error = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect_err("error event");
        assert!(matches!(error, CollectError::App(_)));
        assert_eq!(crate::Error::from(error).to_string(), "model exploded");

        // No error/message field → generic message.
        mock.push_stream(StreamScript::Events(
            vec![stream_event("run-2", 0, "error", r#"{"what":"unknown"}"#)],
            None,
        ));
        let error = collect_agent_response(None, "run-2", "sess-1", "thread-1")
            .await
            .expect_err("error event");
        assert_eq!(
            crate::Error::from(error).to_string(),
            "Future Agent returned an error event."
        );
    }

    #[tokio::test]
    async fn collect_rejects_events_for_a_different_run() {
        let mock = mock_agent();
        mock.push_stream(StreamScript::Events(
            vec![stream_event(
                "run-other",
                0,
                "text_chunk",
                r#"{"text":"x"}"#,
            )],
            None,
        ));
        let error = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect_err("wrong run");
        assert_eq!(
            crate::Error::from(error).to_string(),
            "Future Agent sent event for run run-other, expected run-1"
        );
    }

    #[tokio::test]
    async fn collect_skips_replay_overlap_and_duplicate_idx() {
        let mock = mock_agent();
        mock.push_stream(StreamScript::Events(
            vec![
                stream_event("run-1", 0, "text_chunk", r#"{"text":"a"}"#),
                stream_event("run-1", 0, "text_chunk", r#"{"text":"dup"}"#),
                stream_event("run-1", 1, "agent_end", r#"{"reason":"complete"}"#),
            ],
            None,
        ));
        let response = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect("collect");
        assert_eq!(response.content, "a", "the idx-0 replay was deduped");
    }

    #[tokio::test]
    async fn collect_reattaches_after_a_mid_stream_close() {
        let mock = mock_agent();
        // First stream closes without a terminal event.
        mock.push_stream(StreamScript::Events(
            vec![stream_event("run-1", 0, "text_chunk", r#"{"text":"a"}"#)],
            None,
        ));
        // Reattach resumes from the cursor and finishes.
        mock.push_stream(StreamScript::Events(
            vec![
                stream_event("run-1", 1, "text_chunk", r#"{"text":"b"}"#),
                stream_event("run-1", 2, "agent_end", r#"{"reason":"complete"}"#),
            ],
            None,
        ));
        let response = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect("collect");
        assert_eq!(response.content, "ab");
        assert!(response.complete);
        let attaches = mock.stream_requests();
        assert_eq!(attaches.len(), 2);
        assert_eq!(attaches[1].after_idx, 0, "reattach resumes from the cursor");
    }

    #[tokio::test]
    async fn collect_reattaches_after_a_mid_stream_transport_error() {
        let mock = mock_agent();
        mock.push_stream(StreamScript::Events(
            vec![stream_event("run-1", 0, "text_chunk", r#"{"text":"a"}"#)],
            Some((tonic::Code::DataLoss, "frame exploded")),
        ));
        mock.push_stream(StreamScript::Events(
            vec![stream_event(
                "run-1",
                1,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));
        let response = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect("collect");
        assert!(response.complete);
    }

    #[tokio::test]
    async fn collect_fails_fast_on_a_non_retryable_stream_error() {
        let mock = mock_agent();
        // A contract/request-shape error (PermissionDenied) cannot improve by
        // waiting, so the collector must surface it instead of reattaching.
        mock.push_stream(StreamScript::Events(
            vec![stream_event("run-1", 0, "text_chunk", r#"{"text":"a"}"#)],
            Some((tonic::Code::PermissionDenied, "contract broken")),
        ));
        let error = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect_err("non-retryable");
        match error {
            CollectError::App(app_error) => assert!(
                app_error
                    .to_string()
                    .contains("Future Agent event stream failed"),
                "{app_error}"
            ),
            CollectError::RunGone(reason) => panic!("unexpected run-gone: {reason}"),
        }
        // No reattach was attempted for a non-retryable code.
        assert_eq!(mock.stream_requests().len(), 1);
    }

    #[tokio::test]
    async fn collect_idx_gap_forces_reattach_and_run_gone_surfaces() {
        let mock = mock_agent();
        // idx skips 1 → gap → drop the stream and reattach.
        mock.push_stream(StreamScript::Events(
            vec![
                stream_event("run-1", 0, "text_chunk", r#"{"text":"a"}"#),
                stream_event("run-1", 2, "text_chunk", r#"{"text":"c"}"#),
            ],
            None,
        ));
        // The agent no longer knows the run on reattach.
        mock.push_stream(StreamScript::AttachError(
            tonic::Code::FailedPrecondition,
            "unknown run",
        ));
        let error = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect_err("run gone");
        match error {
            CollectError::RunGone(reason) => {
                assert!(reason.contains("unknown run"), "reason: {reason}");
                let app_error = crate::Error::from(CollectError::RunGone(reason));
                assert!(app_error
                    .to_string()
                    .contains("Future Agent run no longer active"));
            }
            CollectError::App(other) => panic!("expected RunGone, got {other}"),
        }
    }

    #[tokio::test]
    async fn collect_treats_legacy_stream_gap_as_reattach_signal() {
        let mock = mock_agent();
        mock.push_stream(StreamScript::Events(
            vec![
                stream_event("run-1", 0, "text_chunk", r#"{"text":"a"}"#),
                stream_event("run-1", 1, "stream_gap", "{}"),
            ],
            None,
        ));
        mock.push_stream(StreamScript::Events(
            vec![
                stream_event("run-1", 1, "text_chunk", r#"{"text":"b"}"#),
                stream_event("run-1", 2, "agent_end", r#"{"reason":"complete"}"#),
            ],
            None,
        ));
        let response = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect("collect");
        assert_eq!(response.content, "ab");
    }

    #[tokio::test]
    async fn collect_recovers_after_more_than_six_transient_attach_failures() {
        let mock = mock_agent();
        for _ in 0..7 {
            mock.push_stream(StreamScript::AttachError(
                tonic::Code::Unavailable,
                "still down",
            ));
        }
        mock.push_stream(StreamScript::Events(
            vec![stream_event(
                "run-1",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));
        let response = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect("collector must keep recovering");
        assert!(response.complete);
    }

    #[tokio::test]
    async fn collect_does_not_retry_a_permanent_attach_failure() {
        let mock = mock_agent();
        mock.push_stream(StreamScript::AttachError(
            tonic::Code::PermissionDenied,
            "forbidden",
        ));
        let error = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect_err("permanent failure");
        assert!(
            crate::Error::from(error).to_string().contains("forbidden"),
            "the original status should be preserved"
        );
    }

    #[tokio::test]
    async fn collect_stream_timeout_reattaches() {
        let mock = mock_agent();
        std::env::set_var("FUTURE_TEST_AGENT_STREAM_TIMEOUT_MS", "50");
        // First attach hangs (no events within the idle budget)...
        mock.push_stream(StreamScript::Hang);
        // ...the reattach finishes the run.
        mock.push_stream(StreamScript::Events(
            vec![stream_event(
                "run-1",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));
        let response = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect("collect");
        std::env::remove_var("FUTURE_TEST_AGENT_STREAM_TIMEOUT_MS");
        assert!(response.complete);
        let atomic_attaches = mock
            .stream_requests()
            .into_iter()
            .filter(|request| request.atomic_attach)
            .count();
        assert_eq!(atomic_attaches, 2);
    }

    #[tokio::test]
    async fn collect_approval_wait_disables_the_idle_timeout() {
        let mock = mock_agent();
        mock.push_stream(StreamScript::Events(
            vec![
                stream_event(
                    "run-1",
                    0,
                    "approval_request",
                    r#"{"approval_request_id":"a1"}"#,
                ),
                stream_event(
                    "run-1",
                    1,
                    "approval_decision",
                    r#"{"approval_request_id":"a1","status":"approved"}"#,
                ),
                stream_event("run-1", 2, "text_chunk", r#"{"text":"done"}"#),
                stream_event("run-1", 3, "agent_end", r#"{"reason":"complete"}"#),
            ],
            None,
        ));
        let response = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect("collect");
        assert_eq!(response.content, "done");
        assert!(response.complete);
    }

    #[tokio::test]
    async fn collect_applies_a_terminal_projection_snapshot() {
        let home = TestHome::new("stream-snapshot");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-1"));
        let run = seed_run(&thread.id);

        mock.push_stream(StreamScript::Events(
            vec![snapshot_event(
                &run.id,
                2,
                vec![
                    projected("text_chunk", r#"{"text":"from snapshot "}"#, 0),
                    projected("text_chunk", r#"{"text":"tail"}"#, 1),
                    projected("agent_end", r#"{"reason":"complete"}"#, 2),
                ],
            )],
            None,
        ));
        let response = collect_agent_response(Some(&run.id), &run.id, "sess-1", &thread.id)
            .await
            .expect("collect");
        assert_eq!(response.content, "from snapshot tail");
        assert!(response.complete);
    }

    #[tokio::test]
    async fn collect_skips_a_stale_snapshot_and_folds_a_fresh_one() {
        let mock = mock_agent();
        mock.push_stream(StreamScript::Events(
            vec![
                stream_event("run-1", 0, "text_chunk", r#"{"text":"live-a"}"#),
                stream_event("run-1", 1, "text_chunk", r#"{"text":"live-b"}"#),
                // Stale snapshot (cursor below the stream position): skipped.
                snapshot_event(
                    "run-1",
                    0,
                    vec![projected("text_chunk", r#"{"text":"stale"}"#, 0)],
                ),
                // Fresh snapshot replaces the accumulated content wholesale.
                snapshot_event(
                    "run-1",
                    3,
                    vec![
                        projected("text_chunk", r#"{"text":"snap"}"#, 2),
                        projected("approval_request", r#"{"approval_request_id":"a1"}"#, 3),
                    ],
                ),
                // The stream continues after the snapshot cursor.
                stream_event(
                    "run-1",
                    4,
                    "approval_decision",
                    r#"{"approval_request_id":"a1"}"#,
                ),
                stream_event("run-1", 5, "agent_end", r#"{"reason":"complete"}"#),
            ],
            None,
        ));
        let response = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect("collect");
        assert_eq!(
            response.content, "snap",
            "snapshot replaced the live prefix"
        );
        assert!(response.complete);
    }

    #[tokio::test]
    async fn collect_propagates_a_projection_snapshot_error() {
        let mock = mock_agent();
        mock.push_stream(StreamScript::Events(
            vec![snapshot_event(
                "run-1",
                1,
                vec![
                    projected("text_chunk", r#"{"text":"prefix"}"#, 0),
                    projected("error", r#"{"error":"snapshot error"}"#, 1),
                ],
            )],
            None,
        ));
        let error = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect_err("error inside a projection snapshot");
        assert_eq!(crate::Error::from(error).to_string(), "snapshot error");
    }

    #[tokio::test]
    async fn collect_recovers_after_more_than_six_stream_breaks() {
        let mock = mock_agent();
        for _ in 0..7 {
            mock.push_stream(StreamScript::Events(vec![], None));
        }
        mock.push_stream(StreamScript::Events(
            vec![stream_event(
                "run-1",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));
        let response = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect("collector must keep recovering");
        assert!(response.complete);
    }

    #[tokio::test]
    async fn collect_keeps_fast_path_text_complete_and_projects_tools() {
        let home = TestHome::new("stream-persist");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-1"));
        let run = seed_run(&thread.id);

        mock.push_stream(StreamScript::Events(
            vec![
                stream_event(&run.id, 0, "text_chunk", r#"{"text":"complete answer"}"#),
                stream_event(
                    &run.id,
                    1,
                    "tool_start",
                    r#"{"tool_id":"tc1","tool_name":"shell","tool_args":"{}"}"#,
                ),
                stream_event(&run.id, 2, "tool_end", r#"{"tool_id":"tc1","text":"ok"}"#),
                stream_event(&run.id, 3, "agent_end", r#"{"reason":"complete"}"#),
            ],
            None,
        ));
        let response = collect_agent_response(Some(&run.id), &run.id, "sess-1", &thread.id)
            .await
            .expect("collect");
        assert!(response.complete);
        assert_eq!(response.content, "complete answer");
        // The off-thread persistence is awaited per event, so the tool
        // projection is warm by the time collect returns.
        let input = crate::store::get_tool_call_input(&run.id, "tc1").expect("projection");
        assert_eq!(input.as_deref(), Some("{}"));
    }

    /// A settled run's terminal event is where the choice mark comes from.
    ///
    /// The tool-free fold must read it off the same string the run row is settled
    /// from, or the collector's own runs would lose the mark the observer's runs
    /// keep.
    #[test]
    fn an_agent_end_carries_whether_the_reply_offered_a_choice() {
        let mut content = String::new();
        let mut waiting = false;
        let outcome = fold_response_event(
            "agent_end",
            r#"{"state":"completed","offers_choice":true}"#,
            &mut content,
            &mut waiting,
        )
        .unwrap();
        assert!(matches!(
            outcome,
            FoldOutcome::Terminal {
                offers_choice: true,
                ..
            }
        ));
        assert!(agent_end_offers_choice(
            r#"{"state":"completed","offers_choice":true}"#
        ));
        // Absent, `false`, and unparseable all read as "no card": every producer
        // before the field, and every reply that ended in prose.
        assert!(!agent_end_offers_choice(r#"{"state":"completed"}"#));
        assert!(!agent_end_offers_choice(
            r#"{"state":"completed","offers_choice":false}"#
        ));
        assert!(!agent_end_offers_choice("not json"));
    }

    /// The two `agent_end` classifiers are total over the strings the Agent can    /// emit, and every kind `agent_end_termination_kind` produces has its own
    /// operator-facing message. A kind that fell through to the default would
    /// silently downgrade a specific truncation reason to "unconfirmed", which
    /// is exactly the regression this pins.
    #[test]
    fn agent_end_classifiers_are_total_and_every_kind_has_a_message() {
        use super::{agent_end_termination_kind, termination_error};

        // `reason: "incomplete"` and each non-clean `state` mark a truncated reply.
        assert!(agent_end_incomplete(r#"{"reason":"incomplete"}"#));
        for state in ["incomplete", "interrupted", "error", "failed"] {
            let data = serde_json::json!({ "state": state }).to_string();
            assert!(
                agent_end_incomplete(&data),
                "state {state} is not a clean end"
            );
            assert!(
                agent_end_termination_kind(&data).is_some(),
                "state {state} must carry a termination kind"
            );
        }
        // A clean finish is clean, and a reply we cannot parse is treated as a
        // truncated prefix rather than as a confirmed completion.
        assert!(!agent_end_incomplete(r#"{"state":"complete"}"#));
        assert!(agent_end_incomplete("not json"));
        assert_eq!(agent_end_termination_kind(r#"{"state":"complete"}"#), None);
        assert_eq!(agent_end_termination_kind("not json"), None);
        // Truncated with no `detected_by` at all: still unconfirmed, never `None`.
        assert_eq!(
            agent_end_termination_kind(r#"{"state":"incomplete"}"#).as_deref(),
            Some("response_unconfirmed")
        );

        // Every `detected_by` the Agent can report maps to a kind whose message
        // is dedicated, not the fallback.
        for (detected_by, kind) in [
            ("upstream_disconnected", "upstream_disconnected"),
            ("request_timeout", "response_timeout"),
            ("idle_timeout", "response_timeout"),
            ("finish_length", "output_limit"),
            ("finish_content_filter", "model_content_filter"),
            ("finish_error", "model_response_error"),
            ("model_response_error", "model_response_error"),
            ("model_paused", "model_paused"),
            ("provider_cancelled", "provider_cancelled"),
        ] {
            let data = serde_json::json!({
                "state": "incomplete",
                "truncation": { "detected_by": detected_by }
            })
            .to_string();
            assert_eq!(
                agent_end_termination_kind(&data).as_deref(),
                Some(kind),
                "detected_by {detected_by}"
            );
            let message = termination_error(Some(kind));
            assert!(message.starts_with('['), "{kind} -> {message}");
            assert!(
                !message.starts_with("[RESPONSE_UNCONFIRMED]"),
                "{kind} fell through to the default message"
            );
        }
        // An unrecognised `detected_by` is reported as unconfirmed.
        assert_eq!(
            agent_end_termination_kind(
                r#"{"state":"incomplete","truncation":{"detected_by":"something_new"}}"#
            )
            .as_deref(),
            Some("response_unconfirmed")
        );
        // The queue notice and the two "no kind" inputs keep their meanings.
        assert_eq!(
            termination_error(Some("run_queued")),
            "[RUN_QUEUED] run accepted and queued behind an older run"
        );
        for fallback in [None, Some("no_such_kind"), Some("response_unconfirmed")] {
            assert_eq!(
                termination_error(fallback),
                "[RESPONSE_UNCONFIRMED] response ended without confirmed completion",
                "{fallback:?}"
            );
        }
    }

    /// An event that stores a required body out of line is materialized against
    /// the Agent before the collector persists or forwards it: the reference is
    /// coordinates, and a pipeline that recorded it instead of the body would
    /// hand the UI and every mirror a message that renders as empty.
    #[tokio::test]
    async fn collect_hydrates_a_required_body_before_folding_the_event() {
        let _home = TestHome::new("collect-hydration");
        let mock = mock_agent();
        let referenced = serde_json::json!({
            "role": "user",
            "message": "",
            "content_refs": {
                "message": {
                    "databaseId": "db",
                    "restoreGeneration": "gen",
                    "epoch": 5,
                    "cursor": 7,
                    "field": "/data/message",
                },
            },
        });
        mock.push_stream(StreamScript::Events(
            vec![
                stream_event("run-1", 0, "user_message", &referenced.to_string()),
                stream_event("run-1", 1, "agent_end", r#"{"reason":"complete"}"#),
            ],
            None,
        ));
        mock.push_data(
            "get_event_content_range",
            serde_json::json!({
                "databaseId": "db",
                "restoreGeneration": "gen",
                "text": "materialized text",
                "nextOffset": 17,
                "totalBytes": 17,
                "etag": "e1",
                "encoding": "text",
                "hasMore": false,
            }),
        );

        let response = collect_agent_response(None, "run-1", "sess-1", "thread-1")
            .await
            .expect("collect");
        assert!(response.complete);

        // The body was read for the collecting run, at the coordinates the event
        // carried — not for the session's current run and not from byte one of
        // some other field.
        let reads = mock.requests_of("get_event_content_range");
        assert_eq!(reads.len(), 1, "one referenced field, one read");
        assert_eq!(reads[0].run_id, "run-1");
        let request = reads[0]
            .content_request
            .as_ref()
            .expect("the reference is forwarded as a content request");
        assert_eq!(request.field, "/data/message");
        assert_eq!(request.cursor, 7);
        assert_eq!(request.epoch, 5);
    }
}

#[cfg(test)]
mod terminal_state_tests {
    use super::{
        agent_end_incomplete, agent_end_termination_kind, fold_response_event, FoldOutcome,
    };

    /// The Agent names a run it cut off on the terminal event. Those states used
    /// to fall through to "clean", so a run killed by an Agent restart was
    /// recorded as `completed` with an empty answer — the whole of 2026-10-27's
    /// investigation. Falsify this test by deleting `cancelled` /
    /// `interrupted_by_restart` from the non-clean states and it goes red.
    #[test]
    fn a_run_the_agent_cut_off_is_not_a_clean_completion() {
        for (state, kind, code) in [
            ("cancelled", "run_cancelled", "[RUN_CANCELLED]"),
            (
                "interrupted_by_restart",
                "interrupted_by_restart",
                "[INTERRUPTED_BY_RESTART]",
            ),
            (
                "incomplete",
                "response_unconfirmed",
                "[RESPONSE_UNCONFIRMED]",
            ),
        ] {
            let data = serde_json::json!({"type":"agent_end","state":state}).to_string();
            assert!(
                agent_end_incomplete(&data),
                "state {state} must not read as a clean end"
            );
            assert_eq!(
                agent_end_termination_kind(&data).as_deref(),
                Some(kind),
                "state {state} must keep its own reason"
            );
            assert!(super::termination_error(Some(kind)).starts_with(code));
        }
    }

    /// A terminal carrying an `error` is a failure whatever `state` says: the
    /// Agent's shutdown path writes `state` and `error` on the same event.
    #[test]
    fn a_terminal_with_an_error_is_never_clean() {
        assert!(agent_end_incomplete(
            r#"{"state":"completed","error":"Session persistence failed"}"#
        ));
        assert!(agent_end_incomplete(
            r#"{"error":"Agent shut down before the run's terminal record was written"}"#
        ));
    }

    /// The older shapes keep meaning what they meant: a clean terminal, and a
    /// clean terminal that simply had nothing in it, are both clean *ends* —
    /// whether the emptiness is a problem is the ledger's call, not this fold's.
    #[test]
    fn the_existing_clean_shapes_stay_clean() {
        assert!(!agent_end_incomplete(r#"{"reason":"complete"}"#));
        assert!(!agent_end_incomplete(r#"{"state":"completed"}"#));
        assert!(!agent_end_incomplete(r#"{"usage":{}}"#));
    }

    #[test]
    fn a_cancelled_terminal_folds_to_a_non_clean_terminal() {
        let mut content = String::new();
        let mut waiting = false;
        let outcome = fold_response_event(
            "agent_end",
            r#"{"state":"cancelled","duration_ms":71000}"#,
            &mut content,
            &mut waiting,
        )
        .expect("a cancelled terminal is an outcome, not a transport error");
        match outcome {
            FoldOutcome::Terminal {
                clean,
                termination_kind,
                ..
            } => {
                assert!(!clean, "a cancelled run did not finish its answer");
                assert_eq!(termination_kind.as_deref(), Some("run_cancelled"));
            }
            FoldOutcome::Continue => panic!("agent_end must end the fold"),
        }
        assert!(content.is_empty(), "nothing was answered");
    }

    /// The outcome carries the state the settlement needs, and it agrees with
    /// `agent_end_incomplete` on every shape: the two readers must never drift,
    /// or the same run gets a different ending on each path (2026-11-02).
    #[test]
    fn the_outcome_names_the_state_that_decided_it() {
        use super::{agent_end_outcome, AgentEndOutcome};

        let unfinished = |data: &str| match agent_end_outcome(data) {
            AgentEndOutcome::Unfinished { state, error } => (state, error),
            AgentEndOutcome::Completed => panic!("{data} must not read as a clean end"),
        };

        assert_eq!(
            unfinished(r#"{"state":"cancelled"}"#),
            ("cancelled".to_string(), None)
        );
        assert_eq!(
            unfinished(r#"{"state":"interrupted_by_restart"}"#),
            ("interrupted_by_restart".to_string(), None)
        );
        // A state the settlement does not know is passed through, so the
        // mapping — not this fold — decides what it means.
        assert_eq!(
            unfinished(r#"{"state":"teleported"}"#),
            ("teleported".to_string(), None)
        );
        // An error outranks a clean-looking state, and drops the state so the
        // settlement cannot read it as `completed`.
        assert_eq!(
            unfinished(r#"{"state":"completed","error":"boom"}"#),
            (String::new(), Some("boom".to_string()))
        );
        assert_eq!(
            unfinished(r#"{"reason":"incomplete"}"#),
            (String::new(), None)
        );
        // Unparseable data cannot vouch for a finish.
        assert_eq!(unfinished("not json"), (String::new(), None));

        for clean in [
            r#"{"state":"completed"}"#,
            r#"{"state":"complete"}"#,
            r#"{"usage":{}}"#,
            r#"{"reason":"complete"}"#,
        ] {
            assert!(
                matches!(agent_end_outcome(clean), AgentEndOutcome::Completed),
                "{clean} is a clean end"
            );
            assert!(!agent_end_incomplete(clean), "{clean}");
        }
    }
}
