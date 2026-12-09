//! Run control: abort an in-flight agent run, mark a run failed, and wait for
//! the agent to confirm idle before snapshotting. These back the abort command
//! and the parent module's prompt finalization.

use super::client::{
    archive_shell_outputs_command, cancel_queued_run_command, compact_command, connect_agent,
    get_state_command, is_session_not_found, map_rpc_error, release_queued_run_command,
    run_control_command, RpcResponseExt,
};
use super::replica::AGENT_REPLICAS;
use crate::store;

/// A missing session is already stopped; an accepted abort still needs idle
/// confirmation before a conversation can be deleted.
#[derive(Debug, PartialEq, Eq)]
pub enum AbortSessionOutcome {
    SessionMissing,
    AbortRequested,
}

/// What the Agent knows about a session when asked for its live run.
enum SessionProbe {
    /// The Agent has no such session. Definitive, not transient: the prompt
    /// never reached it or the session was deleted, so no session-scoped
    /// command can succeed for that id and there is nothing to abort. A local
    /// row still claiming this session is running is stale, and its owner has
    /// to stop treating it as live (see `conversations::delete_conversation`
    /// and the active-run watchdog).
    Unknown,
    /// The Agent resolved the session; its executing run id when one is live.
    ActiveRun(Option<String>),
}

async fn probe_session(
    client: &mut super::client::AgentClient,
    session_id: &str,
) -> Result<SessionProbe, crate::Error> {
    let response = client
        .execute_command(get_state_command(session_id.to_string()))
        .await
        .map_err(|status| map_rpc_error("Unable to read Future Agent run state", status))?
        .into_inner();
    if !response.success {
        if is_session_not_found(&response) {
            return Ok(SessionProbe::Unknown);
        }
        // Surfaces the Agent's own message, like `ok_or_rpc_error`.
        return Err(if response.error.is_empty() {
            "Future Agent rejected the state request."
                .to_string()
                .into()
        } else {
            response.error.into()
        });
    }
    let state: serde_json::Value = future_rpc::decode::response_data(&response);
    Ok(SessionProbe::ActiveRun(
        state
            .get("activeRun")
            .and_then(|run| run.get("runId"))
            .and_then(|run_id| run_id.as_str())
            .filter(|run_id| !run_id.is_empty())
            .map(str::to_string),
    ))
}

/// Ask the Agent to abort `canonical_run_id` in `session_id`.
///
/// A session the Agent has no record of has nothing in flight, so the abort is
/// a no-op rather than a failure: the session can disappear between a probe and
/// this call, and a caller holding only a local run id never probed at all. The
/// caller still settles its own row, which is the point of aborting.
async fn abort_run_on_agent(
    client: &mut super::client::AgentClient,
    context: &str,
    session_id: &str,
    canonical_run_id: Option<String>,
) -> Result<AbortSessionOutcome, crate::Error> {
    let response = client
        .execute_command(run_control_command(
            "abort",
            session_id.to_string(),
            canonical_run_id.clone(),
        ))
        .await
        // Transport-level Unavailable → AgentUnavailable, so `abort_run`
        // still cancels the run locally when the agent died after the shared
        // channel was established.
        .map_err(|status| map_rpc_error(context, status))?
        .into_inner();
    if is_session_not_found(&response) {
        return Ok(AbortSessionOutcome::SessionMissing);
    }
    if response.success {
        return Ok(AbortSessionOutcome::AbortRequested);
    }
    if let Some(run_id) =
        canonical_run_id.filter(|_| response.error.contains("is no longer active"))
    {
        let probe = client
            .execute_command(super::client::get_run_state_command(
                session_id.to_owned(),
                run_id.clone(),
            ))
            .await
            .map_err(|status| map_rpc_error(context, status))?
            .into_inner();
        if is_session_not_found(&probe) {
            return Ok(AbortSessionOutcome::SessionMissing);
        }
        if probe.success {
            let state = future_rpc::decode::response_data(&probe);
            let queued = state["queuedRuns"]
                .as_array()
                .is_some_and(|runs| runs.iter().any(|run| run["runId"] == run_id));
            if queued {
                // The caller asked to stop a run that has NOT started. Cancelling
                // it is a different command with a different meaning (taking a
                // waiting message back, `cancel_queued_run`), and doing it here
                // turned a failed stop into a success report: measured
                // 2026-11-09, four `abort` calls for a run that was streaming
                // all answered `is no longer active`, each "succeeded" by
                // cancelling the queued message instead, and the reply the
                // reader wanted to stop kept streaming.
                //
                // So report the mismatch and touch nothing: a stop that stopped
                // nothing is a failure, and a message the reader is still
                // waiting for must survive it.
                return Err(format!(
                    "run `{run_id}` has not started yet, so there was nothing to abort; \
                     take the waiting message back through the send queue instead"
                )
                .into());
            }
            let active = state
                .pointer("/activeRun/runId")
                .and_then(serde_json::Value::as_str)
                .filter(|run_id| !run_id.is_empty());
            if active != Some(run_id.as_str()) {
                // This exact run has already ended. Nothing to stop, unless the
                // conversation is still streaming something else, which is the
                // one case the caller must NOT read as "stopped": the same
                // measured session pressed stop four times while another run
                // kept billing, and every press answered success.
                //
                // The live run is still not aborted from here (it may belong to
                // another client), so say so instead of substituting one run for
                // another.
                if let Some(active) = active {
                    if active != run_id {
                        return Err(format!(
                            "run `{run_id}` is no longer executing; `{active}` is and was not aborted"
                        )
                        .into());
                    }
                }
                return Ok(AbortSessionOutcome::AbortRequested);
            }
        }
    }
    Err(if response.error.is_empty() {
        "Future Agent rejected the abort request."
            .to_string()
            .into()
    } else {
        response.error.into()
    })
}

pub(super) async fn abort_agent_thread(
    thread_id: &str,
    local_run_id: Option<&str>,
) -> Result<(), crate::Error> {
    let thread =
        store::get_thread(thread_id)?.ok_or_else(|| "Thread could not be loaded.".to_string())?;
    let session_id = thread.agent_session_id.unwrap_or(thread.id);
    let mut client = connect_agent().await?;
    super::verify_session_database(&mut client, &session_id).await?;
    let canonical_run_id = match local_run_id.filter(|run_id| !run_id.is_empty()) {
        Some(local_run_id) => Some(
            AGENT_REPLICAS
                .canonical_for_local(local_run_id)
                // GUI-originated runs use their SQLite id as the Agent's
                // requested/canonical id. A mapping is only required for the
                // synthetic local rows used while observing another client.
                .unwrap_or_else(|| local_run_id.to_string()),
        ),
        None => match probe_session(&mut client, &session_id).await? {
            SessionProbe::Unknown => return Ok(()),
            SessionProbe::ActiveRun(run_id) => run_id,
        },
    };
    abort_run_on_agent(
        &mut client,
        "Unable to abort Future Agent run",
        &session_id,
        canonical_run_id,
    )
    .await
    .map(|_| ())
}

/// Abort an in-flight run for an already-resolved agent session id. Unlike
/// `abort_agent_thread` it takes the session id directly (the quit guard reads
/// it from `store::active_run_sessions`, so there is no thread to reload) and
/// accepts orphaned rows while checking any recorded source — on force-quit we need the agent to stop
/// streaming before the process exits; startup convergence settles the run rows
/// on the next launch. Best-effort at the call site: aborting a session that
/// already finished is a harmless no-op on the agent side.
///
/// The same goes for a session the Agent has no record of. This is called with
/// the session id a *local* run row resolves to, and such a row can outlive the
/// session it names (a prompt that never reached the Agent, or an agent-side
/// delete). Reporting "nothing to abort" for it lets the caller that only wants
/// the session stopped — deleting the conversation — go on with its work.
pub async fn abort_session(session_id: &str) -> Result<AbortSessionOutcome, crate::Error> {
    let mut client = connect_agent().await?;
    super::verify_session_database(&mut client, session_id).await?;
    let canonical_run_id = match probe_session(&mut client, session_id).await? {
        SessionProbe::Unknown => return Ok(AbortSessionOutcome::SessionMissing),
        SessionProbe::ActiveRun(run_id) => run_id,
    };
    abort_run_on_agent(
        &mut client,
        "Unable to abort Future Agent session",
        session_id,
        canonical_run_id,
    )
    .await
}

/// Stop whatever the Agent is running for a conversation, without a local run
/// row to name the run.
///
/// `abort_run` needs the store's run id; a run another client started has only
/// an agent session, and the archive dialog's "stop and archive" has to reach
/// it too. The Agent resolves the active run from the session itself, and a
/// session it never had is a no-op — the same tolerance `abort_session`
/// documents.
pub async fn stop_thread(thread_id: &str) -> Result<(), crate::Error> {
    abort_agent_thread(thread_id, None).await
}

/// Abort an in-flight agent run, then mark its store run cancelled. A missing
/// agent (e.g. the backend is down) is tolerated — the run is still cancelled
/// locally so the UI doesn't strand on a "running" row.
pub async fn abort_run(
    thread_id: String,
    run_id: String,
) -> Result<store::RunRecord, crate::Error> {
    let run = store::get_run(&run_id)?.ok_or_else(|| "Run could not be loaded.".to_string())?;
    if run.thread_id != thread_id {
        return Err("Run does not belong to this thread.".into());
    }
    // A legacy orphan has no trustworthy session binding to send an abort to.
    // Settle its local record rather than stranding it or guessing another
    // client's session id. The watchdog applies the same rule.
    if store::get_thread(&thread_id)?.is_some() {
        if let Err(error) = abort_agent_thread(&thread_id, Some(&run_id)).await {
            if !is_agent_unavailable_error(&error) {
                return Err(error);
            }
            tracing::warn!(event = "abort_run", error = %error,
                "FutureOS agent abort skipped because agent is unavailable: {error}"
            );
        }
    }
    // Compare-and-set: only cancel a run that isn't already terminal. If the run
    // finished (completed/failed) in the window before the user's stop landed,
    // leave that terminal state intact — cancelling it would rewrite a successful
    // reply as "stopped" and cascade-cancel its approvals/tool_calls.
    // Either way, return the run's real current state.
    store::update_run_status_if_active(store::UpdateRunStatusInput {
        run_id: run_id.clone(),
        status: "cancelled".to_string(),
        error_message: Some("Terminated by user.".to_string()),
        error_type: Some("abort_requested".to_string()),
    })?;
    store::get_run(&run_id)?.ok_or_else(|| "Run could not be loaded.".to_string().into())
}

/// Drop one prompt out of the Agent's queue for its conversation.
///
/// The reader built this queue by hand, so taking something back out of it has
/// to work before it leaves: a queued prompt has been accepted but not run, and
/// nothing about it is committed. The Agent cancels it by the run id it was
/// accepted as, and the local row settles here — no `agent_end` is coming for a
/// run that never started, and a row left `running` would keep the conversation's
/// composer blocked on a run that will not happen.
pub async fn cancel_queued_run(session_id: &str, run_id: &str) -> Result<(), crate::Error> {
    if run_id.trim().is_empty() {
        return Err("Run id is required to take a queued message back.".into());
    }
    let mut client = connect_agent().await?;
    super::verify_session_database(&mut client, session_id).await?;
    let response = client
        .execute_command(cancel_queued_run_command(
            run_id.to_string(),
            session_id.to_string(),
        ))
        .await
        .map_err(|error| format!("Unable to cancel the queued message: {error}"))?
        .into_inner();
    if !response.success {
        return Err(format!(
            "Future Agent did not cancel the queued message: {}",
            response.error
        )
        .into());
    }
    store::update_run_status_if_active(store::UpdateRunStatusInput {
        run_id: run_id.to_string(),
        status: "cancelled".to_string(),
        error_message: Some("Removed from the send queue.".to_string()),
        error_type: Some("queue_cancelled".to_string()),
    })?;
    Ok(())
}

