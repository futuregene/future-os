//! Shared run, journal and tool-query operations.

use crate::{agent_bridge, store};
use std::collections::HashMap;

pub fn create_run(input: store::CreateRunInput) -> Result<store::RunRecord, crate::Error> {
    store::create_run(input)
}

pub fn list_runs(thread_id: String) -> Result<Vec<store::RunRecord>, crate::Error> {
    store::list_runs(&thread_id)
}

pub fn list_runs_in_window(
    thread_id: String,
    after: Option<i64>,
    before: Option<i64>,
) -> Result<Vec<store::RunRecord>, crate::Error> {
    store::list_runs_in_window(&thread_id, after, before)
}

/// The thread's most recent run, or None. Used for initial load and pushed
/// terminal reconciliation without decoding the thread's full run history.
pub fn get_latest_run(thread_id: String) -> Result<Option<store::RunRecord>, crate::Error> {
    store::latest_run(&thread_id)
}

/// A single run by id — direct primary-key lookup for the send pipeline's
/// settle checks (was a full per-thread list + client-side find).
pub fn get_run(run_id: String) -> Result<Option<store::RunRecord>, crate::Error> {
    store::get_run(&run_id)
}

/// Batch query: the latest run identity/status for each thread in one IPC.
/// Used by the low-frequency thread-list reconciliation path.
pub fn list_latest_run_infos(
    thread_ids: Vec<String>,
) -> Result<Vec<store::LatestRunInfo>, crate::Error> {
    store::latest_run_infos(&thread_ids)
}

/// The reader declined a choice card: clear the conversation's "waiting on your
/// choice" mark without sending the model anything.
///
/// This is the one way a card is closed without an answer. A follow-up turn
/// clears the mark by itself (its own row is the newer one), and an answer
/// clears it by being a turn — but "I read this and I am not picking anything"
/// has no message in it, so the flag is cleared here instead and every list
/// that reads this machine's conversations draws the row unmarked from then on.
///
/// The peer notification is the same one other out-of-band session writes raise
/// (`emit_remote_activity`): the local rail re-reads the run row behind it, and
/// a paired desktop or a phone learns the row moved because the catalogue's
/// revision does.
pub fn dismiss_thread_choice(thread_id: String) -> Result<bool, crate::Error> {
    let changed = store::dismiss_run_choice(&thread_id)?;
    if changed {
        crate::emit_remote_activity(&thread_id);
    }
    Ok(changed)
}

/// Update a run's status from the frontend's completion/failure paths. Guarded:
/// a run that is already terminal (e.g. a concurrent `abort_run` set `cancelled`)
/// is not clobbered. Returns the run's real current state so the caller
/// reconciles its bubble from the truth rather than the status it tried to write.
pub fn update_run_status(
    input: store::UpdateRunStatusInput,
) -> Result<store::RunRecord, crate::Error> {
    let run_id = input.run_id.clone();
    store::update_run_status_if_active(input)?;
    store::get_run(&run_id)?.ok_or_else(|| "Run could not be loaded.".to_string().into())
}

pub async fn abort_run(
    thread_id: String,
    run_id: String,
) -> Result<store::RunRecord, crate::Error> {
    agent_bridge::abort_run(thread_id, run_id).await
}

/// How long "stop, then archive" waits for the Agent's streaming snapshot to let
/// go of the conversations it just aborted.
///
/// The abort is accepted asynchronously — the Agent stops the run and only then
/// drops it from `list_streaming_sessions`. Archiving checks that snapshot, so
/// it has to be given a moment to catch up rather than refused for work the
/// reader just asked to stop.
const STOP_SETTLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const STOP_SETTLE_POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// Stop whatever is still running in each of `thread_ids`.
///
/// This is the archive dialog's "stop and archive", and the same stop the
/// conversation's own button performs: a local run row names the run to abort
/// (and aborting settles it), while a run another client started exists only as
/// an Agent session, so that path asks the Agent for the session's active run.
/// A conversation with nothing running is a no-op, which is what lets a whole
/// workspace be handed over without first narrowing it.
///
/// Best effort by design: an unreachable Agent must not strand the dialog, and
/// the archive that follows still refuses anything that is really still alive.
pub async fn stop_threads(thread_ids: Vec<String>) -> Result<(), crate::Error> {
    if thread_ids.is_empty() {
        return Ok(());
    }
    let mut pending = thread_ids;
    for thread_id in &pending {
        let local =
            store::latest_run(thread_id)?.filter(|run| !store::is_terminal_run_status(&run.status));
        let stopped = match local {
            Some(run) => agent_bridge::abort_run(thread_id.clone(), run.id)
                .await
                .map(|_| ()),
            None => agent_bridge::stop_thread(thread_id).await,
        };
        if let Err(error) = stopped {
            tracing::warn!(event = "stop_threads", thread_id, %error,
                "conversation could not be stopped; the archive that follows reports what is still running"
            );
        }
    }
    let deadline = std::time::Instant::now() + STOP_SETTLE_TIMEOUT;
    loop {
        let streaming = agent_bridge::reconcile_streaming_observers()
            .await
            .unwrap_or_default();
        pending.retain(|id| streaming.iter().any(|active| active == id));
        if pending.is_empty() || std::time::Instant::now() >= deadline {
            return Ok(());
        }
        tokio::time::sleep(STOP_SETTLE_POLL).await;
    }
}

pub async fn list_run_events(run_id: String) -> Result<Vec<store::RunEventRecord>, crate::Error> {
    agent_events(&run_id, -1).await
}

/// Incremental variant of [`list_run_events`] for pushed live-preview updates:
/// returns only events with `sequence > since_sequence`. A run's event log
/// grows monotonically, so the steady-state payload is a handful of events
/// instead of the whole log crossing IPC (and being re-parsed) every tick.
pub async fn list_run_events_since(
    run_id: String,
    since_sequence: i64,
) -> Result<Vec<store::RunEventRecord>, crate::Error> {
    if since_sequence < 0 {
        return list_run_events(run_id).await;
    }
    agent_events(&run_id, since_sequence).await
}

/// Pull canonical events from the Agent journal. `since_sequence` is passed
/// through to the native incremental query (-1 = whole run).
async fn agent_events(
    run_id: &str,
    since_sequence: i64,
) -> Result<Vec<store::RunEventRecord>, crate::Error> {
    let run = store::get_run(run_id)?.ok_or_else(|| format!("Unknown run {run_id}"))?;
    let thread = store::get_thread(&run.thread_id)?
        .ok_or_else(|| format!("Missing thread for run {run_id}"))?;
    let sid = thread
        .agent_session_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| run.thread_id.clone());
    let replay =
        agent_bridge::get_events_since_payload(sid, run_id.to_string(), since_sequence).await?;
    // The Agent answers a cursor it can no longer honour with a window that does
    // not continue from it. That fact has to reach the consumer: folding such a
    // tail into an existing projection silently skips whatever fell outside.
    let truncated = replay.truncated;
    let records: Vec<store::RunEventRecord> = replay_events(replay, since_sequence)
        .into_iter()
        .enumerate()
        .map(|(i, e)| store::RunEventRecord {
            id: if e.event_id.is_empty() {
                format!("agent_{run_id}_{i}")
            } else {
                e.event_id
            },
            run_id: run_id.to_string(),
            event_type: e.event_type,
            payload: (!e.data.is_empty()).then_some(e.data),
            sequence: e.idx,
            created_at: chrono::DateTime::parse_from_rfc3339(&e.timestamp)
                .map(|value| value.timestamp_millis())
                .unwrap_or(0),
            truncated,
        })
        .collect();
    Ok(records)
}