/// Start a queued prompt now, because the reader asked for it.
///
/// The staleness rule keeps prompts from starting by themselves; it does not take
/// the decision away. The Agent runs it immediately when nothing else is in
/// flight, and at the next boundary otherwise.
pub async fn release_queued_run(session_id: &str, run_id: &str) -> Result<(), crate::Error> {
    if run_id.trim().is_empty() {
        return Err("Run id is required to send a queued message now.".into());
    }
    let mut client = connect_agent().await?;
    super::verify_session_database(&mut client, session_id).await?;
    let response = client
        .execute_command(release_queued_run_command(
            run_id.to_string(),
            session_id.to_string(),
        ))
        .await
        .map_err(|error| format!("Unable to send the queued message: {error}"))?
        .into_inner();
    if !response.success {
        return Err(format!(
            "Future Agent did not release the queued message: {}",
            response.error
        )
        .into());
    }
    Ok(())
}

/// Correct one waiting prompt's words, in the place it already holds.
///
/// The reader ordered this queue by hand, so a corrected message stays in its
/// slot: the Agent replaces the text of the accepted prompt in place instead of
/// dropping the row and sending a new one, which would have put the correction at
/// the back. Everything else about the accepted prompt — its files, images, model
/// context and frozen run settings — is untouched, which is also why nothing has
/// to be re-read here.
pub async fn edit_queued_run(
    session_id: &str,
    run_id: &str,
    message: &str,
) -> Result<(), crate::Error> {
    edit_queued_run_with_choice(session_id, run_id, message, None).await
}

/// The same in-place edit, restating the answer the corrected words send.
///
/// `None` corrects the words alone and leaves the accepted answer untouched, so
/// fixing a typo cannot silently drop the option the reader picked. The caller
/// that changes an answer derives both from one state and passes `Some` — a row
/// whose chip and text disagreed about what will be sent would be worse than
/// either alone.
pub async fn edit_queued_run_with_choice(
    session_id: &str,
    run_id: &str,
    message: &str,
    choice: Option<future_rpc::payloads::QueuedRunChoice>,
) -> Result<(), crate::Error> {
    edit_queued_run_with_files(session_id, run_id, message, choice, Vec::new()).await
}

/// The same in-place edit, also carrying files the reader added to the row.
///
/// `attachments` are files already claimed on this machine (a phone's upload,
/// copied into the conversation's attachment store). The Agent appends them to
/// what the waiting prompt was accepted with, so the row keeps its place in the
/// queue — a cancel and a re-send would have put the amended message behind
/// everything the reader queued after it.
pub async fn edit_queued_run_with_files(
    session_id: &str,
    run_id: &str,
    message: &str,
    choice: Option<future_rpc::payloads::QueuedRunChoice>,
    attachments: Vec<crate::agent_commands::AttachmentInput>,
) -> Result<(), crate::Error> {
    if run_id.trim().is_empty() {
        return Err("Run id is required to change a queued message.".into());
    }
    // An answer-only change still has to name the message it belongs to, but it
    // is a legitimate edit even when the message is nothing but the answer: the
    // row's text already carries `[question → answer]`, so an empty `message`
    // here means the caller had nothing new to say about it. Files added to a row
    // are the third such case: the words are where they were.
    if message.trim().is_empty() && choice.is_none() && attachments.is_empty() {
        return Err("A queued message needs some text; remove it instead.".into());
    }
    let mut client = connect_agent().await?;
    super::verify_session_database(&mut client, session_id).await?;
    let response = client
        .execute_command(crate::agent_commands::edit_queued_run_command_with_files(
            run_id.to_string(),
            message.to_string(),
            session_id.to_string(),
            choice,
            attachments,
        ))
        .await
        .map_err(|error| format!("Unable to change the queued message: {error}"))?
        .into_inner();
    if !response.success {
        return Err(format!(
            "Future Agent did not change the queued message: {}",
            response.error
        )
        .into());
    }
    Ok(())
}

/// Settle a run the Agent reported as *cancelled*.
///
/// Every client has a stop button now: a phone that took a conversation over, a
/// second paired desktop, an IM `/stop`. Whichever one asks, the Agent ends the
/// run `cancelled` and hands the other attached clients `complete: false` with
/// termination kind `run_cancelled`. A client that owned the prompt but not the
/// stop then settled the row `failed` with the raw `[RUN_CANCELLED] …` text, so
/// the conversation read "模型服务异常 / 请稍后重试（[RUN_CANCELLED] …）" over a
/// reply the reader had deliberately stopped (measured 2026-11-24: stopped from
/// the phone, desktop showed a model-service failure). `cancelled` is what the
/// local stop already writes, so one client's stop reads the same on all of
/// them — the stopped reply, no retry-a-failure framing.
pub(super) fn mark_run_cancelled_if_active(run_id: Option<&str>, error: &str) {
    let Some(run_id) = run_id else {
        return;
    };
    // Compare-and-set, like the failed twin: a run that already reached a
    // terminal state keeps it, and a reply that completed is never rewritten.
    if let Err(update_error) = store::update_run_status_if_active(store::UpdateRunStatusInput {
        run_id: run_id.to_string(),
        status: "cancelled".to_string(),
        error_message: Some(error.to_string()),
        error_type: Some("cancelled".to_string()),
    }) {
        tracing::error!(event = "mark_run_cancelled_if_active", error = %update_error,
            "FutureOS run cancellation status update failed: {update_error}"
        );
    }
}

pub(super) fn mark_run_failed_if_active(run_id: Option<&str>, error: &str) {
    let Some(run_id) = run_id else {
        return;
    };
    let error_type = crate::run_error::classify_run_error(error);
    // Compare-and-set: only fails a run that isn't already terminal, atomically,
    // so a concurrent `abort_run` (which sets `cancelled`) is never overwritten.
    if let Err(update_error) = store::fail_run_if_active(run_id, error, error_type) {
        tracing::error!(event = "mark_run_failed_if_active", error = %update_error,"FutureOS run failure status update failed: {update_error}");
    }
}

/// CAS a run to `completed` — the success twin of [`mark_run_failed_if_active`].
///
/// The frontend pipeline also writes `completed` once its `agent_prompt` invoke
/// resolves, but that write is only reachable while the webview processes IPC:
/// a hidden/occluded window suspends the webview (macOS), and the invoke
/// response may never be applied. This backend write is the authoritative
/// settle — the row alone gates the sidebar spinner and the composer lock, so
/// the run must not depend on a possibly-suspended frontend to reach terminal.
/// Compare-and-set: a concurrent user abort (`cancelled`) wins and survives.
pub(super) fn mark_run_completed_if_active(
    run_id: Option<&str>,
) -> Option<tokio::task::JoinHandle<()>> {
    let run_id = run_id?;
    match store::update_run_status_if_active(store::UpdateRunStatusInput {
        run_id: run_id.to_string(),
        status: "completed".to_string(),
        error_message: None,
        error_type: None,
    }) {
        // Only the CAS winner may generate a title. Replayed terminal events,
        // reattachment and concurrent completion paths must not trigger twice.
        Ok(true) => {
            if !store::get_app_settings().is_ok_and(|settings| settings.auto_title_first_turn) {
                return None;
            }
            let run_id = run_id.to_string();
            // A title request may take tens of seconds. Never hold up run
            // finalization, the observer's event stream or the next user send.
            Some(crate::runtime::spawn(async move {
                if let Err(error) = title_settled_thread_if_enabled(&run_id).await {
                    tracing::debug!(event = "mark_run_completed_if_active", error = %error,"FutureOS title generation skipped or failed: {error}");
                }
            }))
        }
        Ok(false) => None,
        Err(update_error) => {
            tracing::error!(event = "mark_run_completed_if_active", error = %update_error,"FutureOS run completion status update failed: {update_error}");
            None
        }
    }
}

/// Name a conversation once it has settled, if nobody has named it.
///
/// Eligibility is the thread's own state, not a run count: the thread must
/// still wear the title it was *minted* with (`title_seed`), and no turn may be
/// owed — neither a run row that has not settled (a queued follow-up, a goal
/// plane steering the worker the moment its previous reply landed) nor a
/// streaming Agent. Counting runs instead — the previous rule — made this task
/// a no-op for exactly those conversations: a steered worker's first reply is
/// followed by the next run immediately, so the "exactly one run" and "exactly
/// one user entry" gates were already false by the time the job ran, and the
/// conversation kept the placeholder title its creator gave it forever.
///
/// The gate therefore fires on the completion *after* the last queued turn, and
/// the title it saves changes the thread's title away from its seed, so it can
/// never fire twice for a conversation or overwrite a name someone chose.
async fn title_settled_thread_if_enabled(run_id: &str) -> Result<(), crate::Error> {
    if !store::get_app_settings()?.auto_title_first_turn {
        return Ok(());
    }
    let Some(run) = store::get_run(run_id)? else {
        return Ok(());
    };
    let Some(thread) = store::get_thread(&run.thread_id)? else {
        return Ok(());
    };
    // Only a thread still wearing its minted title is unnamed: every other one
    // carries a name this task must not replace — the rename dialog, a TUI
    // `/name` the importer synced back, a phone rename, a previous generation,
    // or an imported/forked conversation that arrived with a name of its own
    // (`title_seed` is `None`).
    if thread.title_seed.as_deref() != Some(thread.title.as_str()) {
        return Ok(());
    }
    // A turn is already owed: the steering or follow-up prompt was queued
    // before this completion job got to run. Its own completion will retry.
    if store::has_active_run(&run.thread_id)? {
        return Ok(());
    }
    let Some(session_id) = thread.agent_session_id.as_deref() else {
        return Ok(());
    };
    // agent_end may arrive just before the Agent releases its streaming flag.
    if !wait_for_agent_idle(session_id).await {
        return Ok(());
    }
    // The idle poll is the only await in here: a prompt accepted during it is
    // streaming now and has its run row, so re-check that nothing is owed
    // before spending a model call on a conversation that is still working.
    if store::has_active_run(&run.thread_id)? {
        return Ok(());
    }
    let settings = store::get_app_settings()?;
    if !settings.auto_title_first_turn {
        return Ok(());
    }
    // Exactly the same tool-free title generator used by the rename dialog.
    // Neither generation nor saving appends messages or compacts the context.
    let suggestion =
        super::generate_session_title(session_id.to_string(), settings.title_language).await?;
    // The user may have renamed/deleted the thread, sent another turn or
    // disabled the setting while the model was working. Never apply stale work.
    let Some(current) = store::get_thread(&thread.id)? else {
        return Ok(());
    };
    if current.title != thread.title
        || current.title_seed.as_deref() != Some(current.title.as_str())
        || current.agent_session_id != thread.agent_session_id
        || store::has_active_run(&thread.id)?
        || !store::get_app_settings()?.auto_title_first_turn
    {
        return Ok(());
    }
    let title = suggestion["title"]
        .as_str()
        .ok_or("Model returned no title")?;
    super::rename_session(session_id.to_string(), title.to_string()).await?;
    crate::emit_threads_updated();
    Ok(())
}

/// Compact a thread's Agent context only on an explicit manual request.
pub async fn compact_thread_context(thread_id: String) -> Result<serde_json::Value, crate::Error> {
    let thread = store::get_thread(&thread_id)?.ok_or_else(|| "Thread not found.".to_string())?;
    let session_id = thread
        .agent_session_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "This conversation has no context to compact.".to_string())?;
    compact_agent_session(session_id.to_string()).await
}

/// The `compact` RPC for a session the caller already owns — the shared path
/// behind the GUI command and the remote (phone) bridge, so both request the
/// same operation and validate the same acknowledgement. The Agent answers an
/// acceptance carrying the operation id; the checkpoint itself is reported
/// later on the compacting session's event stream.
/// Remove archived Shell output without breaking provider tool-call pairing.
/// The Agent preserves the call, result status and timestamps, replaces only
/// the output body, and retires replay data for every affected run.
pub async fn purge_archived_shell_outputs(
    session_id: String,
) -> Result<serde_json::Value, crate::Error> {
    let mut client = connect_agent()
        .await
        .map_err(|error| format!("Future Agent unreachable: {error}"))?;
    super::verify_session_database(&mut client, &session_id).await?;
    let response = client
        .execute_command(archive_shell_outputs_command(session_id))
        .await
        .map_err(|error| format!("archive run-log cleanup failed: {error}"))?
        .into_inner()
        .ok_or_rpc_error("archive run-log cleanup returned an error")?;
    Ok(future_rpc::decode::response_data(&response))
}

pub async fn compact_agent_session(session_id: String) -> Result<serde_json::Value, crate::Error> {
    let mut client = connect_agent()
        .await
        .map_err(|error| format!("Future Agent unreachable: {error}"))?;
    super::verify_session_database(&mut client, &session_id).await?;
    let response = client
        .execute_command(compact_command(session_id, String::new()))
        .await
        .map_err(|error| format!("compact RPC failed: {error}"))?
        .into_inner()
        .ok_or_rpc_error("compact returned an error")?;
    let value = future_rpc::decode::response_data(&response);
    let valid_ack = value.get("accepted").and_then(serde_json::Value::as_bool) == Some(true)
        && value
            .get("operationId")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|operation_id| !operation_id.is_empty());
    if !valid_ack {
        return Err("compact returned an invalid acknowledgement".into());
    }
    Ok(value)
}

/// Poll the Agent's `get_state.isStreaming` until it explicitly reports idle.
/// A timeout, transport failure, or malformed response is not confirmation and
/// therefore returns `false`.
///
/// A session the Agent has no record of *is* idle — nothing can be streaming for
/// it, and no later poll would answer differently — so that definitive answer
/// counts as confirmation rather than a timeout.
pub async fn wait_for_agent_idle(session_id: &str) -> bool {
    wait_for_agent_idle_with_wait(session_id, || {
        tokio::time::sleep(std::time::Duration::from_millis(200))
    })
    .await
}

// Keep the production deadline/RPC loop shared with the deterministic retry
// budget test. Only its inter-poll clock is supplied; replies remain real RPC.
async fn wait_for_agent_idle_with_wait<F, W>(session_id: &str, mut wait: W) -> bool
where
    F: std::future::Future<Output = ()>,
    W: FnMut() -> F,
{
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let Ok(mut client) = connect_agent().await else {
            return false;
        };
        if super::verify_session_database(&mut client, session_id)
            .await
            .is_err()
        {
            return false;
        }
        // The outer timeout bounds connection, source verification and every poll.
        for _ in 0..25 {
            match client
                .execute_command(get_state_command(session_id.to_string()))
                .await
            {
                Ok(response) => {
                    let response = response.into_inner();
                    if is_session_not_found(&response) {
                        return true;
                    }
                    if let Some(state) = future_rpc::decode::decode_get_state(&response) {
                        if !state.is_streaming {
                            return true;
                        }
                    } else {
                        return false;
                    }
                }
                Err(_) => return false,
            }
            wait().await;
        }
        false
    })
    .await
    .unwrap_or(false)
}

fn is_agent_unavailable_error(error: &crate::Error) -> bool {
    matches!(error, crate::Error::AgentUnavailable(_))
}

#[cfg(test)]
mod tests {
    use super::super::replica::AGENT_REPLICAS;
    use super::super::test_support::{
        get_state_payload, mock_agent, seed_run, seed_thread, seed_titleable_thread,
        seed_workspace, Reply, TestHome,
    };
    use super::*;

    #[tokio::test]
    async fn archive_cleanup_uses_the_shell_output_only_reset_selector() {
        let _home = TestHome::new("archive-shell-output-reset");
        let mock = mock_agent();
        mock.push(
            "reset_session_history",
            Reply::Data(serde_json::json!({"applied": true}).to_string()),
        );
        let result = purge_archived_shell_outputs("session".into())
            .await
            .expect("archive cleanup");
        assert_eq!(result["applied"], serde_json::json!(true));
        let request = mock.requests_of("reset_session_history")[0]
            .reset_history
            .clone()
            .expect("history reset");
        assert!(request.apply);
        assert_eq!(request.drop, vec!["archive-shell-outputs"]);
    }

    #[tokio::test]
    async fn an_unanswered_state_rpc_cannot_exceed_the_idle_confirmation_budget() {
        let _home = TestHome::new("rc-stalled-idle");
        let mock = mock_agent();
        let (entered, observed) = tokio::sync::oneshot::channel();
        let (answer, data) = tokio::sync::oneshot::channel();
        mock.push("get_state", Reply::Deferred { entered, data });
        let waiting = tokio::spawn(async { wait_for_agent_idle("session").await });
        tokio::time::timeout(std::time::Duration::from_secs(5), observed)
            .await
            .unwrap()
            .unwrap();
        let idle = tokio::time::timeout(std::time::Duration::from_secs(10), waiting)
            .await
            .unwrap()
            .unwrap();
        drop(answer);
        assert!(!idle, "an unanswered RPC cannot prove the session stopped");
    }

    /// A stop that names a run the Agent is only holding queued stops nothing,
    /// and must say so. It must also leave the waiting message alone: cancelling
    /// it is `cancel_queued_run`'s job, asked for by the queue panel.
    ///
    /// Measured 2026-11-09 on a real conversation: the view kept naming the
    /// queued row while another run streamed, every `abort` answered `is no
    /// longer active`, and this fallback "succeeded" by cancelling the waiting
    /// message  -?so the reader's stop report was a lie and the reply kept
    /// streaming. Reverting the branch to cancel-and-report-success turns the
    /// three assertions below red.
    #[tokio::test]
    async fn a_queued_run_cannot_be_aborted_and_the_waiting_message_survives() {
        let _home = TestHome::new("rc-queued-stop");
        let mock = mock_agent();
        let mut client = connect_agent().await.unwrap();
        mock.push(
            "abort",
            Reply::Reject("run `queued` is no longer active".into()),
        );
        mock.push_run_state(
            "queued",
            serde_json::json!({"activeRun":{"runId":"live"},"queuedRuns":[{"runId":"queued"}]}),
        );
        let error = abort_run_on_agent(&mut client, "abort", "session", Some("queued".into()))
            .await
            .expect_err("a queued run is not something an abort can stop");
        assert!(
            error.to_string().contains("has not started yet"),
            "the failure has to name what is wrong, got: {error}"
        );
        assert!(
            mock.requests_of("cancel_queued_run").is_empty(),
            "an abort must not take the waiting message back as a side effect"
        );
        assert_eq!(
            mock.requests_of("abort").len(),
            1,
            "the live run is not aborted from here either"
        );
        assert_eq!(mock.requests_of("abort")[0].run_id, "queued");
    }

    /// The same refusal, driven through the entry point a stop actually uses and
    /// against a real row: the queued message keeps its `queued` status. This is
    /// the assertion the 2026-11-09 incident failed - the row was rewritten to
    /// `cancelled / abort_requested "Terminated by user."` while its run had
    /// never started, and the reply the reader wanted stopped kept streaming.
    #[tokio::test]
    async fn stopping_a_queued_message_leaves_its_row_queued() {
        let home = TestHome::new("rc-queued-row-intact");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-q"));
        let run = seed_run(&thread.id);
        crate::store::mark_run_queued(&run.id);
        assert_eq!(
            crate::store::get_run(&run.id)
                .expect("run")
                .expect("some")
                .status,
            "queued"
        );

        mock.push(
            "abort",
            Reply::Reject(format!("run `{}` is no longer active", run.id)),
        );
        mock.push_run_state(
            &run.id,
            serde_json::json!({
                "activeRun": {"runId": "live"},
                "queuedRuns": [{"runId": run.id}],
            }),
        );

        let error = abort_run(thread.id.clone(), run.id.clone())
            .await
            .expect_err("a stop that stops nothing must not report success");
        assert!(error.to_string().contains("has not started yet"));
        assert_eq!(
            crate::store::get_run(&run.id)
                .expect("run")
                .expect("some")
                .status,
            "queued",
            "the waiting message is still waiting, not cancelled"
        );
    }

    /// A stale local row is a no-op while nothing is executing: the reader
    /// pressed stop and nothing is left to stop, which is the outcome they
    /// asked for. Once ANOTHER run is executing it is a failure instead  -?the
    /// conversation is still streaming and nothing was stopped. The live run is
    /// never aborted from here (it may belong to another client).
    #[tokio::test]
    async fn a_stale_row_reports_a_still_streaming_conversation_instead_of_success() {
        let _home = TestHome::new("rc-stale-stop");
        let mock = mock_agent();
        let mut client = connect_agent().await.unwrap();

        mock.push(
            "abort",
            Reply::Reject("run `old` is no longer active; current run is `new`".into()),
        );
        mock.push_run_state("old", serde_json::json!({"activeRun":{"runId":"new"}}));
        let error = abort_run_on_agent(&mut client, "abort", "session", Some("old".into()))
            .await
            .expect_err("the conversation keeps streaming, so this stop failed");
        assert!(
            error.to_string().contains("`new` is and was not aborted"),
            "the failure has to name the run that is still live, got: {error}"
        );
        assert_eq!(mock.requests_of("abort").len(), 1);
        assert_eq!(mock.requests_of("abort")[0].run_id, "old");
        assert!(mock.requests_of("cancel_queued_run").is_empty());

        // Same shape, nothing executing: a stop that arrives after the run
        // ended settles as a no-op, because the reader's goal (nothing running)
        // already holds.
        mock.push(
            "abort",
            Reply::Reject("run `old` is no longer active; current run is `new`".into()),
        );
        mock.push_run_state("old", serde_json::json!({}));
        abort_run_on_agent(&mut client, "abort", "session", Some("old".into()))
            .await
            .expect("nothing is executing, so there is nothing to report");
        assert_eq!(mock.requests_of("abort").len(), 2);
    }