/// The events a replay actually carries, from whichever representation the
/// Agent answered with.
///
/// A settled run's raw event rows are retired into a projection snapshot the
/// moment the run completes (journal compaction publishes the snapshot, then
/// deletes the rows), and from then on `get_events_since` answers that run with
/// `events: []` plus the folded projection. Reading only `events` therefore
/// made every finished run look as if it had recorded nothing — the settle-time
/// re-projection of a reply rebuilt it from an empty log and dropped the
/// segment timeline it had been streaming (the reply reloaded as prose followed
/// by its tool rows, instead of the chronological slices) along with its token
/// count.
///
/// The snapshot is the same event sequence the live lane saw, coalesced: same
/// `idx` values, strictly increasing, so it feeds the projector unchanged. The
/// caller's cursor still applies — a client that already ingested part of the
/// run must not be handed it again.
fn replay_events(
    replay: future_rpc::payloads::EventsSincePayload,
    since_sequence: i64,
) -> Vec<future_rpc::payloads::ReplayEventPayload> {
    let mut events = replay.events;
    // Only a reply that carried no raw events can be a snapshot-only answer;
    // when both arrive the raw tail is the one the caller asked for.
    if events.is_empty() {
        if let Some(projection) = replay.projection {
            events = projection.events;
        }
    }
    events.retain(|event| event.idx > since_sequence);
    events
}

pub async fn list_run_events_bulk(
    run_ids: Vec<String>,
) -> Result<Vec<(String, Vec<store::RunEventRecord>)>, crate::Error> {
    let mut result = Vec::new();
    for run_id in run_ids {
        let events = list_run_events(run_id.clone()).await?;
        if !events.is_empty() {
            result.push((run_id, events));
        }
    }
    Ok(result)
}

pub async fn list_tool_calls(run_id: String) -> Result<Vec<store::ToolCallRecord>, crate::Error> {
    let session_id = tool_session(&run_id)?;
    let mut client = agent_bridge::connect_agent().await?;
    fetch_agent_tools(&mut client, &session_id, &run_id).await
}

/// Batch variant: the context panel's poll needs tool calls for every run of
/// the thread — one IPC round-trip instead of N. Every run id appears in the
/// result (with an empty vec when it has no tool activity) so the caller's
/// `Object.fromEntries` shape is unchanged.
///
/// The whole batch shares one Agent connection and one session lookup per
/// conversation: `connect_agent` re-acquires the channel and runs a readiness
/// round trip even when the channel is cached, and every run of a thread maps
/// to the same session — paying either per run made this query the most
/// expensive thing the panel polled, serially, on hundreds of runs.
///
/// The reads themselves overlap, a chunk at a time ([`TOOL_BATCH_CONCURRENCY`]):
/// each is one `list_tool_calls` round trip, and a conversation's first look at
/// this list asks for every run it has. The session lookups happen before any
/// of them start, so the store is never hit from several readings at once.
pub async fn list_tool_calls_bulk(
    run_ids: Vec<String>,
) -> Result<Vec<(String, Vec<store::ToolCallRecord>)>, crate::Error> {
    if run_ids.is_empty() {
        return Ok(Vec::new());
    }
    let client = agent_bridge::connect_agent().await?;
    let mut sessions: HashMap<String, String> = HashMap::new();
    let mut targets = Vec::with_capacity(run_ids.len());
    for run_id in run_ids {
        let session_id = tool_session_cached(&run_id, &mut sessions)?;
        targets.push((run_id, session_id));
    }

    let mut result = Vec::with_capacity(targets.len());
    for chunk in targets.chunks(TOOL_BATCH_CONCURRENCY) {
        let reads = chunk.iter().map(|(run_id, session_id)| {
            // A tonic client is a handle to the channel, not the connection
            // itself, so a clone per reading shares the one `connect_agent`
            // opened.
            let mut client = client.clone();
            let run_id = run_id.clone();
            let session_id = session_id.clone();
            async move {
                let tools = fetch_agent_tools(&mut client, &session_id, &run_id).await?;
                Ok::<_, crate::Error>((run_id, tools))
            }
        });
        for read in futures::future::join_all(reads).await {
            result.push(read?);
        }
    }
    Ok(result)
}

/// How many `list_tool_calls` a batch keeps in flight. Wide enough to overlap
/// the per-run round trips, narrow enough that one poll cannot flood the Agent
/// with a conversation's whole run history at once.
const TOOL_BATCH_CONCURRENCY: usize = 8;

fn tool_session(run_id: &str) -> Result<String, crate::Error> {
    let run = store::get_run(run_id)?.ok_or_else(|| format!("Unknown run {run_id}"))?;
    thread_agent_session(&run.thread_id)
}

/// [`tool_session`] with the per-thread answer remembered across the batch: a
/// thread's run history is hundreds of runs against one session id.
fn tool_session_cached(
    run_id: &str,
    sessions: &mut HashMap<String, String>,
) -> Result<String, crate::Error> {
    let run = store::get_run(run_id)?.ok_or_else(|| format!("Unknown run {run_id}"))?;
    if let Some(session_id) = sessions.get(&run.thread_id) {
        return Ok(session_id.clone());
    }
    let session_id = thread_agent_session(&run.thread_id)?;
    sessions.insert(run.thread_id, session_id.clone());
    Ok(session_id)
}

fn thread_agent_session(thread_id: &str) -> Result<String, crate::Error> {
    let thread = store::get_thread(thread_id)?.ok_or_else(|| "Missing thread".to_string())?;
    thread
        .agent_session_id
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "Thread has no Agent session".into())
}