    #[tokio::test]
    async fn abort_session_resolves_active_run_and_aborts() {
        let _home = TestHome::new("rc-abort-session");
        let mock = mock_agent();

        mock.push_data(
            "get_state",
            serde_json::json!({"activeRun": {"runId": "run-canonical"}}),
        );
        mock.push("abort", Reply::Data("{}".to_string()));
        abort_session("sess-1").await.expect("abort");
        let abort = &mock.requests_of("abort")[0];
        assert_eq!(abort.run_id, "run-canonical");
        assert_eq!(abort.session_id, "sess-1");
    }

    #[tokio::test]
    async fn abort_session_without_active_run_aborts_with_empty_run_id() {
        let _home = TestHome::new("rc-abort-no-run");
        let mock = mock_agent();

        mock.push_state_for_session(
            "sess-1",
            Reply::TypedData(get_state_payload("sess-1", false)),
        );
        mock.push("abort", Reply::Data("{}".to_string()));
        abort_session("sess-1").await.expect("abort");
        assert_eq!(mock.requests_of("abort")[0].run_id, "");
    }

    #[tokio::test]
    async fn abort_session_error_paths() {
        let _home = TestHome::new("rc-abort-errors");
        let mock = mock_agent();

        // get_state rejected at app level.
        mock.push("get_state", Reply::Reject("no session".to_string()));
        let error = abort_session("sess-1").await.expect_err("state reject");
        assert_eq!(error.to_string(), "no session");

        // get_state transport failure.
        mock.push("get_state", Reply::Status(tonic::Code::Unavailable, "gone"));
        let error = abort_session("sess-1").await.expect_err("state transport");
        assert!(
            error
                .to_string()
                .contains("Unable to read Future Agent run state"),
            "{error}"
        );

        // abort transport failure.
        mock.push_data("get_state", serde_json::json!({}));
        mock.push("abort", Reply::Status(tonic::Code::Internal, "boom"));
        let error = abort_session("sess-1").await.expect_err("abort transport");
        assert!(
            error
                .to_string()
                .contains("Unable to abort Future Agent session"),
            "{error}"
        );

        // abort rejected at app level.
        mock.push_data("get_state", serde_json::json!({}));
        mock.push("abort", Reply::Reject("not running".to_string()));
        let error = abort_session("sess-1").await.expect_err("abort reject");
        assert_eq!(error.to_string(), "not running");
    }

    /// A session the Agent has no record of has nothing to abort. Callers that
    /// only need the session stopped — deleting the conversation waits for
    /// exactly that — must not be told the stop failed, and no abort is worth
    /// sending for a session the Agent cannot resolve.
    #[tokio::test]
    async fn abort_session_is_a_no_op_for_a_session_the_agent_never_had() {
        let _home = TestHome::new("rc-abort-unknown-session");
        let mock = mock_agent();

        mock.push_state_for_session(
            "thread-1",
            Reply::RejectCode(
                future_rpc::session_errors::SESSION_NOT_FOUND_CODE,
                "session not found — pass a valid session_id (new_session creates one)".to_string(),
            ),
        );
        assert_eq!(
            abort_session("thread-1").await.unwrap(),
            AbortSessionOutcome::SessionMissing
        );
        assert!(
            mock.requests_of("abort").is_empty(),
            "no abort is sent for a session that does not exist"
        );

        // An older agent reports it in the message only: same outcome.
        mock.push_state_for_session("thread-2", Reply::Reject("session not found".to_string()));
        assert_eq!(
            abort_session("thread-2").await.unwrap(),
            AbortSessionOutcome::SessionMissing
        );
        assert!(mock.requests_of("abort").is_empty());

        // The agent can also lose the session between the probe and the abort.
        mock.push_state_for_session(
            "thread-3",
            Reply::TypedData(get_state_payload("thread-3", true)),
        );
        mock.push(
            "abort",
            Reply::RejectCode(
                future_rpc::session_errors::SESSION_NOT_FOUND_CODE,
                "session not found — pass a valid session_id (new_session creates one)".to_string(),
            ),
        );
        assert_eq!(
            abort_session("thread-3").await.unwrap(),
            AbortSessionOutcome::SessionMissing
        );
        assert_eq!(mock.requests_of("abort").len(), 1);
    }

    #[tokio::test]
    async fn abort_agent_thread_uses_local_run_id_fallback_and_replica_mapping() {
        let home = TestHome::new("rc-abort-thread");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-1"));

        // No replica mapping: the local run id doubles as the canonical id.
        mock.push("abort", Reply::Data("{}".to_string()));
        abort_agent_thread(&thread.id, Some("run-local"))
            .await
            .expect("abort");
        assert_eq!(mock.requests_of("abort")[0].run_id, "run-local");

        // A replica binding redirects the abort to the canonical run id.
        let lease = AGENT_REPLICAS
            .acquire("run-canonical-2")
            .expect("lease")
            .bind_local(Some("run-local-2"))
            .expect("bind");
        mock.push("abort", Reply::Data("{}".to_string()));
        abort_agent_thread(&thread.id, Some("run-local-2"))
            .await
            .expect("abort");
        assert_eq!(mock.requests_of("abort")[1].run_id, "run-canonical-2");
        drop(lease);

        // An empty local run id falls back to the canonical active-run probe.
        mock.push_data(
            "get_state",
            serde_json::json!({"activeRun": {"runId": "run-probed"}}),
        );
        mock.push("abort", Reply::Data("{}".to_string()));
        abort_agent_thread(&thread.id, Some(""))
            .await
            .expect("abort");
        assert_eq!(mock.requests_of("abort")[2].run_id, "run-probed");

        // Thread without a session id: the thread id doubles as the session.
        let no_session = seed_thread(&workspace.id, None);
        mock.push_data("get_state", serde_json::json!({}));
        mock.push("abort", Reply::Data("{}".to_string()));
        abort_agent_thread(&no_session.id, None)
            .await
            .expect("abort");
        assert_eq!(mock.requests_of("abort")[3].session_id, no_session.id);

        // Unknown thread.
        let error = abort_agent_thread("no-such-thread", None)
            .await
            .expect_err("missing thread");
        assert_eq!(error.to_string(), "Thread could not be loaded.");

        // Abort rejection propagates.
        mock.push("abort", Reply::Reject("nope".to_string()));
        let error = abort_agent_thread(&thread.id, Some("run-local"))
            .await
            .expect_err("abort reject");
        assert_eq!(error.to_string(), "nope");

        // ...unless the rejection is the agent saying it has no such session. A
        // local row can outlive the session it names (the prompt never reached
        // the agent), and `abort_run` still has to cancel that row locally
        // instead of failing the user's stop.
        mock.push(
            "abort",
            Reply::RejectCode(
                future_rpc::session_errors::SESSION_NOT_FOUND_CODE,
                "session not found — pass a valid session_id (new_session creates one)".to_string(),
            ),
        );
        abort_agent_thread(&thread.id, Some("run-local"))
            .await
            .expect("nothing to abort");

        // A thread whose session the agent never had, probed with no local run
        // id: no abort is sent at all.
        let unbound = seed_thread(&workspace.id, None);
        mock.push_state_for_session(
            &unbound.id,
            Reply::RejectCode(
                future_rpc::session_errors::SESSION_NOT_FOUND_CODE,
                "session not found — pass a valid session_id (new_session creates one)".to_string(),
            ),
        );
        let aborts_before = mock.requests_of("abort").len();
        abort_agent_thread(&unbound.id, None)
            .await
            .expect("nothing to abort");
        assert_eq!(mock.requests_of("abort").len(), aborts_before);
    }

    #[tokio::test]
    async fn abort_run_cancels_locally_and_tolerates_a_down_agent() {
        let home = TestHome::new("rc-abort-run");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-1"));
        let run = seed_run(&thread.id);

        // Healthy abort: the run is cancelled and returned.
        mock.push("abort", Reply::Data("{}".to_string()));
        let record = abort_run(thread.id.clone(), run.id.clone())
            .await
            .expect("abort run");
        assert_eq!(record.status, "cancelled");
        assert_eq!(record.error_type.as_deref(), Some("abort_requested"));

        // Agent down (Unavailable transport): still cancelled locally.
        let run2 = seed_run(&thread.id);
        mock.push(
            "abort",
            Reply::Status(tonic::Code::Unavailable, "agent dead"),
        );
        let record = abort_run(thread.id.clone(), run2.id.clone())
            .await
            .expect("abort tolerated");
        assert_eq!(record.status, "cancelled");

        // A non-Unavailable failure propagates and the run stays untouched.
        let run3 = seed_run(&thread.id);
        mock.push("abort", Reply::Status(tonic::Code::Internal, "boom"));
        let error = abort_run(thread.id.clone(), run3.id.clone())
            .await
            .expect_err("internal error propagates");
        assert!(error
            .to_string()
            .contains("Unable to abort Future Agent run"));
        assert_eq!(
            store::get_run(&run3.id).expect("run").expect("some").status,
            "running",
            "a failed abort leaves the run active"
        );
    }

    #[tokio::test]
    async fn abort_run_preserves_a_terminal_run_state() {
        let home = TestHome::new("rc-abort-terminal");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-1"));
        let run = seed_run(&thread.id);
        store::update_run_status_if_active(store::UpdateRunStatusInput {
            run_id: run.id.clone(),
            status: "completed".to_string(),
            error_message: None,
            error_type: None,
        })
        .expect("complete");

        mock.push("abort", Reply::Data("{}".to_string()));
        let record = abort_run(thread.id.clone(), run.id.clone())
            .await
            .expect("abort returns current state");
        assert_eq!(
            record.status, "completed",
            "the CAS writer never rewrites a terminal state"
        );
    }

    #[tokio::test]
    async fn a_stop_reported_by_the_agent_settles_the_row_cancelled() {
        let home = TestHome::new("rc-mark-cancelled");
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-1"));
        let run = seed_run(&thread.id);

        // Nothing to settle without a run id.
        mark_run_cancelled_if_active(None, "[RUN_CANCELLED] run was cancelled before it answered");

        mark_run_cancelled_if_active(
            Some(&run.id),
            "[RUN_CANCELLED] run was cancelled before it answered",
        );
        let record = store::get_run(&run.id).expect("run").expect("some");
        assert_eq!(
            record.status, "cancelled",
            "a stop the Agent reports is a stop, not a failure"
        );
        assert_eq!(record.error_type.as_deref(), Some("cancelled"));
        assert!(record.ended_at.is_some(), "a stopped run is terminal");

        // The stop that already landed survives a later failure report.
        mark_run_failed_if_active(Some(&run.id), "boom");
        let record = store::get_run(&run.id).expect("run").expect("some");
        assert_eq!(record.status, "cancelled");
    }

    #[tokio::test]
    async fn mark_run_status_helpers_noop_on_none_and_report_store_errors() {
        let home = TestHome::new("rc-mark");
        store::update_app_settings(store::UpdateAppSettingsInput {
            auto_title_first_turn: Some(false),
            ..Default::default()
        })
        .expect("disable background titles for status-only test");
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-1"));
        let run = seed_run(&thread.id);

        mark_run_failed_if_active(None, "ignored");
        assert!(mark_run_completed_if_active(None).is_none());

        mark_run_failed_if_active(Some(&run.id), "boom");
        let record = store::get_run(&run.id).expect("run").expect("some");
        assert_eq!(record.status, "failed");
        assert_eq!(record.error_message.as_deref(), Some("boom"));

        let run2 = seed_run(&thread.id);
        assert!(mark_run_completed_if_active(Some(&run2.id)).is_none());
        let record = store::get_run(&run2.id).expect("run").expect("some");
        assert_eq!(record.status, "completed");

        // Store failures are logged, never propagated.
        let prev = super::super::test_support::break_home();
        mark_run_failed_if_active(Some(&run.id), "boom again");
        assert!(mark_run_completed_if_active(Some(&run.id)).is_none());
        super::super::test_support::restore_home(prev);
        assert_eq!(
            store::get_run(&run.id).expect("run").expect("some").status,
            "failed",
            "the broken-home writes changed nothing"
        );
    }

    async fn complete_and_wait(run_id: &str) {
        if let Some(task) = mark_run_completed_if_active(Some(run_id)) {
            task.await.expect("title task");
        }
    }

    fn enable_title_generation(language: &str) {
        store::update_app_settings(store::UpdateAppSettingsInput {
            auto_title_first_turn: Some(true),
            title_language: Some(language.into()),
            ..Default::default()
        })
        .expect("enable titles");
    }

    #[tokio::test]
    async fn auto_title_names_a_conversation_once_the_last_queued_turn_settles() {
        let home = TestHome::new("rc-steered-settle-title");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        enable_title_generation("zh");
        // A worker conversation: the goal plane named it after the goal and
        // steered it again before the first reply landed, so a second run row
        // already exists — `isStreaming` never drops between the two turns.
        let thread = seed_titleable_thread(&workspace.id, "sess-worker");
        let steered = seed_run(&thread.id);
        let queued = seed_run(&thread.id);

        complete_and_wait(&steered.id).await;
        assert!(
            mock.requests_of("generate_session_title").is_empty(),
            "a conversation that still owes a turn is not named"
        );
        assert!(
            mock.requests_of("get_state").is_empty(),
            "the queued run is visible locally, so the Agent is not even probed"
        );

        // The steering turn finishes and nothing is owed: name it now, not
        // never (what the run-count gate did for every steered conversation).
        mock.push_state_for_session(
            "sess-worker",
            Reply::TypedData(get_state_payload("sess-worker", false)),
        );
        mock.push_data(
            "generate_session_title",
            serde_json::json!({"title":"覆盖率 worker 收尾", "model":"test"}),
        );
        mock.push_data("set_session_name", serde_json::json!({}));
        complete_and_wait(&queued.id).await;
        assert_eq!(
            store::get_thread(&thread.id).unwrap().unwrap().title,
            "覆盖率 worker 收尾"
        );

        // Named once: a later turn cannot regenerate it.
        let later = seed_run(&thread.id);
        complete_and_wait(&later.id).await;
        assert_eq!(mock.requests_of("generate_session_title").len(), 1);
        assert_eq!(mock.requests_of("set_session_name").len(), 1);
    }

    #[tokio::test]
    async fn auto_title_never_replaces_a_name_someone_chose() {
        let home = TestHome::new("rc-renamed-not-titled");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        enable_title_generation("zh");
        let thread = seed_titleable_thread(&workspace.id, "sess-named");
        store::rename_thread(store::RenameThreadInput {
            thread_id: thread.id.clone(),
            title: "人工命名".into(),
        })
        .expect("rename");
        // A completed first turn leaves a one-exchange history and an idle
        // Agent behind. The superseded rule needed both to call this
        // conversation a new one — and with them scripted it renamed a name
        // someone chose, which is the failure this test pins. The title alone
        // decides now, so neither is asked for.
        mock.push_typed_data("get_session_entries", first_pair());
        mock.push_state_for_session(
            "sess-named",
            Reply::TypedData(get_state_payload("sess-named", false)),
        );

        let run = seed_run(&thread.id);
        complete_and_wait(&run.id).await;
        assert!(
            mock.requests_of("generate_session_title").is_empty(),
            "a rename is permanent: the name must not be generated away"
        );
        assert!(
            mock.requests_of("get_state").is_empty(),
            "an already-false gate must not even probe the Agent"
        );
        assert_eq!(
            store::get_thread(&thread.id).unwrap().unwrap().title,
            "人工命名"
        );
    }

    fn first_pair() -> serde_json::Value {
        serde_json::json!({"entries": [
            {"id":"u1", "kind":"user", "role":"user", "createdAtMs":1000, "blocks":[]},
            {"id":"a1", "kind":"assistant", "role":"assistant", "createdAtMs":1001, "blocks":[]}
        ]})
    }

    #[tokio::test]
    async fn first_turn_generates_and_saves_title_once_without_compacting() {
        let home = TestHome::new("rc-first-turn-title");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        for language in ["zh", "en"] {
            let thread = seed_titleable_thread(&workspace.id, language);
            let run = seed_run(&thread.id);
            let settings = store::update_app_settings(store::UpdateAppSettingsInput {
                title_language: Some(language.into()),
                ..Default::default()
            })
            .expect("set title language");
            assert!(
                settings.auto_title_first_turn,
                "title generation is enabled by default"
            );
            mock.push_state_for_session(
                language,
                Reply::TypedData(get_state_payload(language, false)),
            );
            mock.push_data(
                "generate_session_title",
                serde_json::json!({"title":"Generated title", "model":"test"}),
            );
            mock.push_data("set_session_name", serde_json::json!({}));

            complete_and_wait(&run.id).await;
            let request = mock.requests_of("generate_session_title").pop().unwrap();
            assert_eq!(request.session_id, language);
            assert_eq!(request.mode, language);
            let rename = mock.requests_of("set_session_name").pop().unwrap();
            assert_eq!(rename.session_id, language);
            assert_eq!(rename.name, "Generated title");
            assert_eq!(
                store::get_thread(&thread.id).unwrap().unwrap().title,
                "Generated title"
            );
            // Replayed completion/reattachment and later turns cannot generate again.
            complete_and_wait(&run.id).await;
            let second = seed_run(&thread.id);
            complete_and_wait(&second.id).await;
        }
        assert_eq!(mock.requests_of("generate_session_title").len(), 2);
        assert_eq!(mock.requests_of("set_session_name").len(), 2);
        assert!(mock.requests_of("compact").is_empty());
        assert!(mock.requests_of("prompt").is_empty());
    }

    #[tokio::test]
    async fn a_disabled_setting_leaves_a_conversation_unnamed_until_the_next_turn_settles() {
        let home = TestHome::new("rc-first-turn-opt-out");
        store::update_app_settings(store::UpdateAppSettingsInput {
            auto_title_first_turn: Some(false),
            ..Default::default()
        })
        .expect("explicitly disable titles");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_titleable_thread(&workspace.id, "sess-1");
        let first = seed_run(&thread.id);
        complete_and_wait(&first.id).await;
        assert!(mock.requests_of("get_state").is_empty());
        enable_title_generation("en");
        // Replaying the settled run generates nothing, and turning the setting
        // on never names a conversation by itself.
        complete_and_wait(&first.id).await;
        assert!(mock.requests_of("generate_session_title").is_empty());
        assert!(mock.requests_of("get_state").is_empty());
        // The next turn that settles does name it.
        mock.push_state_for_session(
            "sess-1",
            Reply::TypedData(get_state_payload("sess-1", false)),
        );
        mock.push_data(
            "generate_session_title",
            serde_json::json!({"title":"Named later", "model":"test"}),
        );
        mock.push_data("set_session_name", serde_json::json!({}));
        let second = seed_run(&thread.id);
        complete_and_wait(&second.id).await;
        assert_eq!(
            store::get_thread(&thread.id).unwrap().unwrap().title,
            "Named later"
        );
        assert!(mock.requests_of("compact").is_empty());
    }

    #[tokio::test]
    async fn an_unsuccessful_turn_is_not_named_but_the_next_settled_turn_is() {
        let home = TestHome::new("rc-first-turn-unsuccessful");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        enable_title_generation("en");
        for (named, status) in ["failed", "cancelled"].into_iter().enumerate() {
            let thread = seed_titleable_thread(&workspace.id, status);
            let first = seed_run(&thread.id);
            store::update_run_status_if_active(store::UpdateRunStatusInput {
                run_id: first.id.clone(),
                status: status.into(),
                error_message: None,
                error_type: None,
            })
            .expect("settle unsuccessfully");
            complete_and_wait(&first.id).await;
            assert_eq!(
                mock.requests_of("generate_session_title").len(),
                named,
                "a turn that failed cannot name the conversation"
            );
            mock.push_state_for_session(status, Reply::TypedData(get_state_payload(status, false)));
            mock.push_data(
                "generate_session_title",
                serde_json::json!({"title":"Named on success", "model":"test"}),
            );
            mock.push_data("set_session_name", serde_json::json!({}));
            let second = seed_run(&thread.id);
            complete_and_wait(&second.id).await;
            assert_eq!(store::get_run(&first.id).unwrap().unwrap().status, status);
        }
        assert_eq!(mock.requests_of("generate_session_title").len(), 2);
        assert!(mock.requests_of("compact").is_empty());
    }

    /// The guards of the auto-title pass, called directly: each one is a
    /// precondition that must silently skip the *model call*, not fail the run.
    #[tokio::test]
    async fn title_first_turn_guards_skip_the_model_call() {
        let home = TestHome::new("rc-title-guards");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");

        // (1) The setting is off for this installation.
        store::update_app_settings(store::UpdateAppSettingsInput {
            auto_title_first_turn: Some(false),
            ..Default::default()
        })
        .expect("opt out");
        super::title_settled_thread_if_enabled("no-such-run")
            .await
            .expect("an opted-out installation does nothing");

        // (2) The Run id is unknown (deleted between completion and this pass).
        enable_title_generation("en");
        super::title_settled_thread_if_enabled("no-such-run")
            .await
            .expect("an unknown run is a no-op");

        // (3) The conversation has no Agent session bound yet.
        let unbound = seed_thread(&workspace.id, None);
        let unbound_run = seed_run(&unbound.id);
        super::title_settled_thread_if_enabled(&unbound_run.id)
            .await
            .expect("an unbound conversation is a no-op");
        assert!(
            mock.requests_of("generate_session_title").is_empty(),
            "no session means no model call"
        );

        // NOTE: two guards after this point are not exercised here, and cannot
        // be: `super::get_session_entries` always builds `{ "entries": … }`
        // itself, so the `entries` None-guard (189-190) defends against a shape
        // its own helper cannot produce; and the missing-conversation guard
        // (178-179) needs a Run row whose thread row is gone, which the
        // `runs → threads` foreign key refuses to create.
    }

    #[tokio::test]
    async fn a_conversation_that_arrived_with_a_name_is_not_titled() {
        let home = TestHome::new("rc-imported-name");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        enable_title_generation("en");
        // An imported conversation (or a fork): the Desktop did not mint its
        // title, so a generated one could undo a name chosen where the
        // conversation came from.
        let thread = seed_thread(&workspace.id, Some("imported-session"));
        assert!(
            thread.title_seed.is_none(),
            "a thread created around an existing session carries no seed"
        );
        let run = seed_run(&thread.id);
        complete_and_wait(&run.id).await;
        assert!(mock.requests_of("generate_session_title").is_empty());
        assert!(mock.requests_of("get_state").is_empty());
        assert_eq!(
            store::get_thread(&thread.id).unwrap().unwrap().title,
            thread.title
        );
    }