/// Presentation mapping only: tool identity, arguments and result come from
/// Agent records. No Desktop event projection or journal scan is involved.
async fn fetch_agent_tools(
    client: &mut crate::agent_client::AgentClient,
    session_id: &str,
    run_id: &str,
) -> Result<Vec<store::ToolCallRecord>, crate::Error> {
    let mut tools = Vec::new();
    let mut offset = 0;
    loop {
        let page = agent_bridge::query_tools_with_client(
            client,
            session_id.to_owned(),
            run_id.to_owned(),
            None,
            offset,
        )
        .await?;
        let rows = page["tools"]
            .as_array()
            .ok_or_else(|| "Invalid tool page".to_string())?;
        for tool in rows {
            let id = tool["toolCallId"]
                .as_str()
                .ok_or_else(|| "Missing tool identity".to_string())?
                .to_owned();
            let name = tool["name"]
                .as_str()
                .ok_or_else(|| "Missing tool name".to_string())?
                .to_owned();
            tools.push(store::ToolCallRecord {
                id,
                run_id: run_id.to_owned(),
                kind: name.clone(),
                name,
                input: tool
                    .get("arguments")
                    .filter(|value| !value.is_null())
                    .map(|value| {
                        value
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| value.to_string())
                    }),
                status: tool["status"]
                    .as_str()
                    .ok_or_else(|| "Missing tool status".to_string())?
                    .to_owned(),
                started_at: tool["startedAtMs"].as_i64(),
                ended_at: tool["completedAtMs"].as_i64(),
                created_at: tool["startedAtMs"].as_i64().unwrap_or(0),
            });
        }
        if page["hasMore"].as_bool() != Some(true) {
            break;
        }
        let next = page["nextOffset"]
            .as_i64()
            .filter(|next| *next > offset)
            .ok_or_else(|| "Tool cursor did not advance".to_string())?;
        offset = next;
    }
    Ok(tools)
}

pub async fn list_tool_outputs(
    run_id: String,
    tool_call_id: String,
) -> Result<Vec<store::ToolOutputRecord>, crate::Error> {
    let session_id = tool_session(&run_id)?;
    let payload =
        agent_bridge::query_tools(session_id, run_id, Some(tool_call_id.clone()), 0).await?;
    let Some(output) = payload.get("output").filter(|value| !value.is_null()) else {
        return Ok(Vec::new());
    };
    let error = output["isError"].as_bool().unwrap_or(false);
    Ok(vec![store::ToolOutputRecord {
        id: format!("{tool_call_id}:result"),
        tool_call_id,
        kind: if error { "error" } else { "text" }.into(),
        content: Some(
            serde_json::json!({if error {"error"}else{"text"}:output["text"]}).to_string(),
        ),
        created_at: output["createdAtMs"].as_i64().unwrap_or(0),
    }])
}

#[cfg(test)]
mod tests {
    #![allow(clippy::await_holding_lock)]
    use super::*;

    use crate::auth_store::test_support::HomeGuard;
    use crate::store;

    fn seeded(label: &str) -> (HomeGuard, store::ThreadRecord) {
        let home = HomeGuard::new(label);
        crate::store::initialize_app_store().expect("init store");
        let ws = crate::store::create_workspace(store::CreateWorkspaceInput {
            name: Some("WS".into()),
            path: std::env::temp_dir()
                .join(format!("futureos-cmd-run-ws-{}", std::process::id()))
                .display()
                .to_string(),
            description: None,
            create_directory: Some(true),
        })
        .expect("create workspace");
        let thread = crate::store::create_thread(store::CreateThreadInput {
            mode: "workspace".into(),
            title: Some("Runs".into()),
            workspace_id: Some(ws.id.clone()),
            workspace_path: None,
            workspace_name: None,
            agent_session_id: Some("synthetic-session".into()),
        })
        .expect("create thread");
        (home, thread)
    }

    fn run_input(thread_id: &str, id: &str) -> store::CreateRunInput {
        store::CreateRunInput {
            id: Some(id.into()),
            thread_id: thread_id.into(),
            trigger_message_id: None,
            model_provider: None,
            model_id: None,
        }
    }

    /// Nothing to stop is a no-op, and it must not reach the Agent: the dialog
    /// calls this for a scope that turned out empty between the read and the
    /// confirm.
    #[tokio::test]
    async fn stop_threads_with_no_targets_is_a_no_op() {
        stop_threads(Vec::new()).await.expect("nothing to stop");
    }

    /// Stopping a conversation settles the run that is actually executing: the
    /// local row names it, so the abort goes to the Agent by that id rather than
    /// asking for the session's active run (which another client may have
    /// replaced between the read and the confirm).
    #[tokio::test]
    async fn stopping_a_conversation_aborts_the_run_its_row_names() {
        use crate::test_support::agent::mock_agent;

        let (_home, thread) = seeded("cmd_stop_row_names_run");
        let mock = mock_agent();
        create_run(run_input(&thread.id, "run_stop")).expect("create run");
        // A refusal is not an unavailable agent, so it is reported and the run is
        // left alone — the row must not read "cancelled" while it still produces.
        mock.reject_default("abort", "abort refused by the agent");

        stop_threads(vec![thread.id.clone()])
            .await
            .expect("a refused abort is reported, not returned to the dialog");

        let aborts = mock.requests_of("abort");
        assert_eq!(aborts.len(), 1, "{aborts:?}");
        assert_eq!(aborts[0].run_id, "run_stop");
        assert_eq!(
            aborts[0].session_id, "synthetic-session",
            "the abort is addressed to the conversation's own agent session"
        );
        let row = store::get_run("run_stop").expect("run").expect("row");
        assert_eq!(
            row.status, "running",
            "a refused abort must not settle the row locally: the run may still be producing"
        );
        assert_eq!(row.error_type, None);
    }

    /// An Agent that is simply not there is the tolerated case: the row is still
    /// settled, because a row left "running" would keep the conversation's
    /// composer blocked on work nobody is running any more.
    #[tokio::test]
    async fn an_unreachable_agent_still_settles_the_run_locally() {
        use crate::test_support::agent::{mock_agent, Reply};

        let (_home, thread) = seeded("cmd_stop_unreachable");
        let mock = mock_agent();
        create_run(run_input(&thread.id, "run_gone")).expect("create run");
        mock.push(
            "abort",
            Reply::Status(tonic::Code::Unavailable, "backend is down"),
        );

        stop_threads(vec![thread.id.clone()])
            .await
            .expect("an unreachable agent is tolerated");

        let row = store::get_run("run_gone").expect("run").expect("row");
        assert_eq!(
            row.status, "cancelled",
            "the run is settled locally when the agent cannot be reached"
        );
        assert_eq!(row.error_type.as_deref(), Some("abort_requested"));
    }

    /// A conversation with nothing of its own running exists only as an Agent
    /// session, so the stop asks the Agent for that session's live run instead of
    /// naming one — an empty run id asks the Agent to stop whatever it has,
    /// which is exactly right when this Desktop has no row to name.
    #[tokio::test]
    async fn a_conversation_with_nothing_running_asks_the_agent_for_its_active_run() {
        use crate::test_support::agent::mock_agent;

        let (_home, thread) = seeded("cmd_stop_probe");
        let mock = mock_agent();

        stop_threads(vec![thread.id.clone()])
            .await
            .expect("nothing running is a no-op");

        let probes = mock.requests_of("get_state");
        assert_eq!(probes.len(), 1, "{probes:?}");
        assert_eq!(probes[0].session_id, "synthetic-session");
        let aborts = mock.requests_of("abort");
        assert_eq!(aborts.len(), 1, "{aborts:?}");
        assert!(
            aborts[0].run_id.is_empty(),
            "no run is named when this Desktop has no row to name: {:?}",
            aborts[0].run_id
        );
        assert!(
            store::latest_run(&thread.id).expect("runs").is_none(),
            "stopping must not mint a local run row for another client's session"
        );
    }