    #[tokio::test]
    async fn title_failure_leaves_answer_and_title_unchanged_without_retry() {
        let home = TestHome::new("rc-first-turn-title-failure");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        enable_title_generation("en");
        for failure in ["generate", "empty", "save"] {
            let thread = seed_titleable_thread(&workspace.id, failure);
            let run = seed_run(&thread.id);
            mock.push_state_for_session(
                failure,
                Reply::TypedData(get_state_payload(failure, false)),
            );
            match failure {
                "generate" => mock.push(
                    "generate_session_title",
                    Reply::Reject("title failed".into()),
                ),
                "empty" => {
                    mock.push_data("generate_session_title", serde_json::json!({"title":" "}))
                }
                _ => {
                    mock.push_data(
                        "generate_session_title",
                        serde_json::json!({"title":"Suggested title"}),
                    );
                    mock.push("set_session_name", Reply::Reject("rename failed".into()));
                }
            }
            complete_and_wait(&run.id).await;
            complete_and_wait(&run.id).await;
            assert_eq!(
                store::get_run(&run.id).unwrap().unwrap().status,
                "completed"
            );
            assert_eq!(
                store::get_thread(&thread.id).unwrap().unwrap().title,
                thread.title
            );
        }
        assert_eq!(mock.requests_of("generate_session_title").len(), 3);
        assert_eq!(mock.requests_of("set_session_name").len(), 1);
        assert!(mock.requests_of("compact").is_empty());
    }

    #[tokio::test]
    async fn cleanup_cancels_an_inflight_background_title() {
        let home = TestHome::new("rc-title-cleanup");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        enable_title_generation("en");
        let thread = seed_titleable_thread(&workspace.id, "title-cleanup");
        let run = seed_run(&thread.id);
        mock.push_state_for_session(
            "title-cleanup",
            Reply::TypedData(get_state_payload("title-cleanup", false)),
        );
        let (entered, observed) = tokio::sync::oneshot::channel();
        let (answer, data) = tokio::sync::oneshot::channel();
        mock.push("generate_session_title", Reply::Deferred { entered, data });
        let task = mark_run_completed_if_active(Some(&run.id)).expect("background title");
        tokio::time::timeout(std::time::Duration::from_secs(5), observed)
            .await
            .unwrap()
            .unwrap();
        crate::runtime::cancel_test_tasks();
        tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .expect("cleanup must terminate the title task before HOME changes")
            .unwrap();
        let _ = answer.send(serde_json::json!({"title":"Late title"}));
        assert_eq!(
            store::get_thread(&thread.id).unwrap().unwrap().title,
            thread.title
        );
        assert!(mock.requests_of("set_session_name").is_empty());
        assert_eq!(
            store::get_run(&run.id).unwrap().unwrap().status,
            "completed"
        );
    }

    #[tokio::test]
    async fn background_title_does_not_block_completion_or_overwrite_newer_work() {
        let home = TestHome::new("rc-first-turn-title-race");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        for change in ["rename", "disable", "next-turn"] {
            enable_title_generation("en");
            let thread = seed_titleable_thread(&workspace.id, change);
            let run = seed_run(&thread.id);
            mock.push_state_for_session(change, Reply::TypedData(get_state_payload(change, false)));
            let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
            let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
            mock.push(
                "generate_session_title",
                Reply::Deferred {
                    entered: entered_tx,
                    data: reply_rx,
                },
            );
            let task = mark_run_completed_if_active(Some(&run.id)).expect("background task");
            tokio::time::timeout(std::time::Duration::from_secs(5), entered_rx)
                .await
                .unwrap()
                .unwrap();
            assert!(!task.is_finished());
            assert_eq!(
                store::get_run(&run.id).unwrap().unwrap().status,
                "completed"
            );
            let expected = match change {
                "rename" => {
                    store::rename_thread(store::RenameThreadInput {
                        thread_id: thread.id.clone(),
                        title: "User title".into(),
                    })
                    .unwrap();
                    "User title".to_string()
                }
                "disable" => {
                    store::update_app_settings(store::UpdateAppSettingsInput {
                        auto_title_first_turn: Some(false),
                        ..Default::default()
                    })
                    .unwrap();
                    thread.title.clone()
                }
                _ => {
                    seed_run(&thread.id);
                    thread.title.clone()
                }
            };
            reply_tx
                .send(serde_json::json!({"title":"Stale title"}))
                .unwrap();
            task.await.unwrap();
            assert_eq!(
                store::get_thread(&thread.id).unwrap().unwrap().title,
                expected
            );
        }
        assert!(mock.requests_of("set_session_name").is_empty());
        assert!(mock.requests_of("compact").is_empty());
    }

    /// The last thing that can happen while the model works: the conversation
    /// itself is deleted (or its row re-pointed at another Agent session). Then
    /// the pending title must be dropped, not written onto a thread that no
    /// longer exists — and the pass must not fail the completed run over it.
    #[tokio::test]
    async fn a_conversation_deleted_while_titling_drops_the_pending_title() {
        let home = TestHome::new("rc-title-deleted-mid-flight");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        enable_title_generation("en");
        // Must be TITLEABLE: `seed_thread` leaves `title_seed` unset, which since
        // upstream's settled-thread work means "arrived with a name of its own and
        // is never auto-titled" - the pass then bails before the model call and the
        // window this test needs cannot open.
        let thread = seed_titleable_thread(&workspace.id, "sess-deleted-mid-flight");
        let run = seed_run(&thread.id);
        mock.push_state_for_session(
            "sess-deleted-mid-flight",
            Reply::TypedData(get_state_payload("sess-deleted-mid-flight", false)),
        );
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        mock.push(
            "generate_session_title",
            Reply::Deferred {
                entered: entered_tx,
                data: reply_rx,
            },
        );

        let task = mark_run_completed_if_active(Some(&run.id)).expect("background task");
        tokio::time::timeout(std::time::Duration::from_secs(5), entered_rx)
            .await
            .unwrap()
            .unwrap();
        // The model is mid-flight: delete the conversation out from under it.
        store::delete_thread(&thread.id).expect("delete the conversation");
        reply_tx
            .send(serde_json::json!({"title":"Stale title"}))
            .unwrap();
        task.await
            .expect("a deleted conversation must not fail the run");

        assert!(
            store::get_thread(&thread.id).expect("get").is_none(),
            "the deleted conversation stays deleted"
        );
        assert!(
            mock.requests_of("set_session_name").is_empty(),
            "no title may be pushed to the Agent for a conversation that is gone"
        );
    }

    /// A second turn landing while the pass is between its two run-count reads
    /// makes the row stop being "the first turn": the pending title must be
    /// dropped rather than written onto a conversation that has moved on.
    #[tokio::test]
    async fn a_second_turn_during_the_history_read_drops_the_pending_title() {
        let home = TestHome::new("rc-title-second-turn");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        enable_title_generation("en");
        let thread = seed_titleable_thread(&workspace.id, "sess-second-turn");
        let original_title = thread.title.clone();
        let run = seed_run(&thread.id);
        mock.push_state_for_session(
            "sess-second-turn",
            Reply::TypedData(get_state_payload("sess-second-turn", false)),
        );
        // Hold the MODEL CALL open: since the settled-thread rewrite the pass
        // re-checks `has_active_run` after the suggestion comes back (the history
        // read this fixture used to block is no longer part of the path), so the
        // second turn has to land while the title is in flight.
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        mock.push(
            "generate_session_title",
            Reply::Deferred {
                entered: entered_tx,
                data: reply_rx,
            },
        );

        let task = mark_run_completed_if_active(Some(&run.id)).expect("background task");
        tokio::time::timeout(std::time::Duration::from_secs(5), entered_rx)
            .await
            .unwrap()
            .unwrap();
        // The conversation is no longer a single-turn one.
        seed_run(&thread.id);
        reply_tx
            .send(serde_json::json!({"title": "Stale title"}))
            .expect("release the model call");
        task.await
            .expect("a grown conversation must not fail the run");

        assert_eq!(
            store::get_thread(&thread.id)
                .expect("get")
                .expect("thread")
                .title,
            original_title,
            "the pending title is not applied to a conversation with a second turn"
        );
        assert!(
            mock.requests_of("set_session_name").is_empty(),
            "the suggestion must not be pushed to the Agent once a turn is owed"
        );
    }

    /// Exercise all 25 real RPC polls with a controlled inter-poll clock.
    /// Network/scheduler latency must not consume the five-second logical
    /// budget before the final retry. The unanswered-RPC test above separately
    /// checks the unchanged production deadline against the real clock.
    #[tokio::test]
    async fn wait_for_agent_idle_gives_up_when_the_agent_never_settles() {
        let _home = TestHome::new("rc-idle-exhausted");
        let mock = mock_agent();
        for _ in 0..25 {
            mock.push_state_for_session("busy", Reply::TypedData(get_state_payload("busy", true)));
        }

        tokio::time::pause();
        // A ready task prevents Tokio's idle auto-advance while the real RPC
        // server runs on its own runtime. Only the explicit poll waits advance
        // this test's clock, after the preceding response has been decoded.
        let clock_guard = tokio::spawn(async {
            loop {
                tokio::task::yield_now().await;
            }
        });
        let started = tokio::time::Instant::now();
        let idle = wait_for_agent_idle_with_wait("busy", || async {
            tokio::time::advance(std::time::Duration::from_millis(200)).await;
        })
        .await;
        clock_guard.abort();
        clock_guard
            .await
            .expect_err("the clock guard was cancelled");
        assert!(!idle, "a session that never settles must not read as idle");
        assert_eq!(
            mock.requests_of("get_state").len(),
            25,
            "the whole retry budget is spent before giving up"
        );
        assert_eq!(
            started.elapsed(),
            std::time::Duration::from_secs(5),
            "all 25 waits consume exactly the production deadline"
        );
        assert!(
            started.elapsed() >= std::time::Duration::from_millis(200),
            "it must have waited between polls, not given up immediately"
        );
    }

    #[tokio::test]
    async fn wait_for_agent_idle_returns_when_not_streaming() {
        let _home = TestHome::new("rc-idle");
        let mock = mock_agent();

        mock.push_state_for_session(
            "sess-1",
            Reply::TypedData(get_state_payload("sess-1", false)),
        );
        assert!(wait_for_agent_idle("sess-1").await);
        assert_eq!(mock.requests_of("get_state").len(), 1);

        // Streaming twice, then idle: polls until the agent confirms quiet.
        mock.push_state_for_session(
            "sess-1",
            Reply::TypedData(get_state_payload("sess-1", true)),
        );
        mock.push_state_for_session(
            "sess-1",
            Reply::TypedData(get_state_payload("sess-1", true)),
        );
        mock.push_state_for_session(
            "sess-1",
            Reply::TypedData(get_state_payload("sess-1", false)),
        );
        assert!(wait_for_agent_idle("sess-1").await);
        assert_eq!(mock.requests_of("get_state").len(), 4);

        // Transport failure cannot confirm that the Agent is idle.
        mock.push_state_for_session("sess-1", Reply::Status(tonic::Code::Unavailable, "gone"));
        assert!(!wait_for_agent_idle("sess-1").await);
        assert_eq!(mock.requests_of("get_state").len(), 5);

        // An unparseable state payload also cannot confirm idle.
        mock.push_state_for_session("sess-1", Reply::Data("not json".to_string()));
        assert!(!wait_for_agent_idle("sess-1").await);
        assert_eq!(mock.requests_of("get_state").len(), 6);

        // A session the Agent has no record of cannot be streaming, and no
        // later poll would answer differently: that is confirmation, not a
        // timeout. The local row naming it is stale, and its owner has to stop
        // waiting on a session that does not exist.
        mock.push_state_for_session(
            "sess-gone",
            Reply::RejectCode(
                future_rpc::session_errors::SESSION_NOT_FOUND_CODE,
                "session not found — pass a valid session_id (new_session creates one)".to_string(),
            ),
        );
        assert!(wait_for_agent_idle("sess-gone").await);
        assert_eq!(mock.requests_of("get_state").len(), 7, "one poll is enough");
    }

    #[tokio::test]
    async fn wait_for_agent_idle_returns_immediately_when_agent_unreachable() {
        let _home = TestHome::new("rc-idle-down");
        let _mock = mock_agent();
        let prev = std::env::var("FUTURE_AGENT_GRPC_ADDR").ok();
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", "http://[::1");
        assert!(!wait_for_agent_idle("sess-1").await);
        if let Some(prev) = prev {
            std::env::set_var("FUTURE_AGENT_GRPC_ADDR", prev);
        }
    }

    /// The thread-missing guard is reachable: foreign-key enforcement is a
    /// *connection* pragma (`CONNECTION_PRAGMAS` turns it ON per connection),
    /// not a property of the file, so a raw connection that turns it OFF can
    /// leave a Run row whose conversation row is gone — the shape a legacy or
    /// externally written `app.db` can also carry. The title pass must treat
    /// that as a no-op rather than error.
    #[tokio::test]
    async fn auto_title_ignores_a_run_whose_thread_row_is_gone() {
        let home = TestHome::new("rc-orphan-run");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        enable_title_generation("en");
        let thread = seed_thread(&workspace.id, Some("sess-orphan"));
        let run = seed_run(&thread.id);

        let db = future_app_settings::app_db_path().expect("app db path");
        let conn = rusqlite::Connection::open(db).expect("open app db");
        conn.execute_batch("PRAGMA foreign_keys = OFF;")
            .expect("disable foreign keys for this connection");
        let deleted = conn
            .execute("DELETE FROM threads WHERE id = ?1", [&thread.id])
            .expect("delete the conversation row");
        assert_eq!(deleted, 1, "the conversation row must actually be gone");
        drop(conn);

        title_settled_thread_if_enabled(&run.id)
            .await
            .expect("a run whose conversation vanished is a no-op");
        assert!(
            mock.requests_of("generate_session_title").is_empty(),
            "no title is generated for a conversation that no longer exists"
        );
    }

    /// The abort path's own refusal arms, each one a race the Agent can really
    /// produce: the run vanished together with its session between the abort and
    /// the probe, the session vanished between the probe and the queued cancel,
    /// and a refusal that carries no message at all.
    #[tokio::test]
    async fn an_abort_refusal_names_the_operation_and_a_vanished_session_is_not_an_error() {
        let _home = TestHome::new("rc-abort-refusal-arms");
        let mock = mock_agent();
        let mut client = connect_agent().await.expect("mock client");
        let not_found = future_rpc::session_errors::SESSION_NOT_FOUND_CODE;

        // The run is gone and so is the session it belonged to: the probe is
        // what tells them apart, and the answer is "nothing to abort".
        mock.push(
            "abort",
            Reply::Reject("run `r1` is no longer active; current run is `r9`".into()),
        );
        mock.push(
            "get_state#r1",
            Reply::RejectCode(not_found, "session not found".into()),
        );
        assert_eq!(
            abort_run_on_agent(&mut client, "abort", "session-r1", Some("r1".into()))
                .await
                .expect("a vanished session has nothing to abort"),
            AbortSessionOutcome::SessionMissing
        );

        // Queued when probed: nothing was aborted, so the queue is not touched
        // either - not even to cancel the waiting message. (That used to be the
        // substitute for a failed stop; see
        // `a_queued_run_cannot_be_aborted_and_the_waiting_message_survives`.)
        mock.push(
            "abort",
            Reply::Reject("run `r2` is no longer active".into()),
        );
        mock.push(
            "get_state#r2",
            Reply::Data(serde_json::json!({"queuedRuns": [{"runId": "r2"}]}).to_string()),
        );
        let error = abort_run_on_agent(&mut client, "abort", "session-r2", Some("r2".into()))
            .await
            .expect_err("a queued run is not something an abort can stop");
        assert!(error.to_string().contains("has not started yet"));
        assert_eq!(
            mock.requests_of("cancel_queued_run").len(),
            0,
            "a failed stop must not take the waiting message back"
        );

        // A refusal with no message is still reported, and it names what failed
        // rather than surfacing an empty error to the composer.
        mock.push("abort", Reply::Reject(String::new()));
        let error = abort_run_on_agent(&mut client, "abort", "session-r3", None)
            .await
            .expect_err("a refusal is reported");
        assert_eq!(
            error.to_string(),
            "Future Agent rejected the abort request."
        );
    }

    /// The state probe's refusal has the same shape: the Agent's own sentence
    /// when it sent one, and a sentence naming the request when it did not — an
    /// empty error must never reach the UI as an empty bubble.
    #[tokio::test]
    async fn a_rejected_state_probe_names_the_request_it_could_not_answer() {
        let _home = TestHome::new("rc-state-refusal-empty");
        let mock = mock_agent();
        mock.push_state_for_session("sess-blank", Reply::Reject(String::new()));
        let error = abort_session("sess-blank")
            .await
            .expect_err("a rejected probe is an error");
        assert_eq!(
            error.to_string(),
            "Future Agent rejected the state request."
        );

        mock.push_state_for_session("sess-own", Reply::Reject("agent is loading".into()));
        let error = abort_session("sess-own")
            .await
            .expect_err("a rejected probe is an error");
        assert_eq!(error.to_string(), "agent is loading");
    }

    /// Stopping a run through another conversation's id is refused before any
    /// Agent call: the row belongs to a different thread, and aborting it from
    /// here would cancel another conversation's live turn.
    #[tokio::test]
    async fn aborting_a_run_from_the_wrong_conversation_is_refused() {
        let home = TestHome::new("rc-abort-wrong-thread");
        let _mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-wrong-thread"));
        let run = seed_run(&thread.id);

        let error = abort_run("some-other-thread".into(), run.id.clone())
            .await
            .expect_err("a run of another conversation is not aborted");
        assert_eq!(error.to_string(), "Run does not belong to this thread.");
        assert_eq!(
            store::get_run(&run.id)
                .expect("read run")
                .expect("run")
                .status,
            "running",
            "a refused abort leaves the run row as it was"
        );
    }

    /// A titleable conversation with no Agent session cannot be named: there is
    /// no session to ask for a title about, and inventing one would spend a model
    /// call on something that does not exist.
    #[tokio::test]
    async fn a_conversation_with_no_agent_session_is_left_unnamed() {
        let home = TestHome::new("rc-title-no-session");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        enable_title_generation("en");
        // A conversation created without an Agent session is minted with its own
        // title as the seed, so the only thing missing is the session itself.
        let thread = seed_thread(&workspace.id, None);
        assert_eq!(thread.title_seed.as_deref(), Some(thread.title.as_str()));
        assert!(thread.agent_session_id.is_none());
        let run = seed_run(&thread.id);

        complete_and_wait(&run.id).await;

        assert!(
            mock.requests_of("generate_session_title").is_empty(),
            "no title is generated without an Agent session"
        );
        assert_eq!(
            store::get_thread(&thread.id)
                .expect("read thread")
                .expect("thread")
                .title,
            thread.title
        );
    }

    /// Two things can change while the completion job waits for the Agent to go
    /// idle, and both make the title it was about to write stale work: the user
    /// sent another turn (that turn's own completion will name the
    /// conversation), or naming was turned off in Settings.
    #[tokio::test]
    async fn a_title_is_dropped_when_a_turn_becomes_owed_or_naming_is_turned_off_mid_wait() {
        let home = TestHome::new("rc-title-race-mid-wait");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        enable_title_generation("en");

        // A turn becomes owed while the idle poll is in flight.
        let owed_thread = seed_titleable_thread(&workspace.id, "sess-owed");
        let owed_run = seed_run(&owed_thread.id);
        let (entered, observed) = tokio::sync::oneshot::channel();
        let (answer, data) = tokio::sync::oneshot::channel();
        mock.push("get_state", Reply::Deferred { entered, data });
        let task = mark_run_completed_if_active(Some(&owed_run.id)).expect("a completion job runs");
        tokio::time::timeout(std::time::Duration::from_secs(5), observed)
            .await
            .expect("the idle poll started")
            .expect("the poll reports entry");
        let _next_turn = seed_run(&owed_thread.id);
        answer
            .send(get_state_payload("sess-owed", false))
            .expect("answer the idle poll");
        task.await.expect("title task");
        assert!(
            mock.requests_of("generate_session_title").is_empty(),
            "a conversation that owes a turn is not named"
        );

        // Naming is turned off while the idle poll is in flight.
        let off_thread = seed_titleable_thread(&workspace.id, "sess-off");
        let off_run = seed_run(&off_thread.id);
        let (entered, observed) = tokio::sync::oneshot::channel();
        let (answer, data) = tokio::sync::oneshot::channel();
        mock.push("get_state", Reply::Deferred { entered, data });
        let task = mark_run_completed_if_active(Some(&off_run.id)).expect("a completion job runs");
        tokio::time::timeout(std::time::Duration::from_secs(5), observed)
            .await
            .expect("the idle poll started")
            .expect("the poll reports entry");
        store::update_app_settings(store::UpdateAppSettingsInput {
            auto_title_first_turn: Some(false),
            ..Default::default()
        })
        .expect("turn naming off");
        answer
            .send(get_state_payload("sess-off", false))
            .expect("answer the idle poll");
        task.await.expect("title task");
        assert!(
            mock.requests_of("generate_session_title").is_empty(),
            "a setting turned off mid-wait is honoured before the model call"
        );
        assert_eq!(
            store::get_thread(&off_thread.id)
                .expect("read thread")
                .expect("thread")
                .title,
            off_thread.title,
            "the minted title is left in place"
        );
    }