    /// The Agent having no such session is definitive, not transient: the prompt
    /// never reached it or the session was deleted, so there is nothing to abort
    /// and no session-scoped command could succeed for that id.
    #[tokio::test]
    async fn a_session_the_agent_no_longer_has_is_not_aborted() {
        use crate::test_support::agent::{mock_agent, Reply};

        let (_home, thread) = seeded("cmd_stop_stale_session");
        let mock = mock_agent();
        mock.push_state_for_session(
            "synthetic-session",
            Reply::RejectCode(
                future_rpc::session_errors::SESSION_NOT_FOUND_CODE,
                "session not found — pass a valid session_id".to_string(),
            ),
        );

        stop_threads(vec![thread.id.clone()])
            .await
            .expect("a stale session is a no-op");

        assert!(
            mock.requests_of("abort").is_empty(),
            "an abort must not be guessed at a session the agent does not have: {:?}",
            mock.requests_of("abort")
        );
    }

    /// The window is what a pushed live preview re-reads after a gap: the bounds
    /// are inclusive on the run's own span (`after` against its end, `before`
    /// against its start), and the answer is newest first so the caller can take
    /// the head without sorting.
    #[test]
    fn a_run_window_is_inclusive_on_both_ends_and_answers_newest_first() {
        let (_home, thread) = seeded("cmd_run_window");
        let first = create_run(run_input(&thread.id, "run_first")).expect("first run");
        let second = create_run(run_input(&thread.id, "run_second")).expect("second run");

        let all = list_runs_in_window(thread.id.clone(), None, None).expect("window");
        assert_eq!(all.len(), 2, "{all:?}");
        assert_eq!(all[0].id, "run_second", "newest first");
        assert_eq!(all[1].id, "run_first");

        // A bound past every run's span keeps nothing: `after` is compared with
        // the run's end, `before` with its start.
        let after_end = list_runs_in_window(
            thread.id.clone(),
            Some(first.updated_at.max(second.updated_at) + 1),
            None,
        )
        .expect("window");
        assert!(after_end.is_empty(), "{after_end:?}");
        let before_start = list_runs_in_window(
            thread.id.clone(),
            None,
            Some(first.created_at.min(second.created_at) - 1),
        )
        .expect("window");
        assert!(before_start.is_empty(), "{before_start:?}");

        // Both bounds are inclusive: a run that starts exactly at `before` is in.
        let at_the_edge = list_runs_in_window(
            thread.id.clone(),
            None,
            Some(second.created_at.max(first.created_at)),
        )
        .expect("window");
        assert_eq!(at_the_edge.len(), 2, "{at_the_edge:?}");

        // Another conversation's runs are never in this window. A second
        // `HomeGuard` would deadlock on the process-wide home lock, so the second
        // conversation lives in the same store.
        let other = crate::store::create_thread(store::CreateThreadInput {
            mode: "chat".into(),
            title: Some("Elsewhere".into()),
            workspace_id: None,
            workspace_path: None,
            workspace_name: None,
            agent_session_id: None,
        })
        .expect("second thread");
        let elsewhere = create_run(run_input(&other.id, "run_elsewhere")).expect("run");
        assert_eq!(elsewhere.thread_id, other.id);
        let scoped = list_runs_in_window(thread.id.clone(), None, None).expect("window");
        assert_eq!(
            scoped.len(),
            2,
            "a window is scoped to its own conversation"
        );
    }

    /// The settle loop ends when the Agent stops reporting the conversation as
    /// streaming — not after a fixed wait. A conversation that is still
    /// streaming when the stop lands would otherwise let the archive that
    /// follows run against live work.
    #[tokio::test]
    async fn the_settle_loop_ends_when_the_agent_stops_reporting_the_conversation() {
        use crate::test_support::agent::mock_agent;

        let (_home, thread) = seeded("cmd_stop_settle");
        let mock = mock_agent();
        mock.push_data(
            "list_streaming_sessions",
            serde_json::json!({ "sessionIds": [] }),
        );

        let started = std::time::Instant::now();
        stop_threads(vec![thread.id.clone()])
            .await
            .expect("settles");

        assert!(
            started.elapsed() < STOP_SETTLE_TIMEOUT,
            "an idle conversation settles on the first poll, not after the budget: {:?}",
            started.elapsed()
        );
        assert_eq!(
            mock.requests_of("list_streaming_sessions").len(),
            1,
            "one poll is enough when nothing is streaming"
        );
    }

    #[test]
    fn update_run_status_returns_the_row_truth() {
        let (_home, thread) = seeded("cmd_run_status");
        create_run(run_input(&thread.id, "run_2")).expect("create run");
        let updated = update_run_status(store::UpdateRunStatusInput {
            run_id: "run_2".into(),
            status: "completed".into(),
            error_message: Some("boom".into()),
            error_type: Some("model".into()),
        })
        .expect("update status");
        assert_eq!(updated.status, "completed");
        assert_eq!(updated.error_message.as_deref(), Some("boom"));
    }

    #[test]
    fn update_run_status_errors_on_a_ghost_run() {
        let (_home, _thread) = seeded("cmd_run_ghost");
        assert!(update_run_status(store::UpdateRunStatusInput {
            run_id: "ghost".into(),
            status: "completed".into(),
            error_message: None,
            error_type: None,
        })
        .is_err());
    }