    /// Taking one waiting message back: the reader built this queue by hand, so
    /// its row must end as a removal (`queue_cancelled`), not as a stopped run —
    /// and every way a take-back can fail has to reach the caller instead of
    /// leaving the message looking sent.
    #[tokio::test]
    async fn taking_a_queued_message_back_settles_its_row_and_names_every_failure() {
        let home = TestHome::new("rc-cancel-queued");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-q"));
        let run = seed_run(&thread.id);
        crate::store::mark_run_queued(&run.id);

        let error = cancel_queued_run("sess-q", "   ")
            .await
            .expect_err("a take-back that names no message cannot be sent");
        assert_eq!(
            error.to_string(),
            "Run id is required to take a queued message back."
        );
        assert!(
            mock.requests_of("cancel_queued_run").is_empty(),
            "no RPC is sent when the take-back names nothing"
        );
        assert_eq!(
            store::get_run(&run.id)
                .expect("read run")
                .expect("run")
                .status,
            "queued",
            "a take-back that was never sent leaves the message waiting"
        );

        mock.push("cancel_queued_run", Reply::Data("{}".to_string()));
        cancel_queued_run("sess-q", &run.id)
            .await
            .expect("take the message back");
        let sent = &mock.requests_of("cancel_queued_run")[0];
        assert_eq!(
            sent.run_id, run.id,
            "the Agent cancels the run it accepted the message as"
        );
        assert_eq!(sent.session_id, "sess-q");
        let record = store::get_run(&run.id).expect("read run").expect("run");
        assert_eq!(record.status, "cancelled");
        assert_eq!(
            record.error_type.as_deref(),
            Some("queue_cancelled"),
            "a message taken back is a queue removal, not an abort"
        );
        assert_eq!(
            record.error_message.as_deref(),
            Some("Removed from the send queue.")
        );
        assert!(
            record.ended_at.is_some(),
            "a removed message is terminal locally: no agent_end is coming for it"
        );

        // The Agent refusing is the caller's answer, and the message keeps
        // waiting: nothing removed it.
        let refused = seed_run(&thread.id);
        crate::store::mark_run_queued(&refused.id);
        mock.push(
            "cancel_queued_run",
            Reply::Reject("no such queued run".into()),
        );
        let error = cancel_queued_run("sess-q", &refused.id)
            .await
            .expect_err("a refusal is a failure");
        assert_eq!(
            error.to_string(),
            "Future Agent did not cancel the queued message: no such queued run"
        );
        assert_eq!(
            store::get_run(&refused.id)
                .expect("read run")
                .expect("run")
                .status,
            "queued",
            "a message the Agent still holds is not marked removed"
        );

        mock.push(
            "cancel_queued_run",
            Reply::Status(tonic::Code::Unavailable, "gone"),
        );
        let error = cancel_queued_run("sess-q", &refused.id)
            .await
            .expect_err("a transport failure is a failure");
        assert!(
            error
                .to_string()
                .contains("Unable to cancel the queued message"),
            "the failure names the operation it could not complete, got: {error}"
        );
    }

    /// Sending a queued message now is the Agent's decision, so the local row is
    /// left exactly as it was: rewriting it here would report a start that has
    /// not happened, and the Agent's own event settles it.
    #[tokio::test]
    async fn sending_a_queued_message_now_relays_the_answer_and_leaves_the_row_waiting() {
        let home = TestHome::new("rc-release-queued");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-r"));
        let run = seed_run(&thread.id);
        crate::store::mark_run_queued(&run.id);

        let error = release_queued_run("sess-r", "")
            .await
            .expect_err("a send-now has to name the message");
        assert_eq!(
            error.to_string(),
            "Run id is required to send a queued message now."
        );
        assert!(
            mock.requests_of("release_queued_run").is_empty(),
            "no RPC is sent for an unnamed message"
        );

        mock.push("release_queued_run", Reply::Data("{}".to_string()));
        release_queued_run("sess-r", &run.id)
            .await
            .expect("send the message now");
        let sent = &mock.requests_of("release_queued_run")[0];
        assert_eq!(sent.run_id, run.id);
        assert_eq!(sent.session_id, "sess-r");
        assert_eq!(
            store::get_run(&run.id)
                .expect("read run")
                .expect("run")
                .status,
            "queued",
            "the Agent starts the run; the row follows the Agent's event, not this call"
        );

        mock.push(
            "release_queued_run",
            Reply::Reject("nothing to start".into()),
        );
        let error = release_queued_run("sess-r", &run.id)
            .await
            .expect_err("a refusal is a failure");
        assert_eq!(
            error.to_string(),
            "Future Agent did not release the queued message: nothing to start"
        );

        mock.push(
            "release_queued_run",
            Reply::Status(tonic::Code::Internal, "boom"),
        );
        let error = release_queued_run("sess-r", &run.id)
            .await
            .expect_err("a transport failure is a failure");
        assert!(
            error
                .to_string()
                .contains("Unable to send the queued message"),
            "the failure names the operation it could not complete, got: {error}"
        );
    }

    /// A correction stays in the slot it was accepted in, and the words and the
    /// answer travel in one command: rewriting only one of them would leave a
    /// row whose chip and whose text disagreed about what will be sent. An
    /// answer-only edit is legitimate (the row's text already carries
    /// `[question → answer]`); an edit of neither is not.
    #[tokio::test]
    async fn correcting_a_queued_message_carries_the_words_and_the_answer_together() {
        let _home = TestHome::new("rc-edit-queued");
        let mock = mock_agent();

        let error = edit_queued_run("sess-e", "  ", "better words")
            .await
            .expect_err("a correction has to name the message");
        assert_eq!(
            error.to_string(),
            "Run id is required to change a queued message."
        );

        let error = edit_queued_run("sess-e", "run-1", "   ")
            .await
            .expect_err("a correction that says nothing is not an edit");
        assert_eq!(
            error.to_string(),
            "A queued message needs some text; remove it instead."
        );
        assert!(
            mock.requests_of("edit_queued_run").is_empty(),
            "neither refusal reaches the Agent"
        );

        mock.push("edit_queued_run", Reply::Data("{}".to_string()));
        edit_queued_run("sess-e", "run-1", "the corrected words")
            .await
            .expect("correct the words");
        let sent = &mock.requests_of("edit_queued_run")[0];
        assert_eq!(sent.run_id, "run-1");
        assert_eq!(sent.session_id, "sess-e");
        assert_eq!(sent.message, "the corrected words");
        assert!(
            sent.choice.is_none(),
            "fixing a typo leaves the accepted answer alone"
        );

        // The answer alone: no new words, and the card it answers.
        mock.push("edit_queued_run", Reply::Data("{}".to_string()));
        edit_queued_run_with_choice(
            "sess-e",
            "run-1",
            "",
            Some(future_rpc::payloads::QueuedRunChoice {
                mode: "single".into(),
                title: "Which environment?".into(),
                options: vec![
                    future_rpc::payloads::QueuedRunChoiceOption {
                        id: "staging".into(),
                        label: "Staging".into(),
                    },
                    future_rpc::payloads::QueuedRunChoiceOption {
                        id: "prod".into(),
                        label: "Production".into(),
                    },
                ],
                selected_ids: vec!["prod".into()],
            }),
        )
        .await
        .expect("an answer-only change is a legitimate edit");
        let sent = &mock.requests_of("edit_queued_run")[1];
        assert_eq!(sent.message, "", "an answer-only edit adds no words");
        let choice = sent
            .choice
            .as_ref()
            .expect("the card answer travels with the edit");
        assert_eq!(choice.mode, "single");
        assert_eq!(choice.title, "Which environment?");
        assert_eq!(
            choice
                .options
                .iter()
                .map(|option| (option.id.as_str(), option.label.as_str()))
                .collect::<Vec<_>>(),
            vec![("staging", "Staging"), ("prod", "Production")],
            "every option the card offered still travels, in card order"
        );
        assert_eq!(
            choice.selected_ids,
            vec!["prod".to_string()],
            "the picked answers travel as picked"
        );

        mock.push("edit_queued_run", Reply::Reject("not queued".into()));
        let error = edit_queued_run("sess-e", "run-1", "words")
            .await
            .expect_err("a refusal is a failure");
        assert_eq!(
            error.to_string(),
            "Future Agent did not change the queued message: not queued"
        );

        mock.push(
            "edit_queued_run",
            Reply::Status(tonic::Code::Unavailable, "gone"),
        );
        let error = edit_queued_run("sess-e", "run-1", "words")
            .await
            .expect_err("a transport failure is a failure");
        assert!(
            error
                .to_string()
                .contains("Unable to change the queued message"),
            "the failure names the operation it could not complete, got: {error}"
        );
    }

    /// The archive dialog's "stop and archive" has no local run row to name, so
    /// the Agent resolves the live run from the session itself.
    #[tokio::test]
    async fn stopping_a_conversation_by_id_aborts_the_run_the_agent_reports() {
        let home = TestHome::new("rc-stop-thread");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-stop"));

        mock.push_data(
            "get_state",
            serde_json::json!({"activeRun": {"runId": "live-7"}}),
        );
        mock.push("abort", Reply::Data("{}".to_string()));
        stop_thread(&thread.id).await.expect("stop the thread");
        let sent = &mock.requests_of("abort")[0];
        assert_eq!(
            sent.run_id, "live-7",
            "the run the Agent reports as live is the one stopped"
        );
        assert_eq!(sent.session_id, "sess-stop");
    }

    /// The Agent's refusal can disagree with its own state: `abort` answers "is
    /// no longer active" while the probe for that same run names it as the live
    /// one. Nothing was stopped, so the refusal is what the caller gets — the
    /// probe only decides between "already ended" and "the Agent contradicted
    /// itself", and a stop that stopped nothing is never reported as success.
    #[tokio::test]
    async fn an_abort_the_agent_contradicts_itself_about_is_reported_not_shrugged_off() {
        let _home = TestHome::new("rc-abort-contradiction");
        let mock = mock_agent();
        let mut client = connect_agent().await.expect("mock client");

        mock.push(
            "abort",
            Reply::Reject("run `same` is no longer active".into()),
        );
        mock.push_run_state("same", serde_json::json!({"activeRun": {"runId": "same"}}));
        let error = abort_run_on_agent(&mut client, "abort", "session", Some("same".into()))
            .await
            .expect_err("the probe names this run as live, so nothing was stopped");
        assert_eq!(
            error.to_string(),
            "run `same` is no longer active",
            "the Agent's own sentence is reported, not a rewritten one"
        );
        assert!(
            !error.to_string().contains("is and was not aborted"),
            "the still-streaming sentence is for a DIFFERENT live run, not this one"
        );
        assert_eq!(
            mock.requests_of("abort").len(),
            1,
            "the live run is not aborted a second time from here"
        );
        assert!(
            mock.requests_of("cancel_queued_run").is_empty(),
            "the waiting queue is never the substitute for a stop"
        );
    }

    /// A cancellation that cannot be written is logged, not propagated: the
    /// caller is settling a run it already saw end, and a store failure there
    /// must not turn into a failed stream.
    #[tokio::test]
    async fn a_cancellation_that_cannot_be_written_is_logged_not_propagated() {
        let home = TestHome::new("rc-cancel-write-fails");
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-1"));
        let run = seed_run(&thread.id);

        let prev = super::super::test_support::break_home();
        mark_run_cancelled_if_active(Some(&run.id), "[RUN_CANCELLED] run was cancelled");
        super::super::test_support::restore_home(prev);

        assert_eq!(
            store::get_run(&run.id)
                .expect("read run")
                .expect("run")
                .status,
            "running",
            "a write that never reached the store leaves the row exactly as it was"
        );
    }
}