    #[tokio::test]
    async fn list_run_events_reads_the_agent_journal() {
        use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_events");
        create_run(run_input(&thread.id, "run_ev")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "get_events_since".to_string(),
                "{\"events\":[]}".to_string(),
            )]),
            ..Default::default()
        });
        let events = list_run_events("run_ev".into()).await.expect("events");
        assert!(events.is_empty());
        script_mock_agent(MockScript::default());
    }

    #[tokio::test]
    async fn list_run_events_maps_agent_journal_rows_into_records() {
        use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_events_map");
        create_run(run_input(&thread.id, "run_map")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        let data = serde_json::json!({
            "events": [
                {
                    "eventId": "e1",
                    "type": "assistant",
                    "data": "{\"x\":1}",
                    "idx": 0,
                    "timestamp": "2024-01-01T00:00:00Z"
                },
                {
                    "eventId": "",
                    "type": null,
                    "data": 123,
                    "idx": null,
                    "timestamp": "not-a-date"
                }
            ]
        })
        .to_string();
        script_mock_agent(MockScript {
            data: HashMap::from([("get_events_since".to_string(), data)]),
            ..Default::default()
        });
        let events = list_run_events("run_map".into()).await.expect("events");
        assert_eq!(events.len(), 2);
        // Full row: every field read from the journal.
        assert_eq!(events[0].id, "e1");
        assert_eq!(events[0].event_type, "assistant");
        assert_eq!(events[0].payload.as_deref(), Some("{\"x\":1}"));
        assert_eq!(events[0].sequence, 0);
        assert_eq!(events[0].created_at, 1704067200000);
        // Sparse row: every fallback fires (generated id, empty type, no
        // payload, index-derived sequence, epoch timestamp).
        assert_eq!(events[1].id, "agent_run_map_1");
        assert_eq!(events[1].event_type, "");
        assert_eq!(events[1].payload, None);
        assert_eq!(events[1].sequence, 1);
        assert_eq!(events[1].created_at, 0);
        script_mock_agent(MockScript::default());
    }

    /// The Agent's "this window does not continue from your cursor" has to reach
    /// the record: the live preview that folded a gapped tail skipped a call's
    /// completion, and its row read "running" until the turn settled.
    #[tokio::test]
    async fn list_run_events_carries_the_agents_truncation_flag() {
        use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_events_truncated");
        create_run(run_input(&thread.id, "run_truncated")).expect("create run");
        create_run(run_input(&thread.id, "run_whole")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();

        // The Agent could not honour the cursor: this window does not continue
        // from it. Losing that fact made the live preview append a gapped tail,
        // which skipped a call's completion and left its row reading "running"
        // until the turn settled.
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "get_events_since".to_string(),
                serde_json::json!({
                    "events": [{
                        "eventId": "e1",
                        "type": "tool_start",
                        "data": "{}",
                        "idx": 0,
                        "timestamp": "2024-01-01T00:00:00Z",
                    }],
                    "truncated": true,
                })
                .to_string(),
            )]),
            ..Default::default()
        });
        let truncated = list_run_events("run_truncated".into())
            .await
            .expect("events");
        assert_eq!(truncated.len(), 1);
        assert!(
            truncated[0].truncated,
            "the Agent's truncation must reach the record"
        );

        // A whole window is not truncated, so a consumer keeps folding it.
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "get_events_since".to_string(),
                serde_json::json!({
                    "events": [{
                        "eventId": "e1",
                        "type": "tool_start",
                        "data": "{}",
                        "idx": 0,
                        "timestamp": "2024-01-01T00:00:00Z",
                    }],
                })
                .to_string(),
            )]),
            ..Default::default()
        });
        let whole = list_run_events("run_whole".into()).await.expect("events");
        assert_eq!(whole.len(), 1);
        assert!(!whole[0].truncated);
        script_mock_agent(MockScript::default());
    }

    /// A finished run's raw rows are retired into a projection snapshot when the
    /// run completes, after which `get_events_since` answers with no events and
    /// only the folded projection. Reading just the event list made the run look
    /// empty, so the settle-time re-projection of the reply threw its segment
    /// timeline away — the settled reply reloaded as prose followed by its tool
    /// rows instead of the chronological slices it streamed as.
    #[tokio::test]
    async fn list_run_events_reads_a_retired_runs_projection_snapshot() {
        use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_events_snapshot");
        create_run(run_input(&thread.id, "run_snap")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([snapshot_replay()]),
            ..Default::default()
        });
        let events = list_run_events("run_snap".into()).await.expect("events");
        assert_eq!(
            events
                .iter()
                .map(|event| (event.event_type.as_str(), event.sequence))
                .collect::<Vec<_>>(),
            vec![("agent_start", 0), ("tool_start", 1), ("agent_end", 2)]
        );
        assert_eq!(
            events[1].payload.as_deref(),
            Some("{\"tool_name\":\"shell\"}")
        );
        assert_eq!(events[2].created_at, 1704067202000);
        script_mock_agent(MockScript::default());
    }

    /// The snapshot is a whole run, not a tail: a client that already ingested
    /// part of it must not be handed the prefix again.
    #[tokio::test]
    async fn list_run_events_since_trims_a_projection_snapshot_to_the_cursor() {
        use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_events_snapshot_since");
        create_run(run_input(&thread.id, "run_snap_since")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([snapshot_replay()]),
            ..Default::default()
        });
        let events = list_run_events_since("run_snap_since".into(), 1)
            .await
            .expect("events");
        assert_eq!(
            events
                .iter()
                .map(|event| (event.event_type.as_str(), event.sequence))
                .collect::<Vec<_>>(),
            vec![("agent_end", 2)]
        );
        script_mock_agent(MockScript::default());
    }

    /// The mocked `get_events_since` answer for a run whose rows were retired.
    fn snapshot_replay() -> (String, String) {
        (
            "get_events_since".to_string(),
            serde_json::json!({
                "events": [],
                "projection": {
                    "runId": "run_snap",
                    "cursor": 2,
                    "events": [
                        {
                            "eventId": "s0",
                            "type": "agent_start",
                            "data": "{}",
                            "idx": 0,
                            "timestamp": "2024-01-01T00:00:00Z",
                        },
                        {
                            "eventId": "s1",
                            "type": "tool_start",
                            "data": "{\"tool_name\":\"shell\"}",
                            "idx": 1,
                            "timestamp": "2024-01-01T00:00:01Z",
                        },
                        {
                            "eventId": "s2",
                            "type": "agent_end",
                            "data": "{}",
                            "idx": 2,
                            "timestamp": "2024-01-01T00:00:02Z",
                        },
                    ],
                },
            })
            .to_string(),
        )
    }

    #[tokio::test]
    async fn list_run_events_reports_agent_unavailable() {
        use crate::test_support::command_agent::{mock_agent_lock, with_broken_endpoint};

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_events_down");
        create_run(run_input(&thread.id, "run_down")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        let events = with_broken_endpoint(|| list_run_events("run_down".into()))
            .await
            .expect_err("Agent failure must propagate");
        assert!(!events.to_string().is_empty());
    }

    #[tokio::test]
    async fn list_run_events_since_negative_delegates() {
        use crate::test_support::command_agent::{mock_agent_lock, with_broken_endpoint};

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_events_since");
        create_run(run_input(&thread.id, "run_since")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        let events = with_broken_endpoint(|| list_run_events_since("run_since".into(), -1))
            .await
            .expect_err("Agent failure must propagate");
        assert!(!events.to_string().is_empty());
    }

    #[tokio::test]
    async fn list_run_events_since_reads_the_agent_when_up() {
        use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_events_since_up");
        create_run(run_input(&thread.id, "run_since_up")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "get_events_since".to_string(),
                "{\"events\":[]}".to_string(),
            )]),
            ..Default::default()
        });
        let events = list_run_events_since("run_since_up".into(), 0)
            .await
            .expect("events");
        assert!(events.is_empty());
        script_mock_agent(MockScript::default());
    }

    #[tokio::test]
    async fn list_run_events_since_propagates_rejection() {
        use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_events_since_reject");
        create_run(run_input(&thread.id, "run_since_rej")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        script_mock_agent(MockScript {
            errors: HashMap::from([("get_events_since".to_string(), "unknown run".to_string())]),
            ..Default::default()
        });
        let events = list_run_events_since("run_since_rej".into(), 0)
            .await
            .expect_err("Agent failure must propagate");
        assert!(!events.to_string().is_empty());
        script_mock_agent(MockScript::default());
    }

    #[tokio::test]
    async fn list_run_events_since_incremental_reports_unavailable() {
        use crate::test_support::command_agent::{mock_agent_lock, with_broken_endpoint};

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_events_since_inc");
        create_run(run_input(&thread.id, "run_since_inc")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        let events = with_broken_endpoint(|| list_run_events_since("run_since_inc".into(), 3))
            .await
            .expect_err("Agent failure must propagate");
        assert!(!events.to_string().is_empty());
    }

    #[tokio::test]
    async fn agent_events_treats_a_non_array_events_field_as_empty() {
        use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_events_noarray");
        create_run(run_input(&thread.id, "run_noarray")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "get_events_since".to_string(),
                "{\"events\":\"not-an-array\"}".to_string(),
            )]),
            ..Default::default()
        });
        let events = list_run_events("run_noarray".into()).await.expect("events");
        assert!(events.is_empty());
        script_mock_agent(MockScript::default());
    }

    #[tokio::test]
    async fn list_run_events_bulk_keeps_non_empty_runs() {
        use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_events_bulk_full");
        create_run(run_input(&thread.id, "run_bulk_full")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "get_events_since".to_string(),
                "{\"events\":[{\"eventId\":\"e1\",\"type\":\"assistant\",\"data\":\"{}\",\"idx\":0,\"timestamp\":\"2024-01-01T00:00:00Z\"}]}".to_string(),
            )]),
            ..Default::default()
        });
        let bulk = list_run_events_bulk(vec!["run_bulk_full".into()])
            .await
            .expect("bulk");
        assert_eq!(bulk.len(), 1);
        assert_eq!(bulk[0].1.len(), 1);
        script_mock_agent(MockScript::default());
    }

    #[tokio::test]
    async fn tool_events_since_reads_the_agent_when_up() {
        use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_tools_up");
        create_run(run_input(&thread.id, "run_tools_up")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "list_tool_calls".to_string(),
                "{\"tools\":[],\"hasMore\":false,\"nextOffset\":0}".to_string(),
            )]),
            ..Default::default()
        });
        let calls = list_tool_calls("run_tools_up".into())
            .await
            .expect("tool calls");
        assert!(calls.is_empty());
        script_mock_agent(MockScript::default());
    }

    /// Every field of a tool row is mapped onto the record the panel renders,
    /// including the two argument shapes (an object is re-serialized, a string
    /// is passed through) and rows with no end timestamp.
    #[tokio::test]
    async fn tool_rows_are_mapped_onto_records() {
        use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_tools_map");
        create_run(run_input(&thread.id, "run_tools_map")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "list_tool_calls".to_string(),
                serde_json::json!({
                    "tools": [
                        {
                            "toolCallId": "tc-1",
                            "name": "Read",
                            "arguments": { "path": "a.rs" },
                            "status": "completed",
                            "startedAtMs": 10,
                            "completedAtMs": 20
                        },
                        {
                            "toolCallId": "tc-2",
                            "name": "Bash",
                            "arguments": "ls",
                            "status": "failed"
                        },
                        {
                            "toolCallId": "tc-3",
                            "name": "Null",
                            "arguments": null,
                            "status": "running"
                        }
                    ],
                    "hasMore": false,
                    "nextOffset": 0
                })
                .to_string(),
            )]),
            ..Default::default()
        });
        let tools = list_tool_calls("run_tools_map".into())
            .await
            .expect("tool calls");
        assert_eq!(tools.len(), 3);
        assert_eq!(tools[0].id, "tc-1");
        assert_eq!(tools[0].run_id, "run_tools_map");
        assert_eq!(tools[0].kind, "Read");
        assert_eq!(tools[0].name, "Read");
        assert_eq!(tools[0].input.as_deref(), Some("{\"path\":\"a.rs\"}"));
        assert_eq!(tools[0].status, "completed");
        assert_eq!(tools[0].started_at, Some(10));
        assert_eq!(tools[0].ended_at, Some(20));
        assert_eq!(tools[0].created_at, 10);
        // A string argument is passed through untouched...
        assert_eq!(tools[1].input.as_deref(), Some("ls"));
        assert_eq!(tools[1].ended_at, None);
        assert_eq!(tools[1].created_at, 0);
        // ...and a null argument becomes "no input" rather than the text "null".
        assert_eq!(tools[2].input, None);
        script_mock_agent(MockScript::default());
    }

    /// A page that claims more tools without moving the cursor is refused: the
    /// loop would otherwise re-request the same page forever.
    #[tokio::test]
    async fn a_tool_page_that_does_not_advance_the_cursor_is_refused() {
        use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_tools_stuck");
        create_run(run_input(&thread.id, "run_tools_stuck")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "list_tool_calls".to_string(),
                "{\"tools\":[],\"hasMore\":true,\"nextOffset\":0}".to_string(),
            )]),
            ..Default::default()
        });
        let error = list_tool_calls("run_tools_stuck".into())
            .await
            .expect_err("a stuck cursor must fail rather than loop");
        assert!(error.to_string().contains("did not advance"), "{error}");
        script_mock_agent(MockScript::default());
    }

    /// A page that *does* advance the cursor is followed, and the loop's second
    /// round trip is what detects a peer that then stops advancing.
    ///
    /// The sibling test above sends `nextOffset: 0`, so it fails on the very
    /// first page and never exercises the advance. Here the first page advances
    /// (`nextOffset: 1`) and the mock — which answers every call with the same
    /// scripted payload — then reports the same cursor again, so the failure can
    /// only come from the *second* iteration. That the rows collected from the
    /// first page survive into the error path is what proves the loop ran rather
    /// than the command rejecting the payload up front.
    #[tokio::test]
    async fn an_advancing_tool_page_is_followed_and_a_repeat_is_refused() {
        use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_tools_advance");
        create_run(run_input(&thread.id, "run_tools_advance")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "list_tool_calls".to_string(),
                "{\"tools\":[{\"toolCallId\":\"tc-adv\",\"name\":\"read\",\"status\":\"ok\"}],\
                  \"hasMore\":true,\"nextOffset\":1}"
                    .to_string(),
            )]),
            ..Default::default()
        });
        let error = list_tool_calls("run_tools_advance".into())
            .await
            .expect_err("a cursor that stops advancing must be refused");
        assert!(
            error.to_string().contains("did not advance"),
            "the second page repeats the first page's cursor, so the refusal is \
             the cursor's: {error}"
        );

        // The advancing page is also usable on its own: request a page the
        // agent reports as final and the rows come back mapped.
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "list_tool_calls".to_string(),
                "{\"tools\":[{\"toolCallId\":\"tc-adv\",\"name\":\"read\",\"status\":\"ok\"}],\
                  \"hasMore\":false}"
                    .to_string(),
            )]),
            ..Default::default()
        });
        let tools = list_tool_calls("run_tools_advance".into())
            .await
            .expect("a final page is returned as-is");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].id, "tc-adv");
        assert_eq!(tools[0].name, "read");
        script_mock_agent(MockScript::default());
    }

    /// A row the agent sends without an identity or a name is reported as an
    /// invalid page instead of being silently dropped.
    #[tokio::test]
    async fn an_incomplete_tool_row_is_reported() {
        use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_tools_incomplete");
        create_run(run_input(&thread.id, "run_tools_incomplete")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        for (page, needle) in [
            (
                "{\"tools\":[{\"name\":\"Read\",\"status\":\"running\"}],\"hasMore\":false}",
                "tool identity",
            ),
            (
                "{\"tools\":[{\"toolCallId\":\"tc\",\"status\":\"running\"}],\"hasMore\":false}",
                "tool name",
            ),
            (
                "{\"tools\":[{\"toolCallId\":\"tc\",\"name\":\"Read\"}],\"hasMore\":false}",
                "tool status",
            ),
            (
                "{\"tools\":\"nope\",\"hasMore\":false}",
                "Invalid tool page",
            ),
        ] {
            script_mock_agent(MockScript {
                data: HashMap::from([("list_tool_calls".to_string(), page.to_string())]),
                ..Default::default()
            });
            let error = list_tool_calls("run_tools_incomplete".into())
                .await
                .expect_err("an incomplete row must be reported");
            assert!(
                error.to_string().contains(needle),
                "expected {needle:?} in {error}"
            );
        }
        script_mock_agent(MockScript::default());
    }

    /// Tool *output* is fetched through the same agent call and mapped onto the
    /// record the transcript renders — including the error shape and the case
    /// where the agent has no output for the call at all.
    #[tokio::test]
    async fn tool_outputs_are_mapped_including_the_error_shape() {
        use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_tool_outputs");
        create_run(run_input(&thread.id, "run_tool_out")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();

        // A single tool call is read through `get_tool_output`; `list_tool_calls`
        // is the *bulk* command (`agent_bridge::queries::query_tools` picks by
        // whether a `tool_call_id` is present). Scripting the wrong one made the
        // mock answer with an empty payload, so the mapping under test never ran.
        let script = |payload: &str| {
            script_mock_agent(MockScript {
                data: HashMap::from([("get_tool_output".to_string(), payload.to_string())]),
                ..Default::default()
            });
        };

        script("{\"tools\":[],\"output\":{\"isError\":false,\"text\":\"done\",\"createdAtMs\":7}}");
        let outputs = list_tool_outputs("run_tool_out".into(), "tc-1".into())
            .await
            .expect("outputs");
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0].id, "tc-1:result");
        assert_eq!(outputs[0].tool_call_id, "tc-1");
        assert_eq!(outputs[0].kind, "text");
        assert_eq!(outputs[0].created_at, 7);
        assert!(outputs[0]
            .content
            .as_deref()
            .expect("content")
            .contains("\"text\":\"done\""));

        // The error shape is tagged so the UI can render it as a failure.
        script("{\"tools\":[],\"output\":{\"isError\":true,\"text\":\"boom\"}}");
        let outputs = list_tool_outputs("run_tool_out".into(), "tc-2".into())
            .await
            .expect("outputs");
        assert_eq!(outputs[0].kind, "error");
        assert_eq!(outputs[0].created_at, 0, "a missing timestamp is epoch");
        assert!(outputs[0]
            .content
            .as_deref()
            .expect("content")
            .contains("\"error\""));

        // No output at all is an empty list, not a fabricated row.
        script("{\"tools\":[]}");
        assert!(list_tool_outputs("run_tool_out".into(), "tc-3".into())
            .await
            .expect("outputs")
            .is_empty());
        script_mock_agent(MockScript::default());
    }

    /// The bulk tool reader keeps one entry per requested run — the panel's
    /// `Object.fromEntries` shape — and returns the tools the agent reported.
    #[tokio::test]
    async fn tool_bulk_readers_return_one_entry_per_run() {
        use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_tools_bulk");
        create_run(run_input(&thread.id, "run_bulk_a")).expect("create run");
        create_run(run_input(&thread.id, "run_bulk_b")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "list_tool_calls".to_string(),
                "{\"tools\":[{\"toolCallId\":\"tc-1\",\"name\":\"Read\",\"status\":\"completed\",\"startedAtMs\":3}],\"hasMore\":false,\"nextOffset\":0}".to_string(),
            )]),
            ..Default::default()
        });
        let bulk = list_tool_calls_bulk(vec!["run_bulk_a".into(), "run_bulk_b".into()])
            .await
            .expect("bulk tools");
        assert_eq!(bulk.len(), 2, "every requested run appears");
        assert_eq!(bulk[0].0, "run_bulk_a");
        assert_eq!(bulk[0].1.len(), 1);
        assert_eq!(bulk[0].1[0].run_id, "run_bulk_a");
        assert_eq!(bulk[1].1.len(), 1);
        script_mock_agent(MockScript::default());
    }

    /// The batch reads its runs a chunk at a time, so the order the caller
    /// asked in has to survive the overlap — and each run's rows must still be
    /// its own. One chunk plus a short one, so both arms are walked.
    #[tokio::test]
    async fn tool_bulk_preserves_order_and_ownership_across_chunks() {
        use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_tools_bulk_chunks");
        let ids: Vec<String> = (0..TOOL_BATCH_CONCURRENCY + 3)
            .map(|index| format!("run_chunk_{index}"))
            .collect();
        for id in &ids {
            create_run(run_input(&thread.id, id)).expect("create run");
        }
        crate::test_support::command_agent::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "list_tool_calls".to_string(),
                "{\"tools\":[{\"toolCallId\":\"tc-1\",\"name\":\"Read\",\"status\":\"completed\",\"startedAtMs\":3}],\"hasMore\":false,\"nextOffset\":0}".to_string(),
            )]),
            ..Default::default()
        });

        let bulk = list_tool_calls_bulk(ids.clone()).await.expect("bulk tools");
        assert_eq!(
            bulk.iter()
                .map(|(run_id, _)| run_id.clone())
                .collect::<Vec<_>>(),
            ids,
            "the caller's order is what comes back"
        );
        for (run_id, tools) in &bulk {
            assert_eq!(tools.len(), 1);
            assert_eq!(&tools[0].run_id, run_id, "a run's rows belong to it");
        }
        script_mock_agent(MockScript::default());
    }

    /// The Runs view asks for the runs on screen; a conversation with none must
    /// not pay a connection for the empty batch.
    #[tokio::test]
    async fn tool_bulk_of_nothing_never_reaches_the_agent() {
        use crate::test_support::command_agent::{mock_agent_lock, with_broken_endpoint};

        let _lock = mock_agent_lock();
        let bulk = with_broken_endpoint(|| list_tool_calls_bulk(Vec::new()))
            .await
            .expect("nothing to read");
        assert!(bulk.is_empty());
    }

    /// The batch remembers each thread's session so it asks the store once per
    /// conversation — never once for the whole batch: a run whose thread has no
    /// Agent session must still fail the read, even when an earlier run of the
    /// batch resolved one.
    #[tokio::test]
    async fn tool_bulk_keys_the_session_cache_by_thread() {
        use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, with_session) = seeded("cmd_tools_bulk_sessions");
        create_run(run_input(&with_session.id, "run_with_session")).expect("create run");
        let without_session = crate::store::create_thread(store::CreateThreadInput {
            mode: "chat".into(),
            title: Some("No session".into()),
            workspace_id: None,
            workspace_path: None,
            workspace_name: None,
            agent_session_id: None,
        })
        .expect("create thread");
        create_run(run_input(&without_session.id, "run_without_session")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "list_tool_calls".to_string(),
                "{\"tools\":[],\"hasMore\":false,\"nextOffset\":0}".to_string(),
            )]),
            ..Default::default()
        });

        let error = list_tool_calls_bulk(vec![
            "run_with_session".into(),
            "run_without_session".into(),
        ])
        .await
        .expect_err("a thread without a session cannot answer");
        assert!(
            error.to_string().contains("no Agent session"),
            "unexpected error: {error}"
        );
        script_mock_agent(MockScript::default());
    }

    #[tokio::test]
    async fn list_run_events_bulk_skips_empty_runs() {
        use crate::test_support::command_agent::{mock_agent_lock, with_broken_endpoint};

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_events_bulk");
        create_run(run_input(&thread.id, "run_bulk")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        let bulk =
            with_broken_endpoint(|| list_run_events_bulk(vec!["run_bulk".into(), "ghost".into()]))
                .await
                .expect_err("Agent failure must propagate");
        assert!(!bulk.to_string().is_empty());
    }

    #[tokio::test]
    async fn tool_readers_report_agent_unavailable() {
        use crate::test_support::command_agent::{mock_agent_lock, with_broken_endpoint};

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_tools_down");
        create_run(run_input(&thread.id, "run_tools")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();

        assert!(with_broken_endpoint(|| list_tool_calls("run_tools".into()))
            .await
            .is_err());
        assert!(
            with_broken_endpoint(|| list_tool_calls_bulk(vec!["run_tools".into()]))
                .await
                .is_err()
        );
        assert!(
            with_broken_endpoint(|| list_tool_outputs("run_tools".into(), "tool_1".into()))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn list_tool_calls_errors_on_an_unknown_run() {
        use crate::test_support::command_agent::{mock_agent_lock, with_broken_endpoint};

        let _lock = mock_agent_lock();
        let _home = crate::auth_store::test_support::HomeGuard::new("cmd_tools_ghost");
        crate::store::initialize_app_store().expect("init store");
        crate::test_support::command_agent::ensure_mock_agent();
        let result = with_broken_endpoint(|| list_tool_calls("ghost".into())).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn abort_run_cancels_locally_when_the_agent_is_down() {
        use crate::test_support::command_agent::{mock_agent_lock, with_broken_endpoint};

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_abort");
        create_run(run_input(&thread.id, "run_abort")).expect("create run");
        crate::test_support::command_agent::ensure_mock_agent();
        let aborted = with_broken_endpoint(|| abort_run(thread.id.clone(), "run_abort".into()))
            .await
            .expect("abort");
        assert_eq!(aborted.status, "cancelled");
    }

    #[tokio::test]
    async fn abort_run_errors_for_a_missing_thread() {
        use crate::test_support::command_agent::{mock_agent_lock, with_broken_endpoint};

        let _lock = mock_agent_lock();
        let _home = crate::auth_store::test_support::HomeGuard::new("cmd_abort_ghost");
        crate::store::initialize_app_store().expect("init store");
        crate::test_support::command_agent::ensure_mock_agent();
        assert!(
            with_broken_endpoint(|| abort_run("ghost".into(), "run".into()))
                .await
                .is_err()
        );
    }

    /// The four read delegations a window makes when it opens a conversation and
    /// when it reconciles the thread list. They are the only way the GUI reaches
    /// these store queries, so the *shapes* matter: a thread with no run answers
    /// `Ok(None)` (not an error, or the window would show a failure on every
    /// fresh conversation), and the batch form answers one row per thread that
    /// has a run and skips the ones that do not.
    #[test]
    fn the_run_reads_answer_the_threads_they_are_given() {
        let (_home, thread) = seeded("cmd_run_reads");
        assert!(
            get_latest_run(thread.id.clone())
                .expect("latest on a fresh thread")
                .is_none(),
            "a thread nobody has prompted has no run"
        );
        assert!(list_runs(thread.id.clone()).expect("list").is_empty());
        assert!(
            list_latest_run_infos(vec![])
                .expect("empty batch")
                .is_empty(),
            "an empty batch asks the store nothing"
        );
        assert!(get_run("run_absent".into()).expect("absent run").is_none());

        create_run(run_input(&thread.id, "run_reads")).expect("create run");
        let runs = list_runs(thread.id.clone()).expect("list");
        assert_eq!(runs.len(), 1, "{runs:?}");
        assert_eq!(runs[0].id, "run_reads");
        let latest = get_latest_run(thread.id.clone())
            .expect("latest")
            .expect("a run exists");
        assert_eq!(latest.id, "run_reads");
        assert_eq!(
            get_run("run_reads".into())
                .expect("by id")
                .expect("the run exists")
                .thread_id,
            thread.id
        );

        let _other = crate::store::create_thread(store::CreateThreadInput {
            mode: "chat".into(),
            title: Some("No runs".into()),
            workspace_id: None,
            workspace_path: None,
            workspace_name: None,
            agent_session_id: None,
        })
        .expect("create thread");
        let infos =
            list_latest_run_infos(vec![thread.id.clone(), "thread_absent".into()]).expect("batch");
        assert_eq!(infos.len(), 1, "{infos:?}");
        assert_eq!(infos[0].run_id, "run_reads");
        assert_eq!(infos[0].status, "running", "a fresh run is running");
        assert_eq!(infos[0].thread_id, thread.id);
    }
}
