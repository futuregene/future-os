//! Tauri IPC adapter for shared application operations.
use crate::store;
#[tauri::command]
pub async fn create_run(input: store::CreateRunInput) -> Result<store::RunRecord, crate::AppError> {
    let started = std::time::Instant::now();
    let result = future_host::runtime::run_blocking(move || {
        future_host::application::runs::create_run(input)
    })
    .await?;
    tracing::debug!(
        event = "desktop_storage_completed",
        operation = "create_run",
        elapsed_ms = started.elapsed().as_millis() as u64,
        success = result.is_ok()
    );
    result
}

#[tauri::command]
pub async fn list_runs(
    thread_id: String,
    after: Option<i64>,
    before: Option<i64>,
) -> Result<Vec<store::RunRecord>, crate::AppError> {
    future_host::runtime::run_blocking(move || {
        future_host::application::runs::list_runs_in_window(thread_id, after, before)
    })
    .await?
}

#[tauri::command]
pub fn get_latest_run(thread_id: String) -> Result<Option<store::RunRecord>, crate::AppError> {
    future_host::application::runs::get_latest_run(thread_id)
}

#[tauri::command]
pub fn get_run(run_id: String) -> Result<Option<store::RunRecord>, crate::AppError> {
    future_host::application::runs::get_run(run_id)
}

#[tauri::command]
pub fn list_latest_run_infos(
    thread_ids: Vec<String>,
) -> Result<Vec<store::LatestRunInfo>, crate::AppError> {
    future_host::application::runs::list_latest_run_infos(thread_ids)
}

/// Clear a conversation's "waiting on your choice" mark without sending
/// anything to the model (`docs/design/choice-cards.zh-CN.md` §5.9.4).
#[tauri::command]
pub fn dismiss_thread_choice(thread_id: String) -> Result<bool, crate::AppError> {
    future_host::application::runs::dismiss_thread_choice(thread_id)
}

#[tauri::command]
pub fn update_run_status(
    input: store::UpdateRunStatusInput,
) -> Result<store::RunRecord, crate::AppError> {
    future_host::application::runs::update_run_status(input)
}

#[tauri::command]
pub async fn abort_run(
    thread_id: String,
    run_id: String,
) -> Result<store::RunRecord, crate::AppError> {
    future_host::application::runs::abort_run(thread_id, run_id).await
}

/// Stop what is still running in these conversations, for "stop and archive".
///
/// The archive dialog asks before it shelves anything; once the reader chooses
/// to stop, this is the stop the conversation's own button performs, applied to
/// every running member of the scope the reader named.
#[tauri::command]
pub async fn stop_threads(thread_ids: Vec<String>) -> Result<(), crate::AppError> {
    future_host::application::runs::stop_threads(thread_ids).await
}

/// What this conversation has in flight and waiting, from the Agent's queue.
#[tauri::command]
pub async fn session_queue(thread_id: String) -> Result<serde_json::Value, crate::AppError> {
    future_host::application::queue::session_queue(&thread_id).await
}

/// Take one held message back out of the queue before it leaves.
///
/// The conversation travels with the run id because the queue is the Agent's:
/// a row can be there without this app ever having recorded a run for it (a goal
/// note, a CLI prompt), and the conversation the panel is showing is then the
/// only thing that can address it.
#[tauri::command]
pub async fn cancel_queued_run(thread_id: String, run_id: String) -> Result<(), crate::AppError> {
    future_host::application::queue::cancel_queued_run(&thread_id, &run_id).await
}

/// Send one held message now, because the reader asked for it.
#[tauri::command]
pub async fn release_queued_run(thread_id: String, run_id: String) -> Result<(), crate::AppError> {
    future_host::application::queue::release_queued_run(&thread_id, &run_id).await
}

/// Correct one waiting message's words, in the place it already holds.
///
/// The panel's pencil. Not a cancel and a re-send: the queue is ordered, and a
/// re-send would put the corrected message behind everything the reader wrote
/// after it.
#[tauri::command]
pub async fn edit_queued_run(
    thread_id: String,
    run_id: String,
    message: String,
    choice: Option<future_rpc::payloads::QueuedRunChoice>,
) -> Result<(), crate::AppError> {
    future_host::application::queue::edit_queued_run_with_choice(
        &thread_id, &run_id, &message, choice,
    )
    .await
}

#[tauri::command]
pub async fn list_run_events(
    run_id: String,
) -> Result<Vec<store::RunEventRecord>, crate::AppError> {
    future_host::application::runs::list_run_events(run_id).await
}

#[tauri::command]
pub async fn list_run_events_since(
    run_id: String,
    since_sequence: i64,
) -> Result<Vec<store::RunEventRecord>, crate::AppError> {
    future_host::application::runs::list_run_events_since(run_id, since_sequence).await
}

#[tauri::command]
pub async fn list_run_events_bulk(
    run_ids: Vec<String>,
) -> Result<Vec<(String, Vec<store::RunEventRecord>)>, crate::AppError> {
    future_host::application::runs::list_run_events_bulk(run_ids).await
}

#[tauri::command]
pub async fn list_tool_calls(
    run_id: String,
) -> Result<Vec<store::ToolCallRecord>, crate::AppError> {
    future_host::application::runs::list_tool_calls(run_id).await
}

#[tauri::command]
pub async fn list_tool_calls_bulk(
    run_ids: Vec<String>,
) -> Result<Vec<(String, Vec<store::ToolCallRecord>)>, crate::AppError> {
    future_host::application::runs::list_tool_calls_bulk(run_ids).await
}

#[tauri::command]
pub async fn list_tool_outputs(
    run_id: String,
    tool_call_id: String,
) -> Result<Vec<store::ToolOutputRecord>, crate::AppError> {
    future_host::application::runs::list_tool_outputs(run_id, tool_call_id).await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::await_holding_lock)]
    use super::*;

    use crate::auth_store::test_support::HomeGuard;
    use crate::store;

    /// The storage timing event (`desktop_storage_completed`) is a `debug!`,
    /// and its field values are only *evaluated* when a subscriber has that
    /// level enabled; the one the app installs process-wide is at `info!`. A
    /// thread-local default at DEBUG executes them for the calls below.
    fn debug_events() -> tracing::subscriber::DefaultGuard {
        tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::DEBUG)
                .with_writer(std::io::sink)
                .finish(),
        )
    }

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

    #[test]
    fn async_command_wrappers_reject_malformed_bodies() {
        crate::commands::ipc_harness::assert_all_reject_bad_body(
            tauri::generate_handler![
                abort_run,
                list_run_events,
                list_run_events_since,
                list_run_events_bulk,
                list_tool_calls,
                list_tool_calls_bulk,
                list_tool_outputs
            ],
            &[
                "abort_run",
                "list_run_events",
                "list_run_events_since",
                "list_run_events_bulk",
                "list_tool_calls",
                "list_tool_calls_bulk",
                "list_tool_outputs",
            ],
        );
        // Multi-argument commands fail their *first* missing key with the
        // empty body above, whose error arm is attributed to the signature
        // line. Fail the *last* argument instead to hit the error arm on the
        // `#[tauri::command]` attribute line.
        crate::commands::ipc_harness::assert_all_reject_bodies(
            tauri::generate_handler![
                abort_run,
                list_run_events_since,
                list_tool_outputs,
                list_runs,
                cancel_queued_run,
                release_queued_run,
                edit_queued_run
            ],
            &[
                ("abort_run", serde_json::json!({ "threadId": "x" })),
                ("list_run_events_since", serde_json::json!({ "runId": "x" })),
                ("list_tool_outputs", serde_json::json!({ "runId": "x" })),
                // Both window bounds are `Option`s, so a *missing* key is a
                // legitimate `None` and the body would be valid; the last one
                // is given a wrong type instead.
                (
                    "list_runs",
                    serde_json::json!({ "threadId": "x", "after": null, "before": "x" }),
                ),
                ("cancel_queued_run", serde_json::json!({ "threadId": "x" })),
                ("release_queued_run", serde_json::json!({ "threadId": "x" })),
                // `choice` is an `Option` too: wrong-typed, not missing.
                (
                    "edit_queued_run",
                    serde_json::json!({
                        "threadId": "x",
                        "runId": "r",
                        "message": "m",
                        "choice": 5,
                    }),
                ),
            ],
        );
        // The single-argument commands the queue/stop cases reach: the same
        // empty body fails their one argument.
        crate::commands::ipc_harness::assert_all_reject_bad_body(
            tauri::generate_handler![create_run, stop_threads, session_queue],
            &["create_run", "stop_threads", "session_queue"],
        );
    }

    #[tokio::test]
    async fn a_busy_run_insert_keeps_the_ipc_runtime_responsive() {
        let (_home, thread) = seeded("cmd-runs-busy");
        let conn = crate::store::test_support::open_schema_connection();
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        let creation = create_run(run_input(&thread.id, "run-busy"));
        tokio::pin!(creation);
        let pending =
            tokio::time::timeout(std::time::Duration::from_millis(25), &mut creation).await;
        conn.execute_batch("ROLLBACK").unwrap();
        assert!(
            pending.is_err(),
            "the timer must run while SQLite is waiting for its writer"
        );
        assert_eq!(creation.await.unwrap().id, "run-busy");
    }

    #[tokio::test]
    async fn run_read_wrappers_round_trip() {
        let (_home, thread) = seeded("cmd_runs");
        let _debug = debug_events();
        let created = create_run(run_input(&thread.id, "run_1"))
            .await
            .expect("create run");
        assert_eq!(created.id, "run_1");

        assert_eq!(
            list_runs(thread.id.clone(), None, None)
                .await
                .expect("list")
                .len(),
            1
        );
        assert_eq!(
            get_latest_run(thread.id.clone())
                .expect("latest")
                .map(|r| r.id),
            Some("run_1".into())
        );
        assert_eq!(
            get_run("run_1".into()).expect("get").map(|r| r.id),
            Some("run_1".into())
        );
        assert!(get_run("ghost".into()).expect("get ghost").is_none());

        let infos =
            list_latest_run_infos(vec![thread.id.clone(), "ghost".into()]).expect("latest infos");
        assert_eq!(infos.len(), 1);
    }

    /// The agent-backed run commands the transcript polls. Each result carries
    /// the id the wrapper passed (the journal rows are labelled with the run
    /// they were asked for, the tool output with the tool call it was asked
    /// for), so a dropped argument shows up as a different id, and the cursor
    /// command's two arms are decided by the number it forwarded.
    #[tokio::test]
    async fn the_agent_backed_run_commands_forward_their_arguments() {
        use crate::commands::agent_mock::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_runs_agent");
        create_run(run_input(&thread.id, "run_wave"))
            .await
            .expect("create run");
        crate::commands::agent_mock::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([
                (
                    "get_events_since".into(),
                    serde_json::json!({
                        "events": [{
                            "eventId": "e1",
                            "type": "assistant",
                            "data": "{}",
                            "idx": 0,
                            "timestamp": "2024-01-01T00:00:00Z",
                        }],
                    })
                    .to_string(),
                ),
                (
                    "list_tool_calls".into(),
                    serde_json::json!({
                        "tools": [{
                            "toolCallId": "tc-1",
                            "name": "Read",
                            "status": "completed",
                            "startedAtMs": 3,
                        }],
                        "hasMore": false,
                    })
                    .to_string(),
                ),
                (
                    "get_tool_output".into(),
                    serde_json::json!({
                        "tools": [],
                        "output": { "isError": false, "text": "done", "createdAtMs": 7 },
                    })
                    .to_string(),
                ),
            ]),
            ..Default::default()
        });

        let events = list_run_events("run_wave".into()).await.expect("events");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].id, "e1");
        assert_eq!(
            events[0].run_id, "run_wave",
            "the row is labelled with the run the caller asked for"
        );

        let at_cursor = list_run_events_since("run_wave".into(), 0)
            .await
            .expect("since");
        assert!(
            at_cursor.is_empty(),
            "the cursor is forwarded: an event at the cursor is not repeated"
        );
        let whole = list_run_events_since("run_wave".into(), -1)
            .await
            .expect("negative cursor");
        assert_eq!(whole.len(), 1, "a negative cursor asks for the whole run");

        let bulk = list_run_events_bulk(vec!["run_wave".into()])
            .await
            .expect("bulk events");
        assert_eq!(bulk.len(), 1);
        assert_eq!(bulk[0].0, "run_wave");
        assert_eq!(bulk[0].1[0].run_id, "run_wave");

        let tools = list_tool_calls("run_wave".into()).await.expect("tools");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].id, "tc-1");
        assert_eq!(tools[0].run_id, "run_wave");

        let tools_bulk = list_tool_calls_bulk(vec!["run_wave".into()])
            .await
            .expect("bulk tools");
        assert_eq!(tools_bulk.len(), 1);
        assert_eq!(tools_bulk[0].0, "run_wave");

        let outputs = list_tool_outputs("run_wave".into(), "tc-1".into())
            .await
            .expect("tool outputs");
        assert_eq!(outputs.len(), 1);
        assert_eq!(
            outputs[0].tool_call_id, "tc-1",
            "the tool call id is forwarded, not the run's own id"
        );
        assert_eq!(outputs[0].kind, "text");

        // Abort is a mutation, so its contract is the two refusals: an unknown
        // run, and a run that belongs to another conversation.
        let ghost = abort_run(thread.id.clone(), "run_absent".into())
            .await
            .expect_err("an unknown run cannot be aborted");
        assert!(
            ghost.to_string().contains("Run could not be loaded"),
            "{ghost}"
        );
        let foreign = abort_run("thread_absent".into(), "run_wave".into())
            .await
            .expect_err("a run is only abortable from its own conversation");
        assert!(foreign.to_string().contains("does not belong"), "{foreign}");

        let aborted = abort_run(thread.id.clone(), "run_wave".into())
            .await
            .expect("abort");
        assert_eq!(aborted.id, "run_wave");
        assert_eq!(aborted.status, "cancelled");
        script_mock_agent(MockScript::default());
    }

    /// The status writer's guard, the choice mark, and the queue: the snapshot
    /// a conversation's panel reads, and the three mutations that address one
    /// waiting row. The queue is the Agent's, so a scripted state is what the
    /// wrapper answers (and the row it names is the row that comes back), while
    /// each mutation reaches its own command — a scripted refusal names which
    /// one it was, and the conversation/run pair is checked *before* any RPC,
    /// which is what makes a foreign run id refusable.
    #[tokio::test]
    async fn the_status_and_queue_commands_forward_their_arguments() {
        use crate::commands::agent_mock::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let (_home, thread) = seeded("cmd_runs_queue");
        crate::commands::agent_mock::ensure_mock_agent();
        script_mock_agent(MockScript::default());

        // Nothing is waiting on a choice mark, so the call answers "unchanged"
        // rather than pretending it cleared something.
        assert!(
            !dismiss_thread_choice(thread.id.clone()).expect("dismiss with nothing waiting"),
            "a conversation with no waiting choice has nothing to dismiss"
        );
        assert!(
            !dismiss_thread_choice("thread_absent".into()).expect("dismiss an unknown thread"),
            "an unknown conversation has no mark to clear either"
        );

        // The status writer is guarded by the run's own state: a terminal run is
        // not clobbered by a late writer, and the answer is the run's real
        // status rather than the one the caller tried to write.
        create_run(run_input(&thread.id, "run_guard"))
            .await
            .expect("create run");
        let completed = update_run_status(store::UpdateRunStatusInput {
            run_id: "run_guard".into(),
            status: "completed".into(),
            error_message: None,
            error_type: None,
        })
        .expect("complete the run");
        assert_eq!(completed.status, "completed");
        let late = update_run_status(store::UpdateRunStatusInput {
            run_id: "run_guard".into(),
            status: "failed".into(),
            error_message: Some("late writer".into()),
            error_type: Some("late".into()),
        })
        .expect("a late writer is answered, not applied");
        assert_eq!(
            late.status, "completed",
            "a terminal run keeps the status it reached first"
        );
        assert!(
            update_run_status(store::UpdateRunStatusInput {
                run_id: "run_absent".into(),
                status: "completed".into(),
                error_message: None,
                error_type: None,
            })
            .is_err(),
            "an unknown run is refused"
        );

        // The snapshot: the conversation's own session addresses the Agent's
        // get_state, and the rows it hands back are the queue the panel draws.
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "get_state".into(),
                serde_json::json!({
                    "queuedRuns": [{
                        "runId": "run_queued",
                        "queuePosition": 2,
                        "acceptedAt": "2026-01-01T00:00:00Z",
                        "displayText": "waiting words",
                        "state": "queued",
                    }],
                })
                .to_string(),
            )]),
            ..Default::default()
        });
        let queue = session_queue(thread.id.clone())
            .await
            .expect("queue snapshot");
        assert_eq!(queue["queued"][0]["runId"], serde_json::json!("run_queued"));
        assert_eq!(queue["queued"][0]["position"], serde_json::json!(2));
        assert_eq!(
            queue["queued"][0]["text"],
            serde_json::json!("waiting words")
        );
        // A conversation the store does not hold has no session to ask about,
        // so the answer is the empty queue rather than an Agent round trip.
        let absent_queue = session_queue("thread_absent".into())
            .await
            .expect("queue of an unknown conversation");
        assert_eq!(absent_queue["queued"], serde_json::json!([]));

        // Each mutation reaches its own command. The scripted refusal is what
        // names which one the wrapper sent.
        script_mock_agent(MockScript {
            errors: HashMap::from([
                (
                    "cancel_queued_run".to_string(),
                    "mock cancel refusal".to_string(),
                ),
                (
                    "release_queued_run".to_string(),
                    "mock release refusal".to_string(),
                ),
                (
                    "edit_queued_run".to_string(),
                    "mock edit refusal".to_string(),
                ),
            ]),
            ..Default::default()
        });
        let cancel = cancel_queued_run(thread.id.clone(), "run_queued".into())
            .await
            .expect_err("scripted cancel refusal");
        assert!(
            cancel.to_string().contains("mock cancel refusal"),
            "{cancel}"
        );
        let release = release_queued_run(thread.id.clone(), "run_queued".into())
            .await
            .expect_err("scripted release refusal");
        assert!(
            release.to_string().contains("mock release refusal"),
            "{release}"
        );
        let edit = edit_queued_run(
            thread.id.clone(),
            "run_queued".into(),
            "corrected words".into(),
            None,
        )
        .await
        .expect_err("scripted edit refusal");
        assert!(edit.to_string().contains("mock edit refusal"), "{edit}");

        // A run id that belongs to another conversation is refused before the
        // RPC: the pair the caller named is checked against the row.
        let other = crate::store::create_thread(store::CreateThreadInput {
            mode: "chat".into(),
            title: Some("Other".into()),
            workspace_id: None,
            workspace_path: None,
            workspace_name: None,
            agent_session_id: None,
        })
        .expect("create other thread");
        let foreign = cancel_queued_run(other.id.clone(), "run_guard".into())
            .await
            .expect_err("a run is only editable from its own conversation");
        assert!(
            foreign.to_string().contains("another conversation"),
            "{foreign}"
        );

        // Stopping: nothing to stop answers at once, and a named conversation
        // is stopped without the archive that follows being run here.
        stop_threads(Vec::new()).await.expect("stop nothing");
        stop_threads(vec![thread.id.clone(), "thread_absent".into()])
            .await
            .expect("stop the conversation");
        script_mock_agent(MockScript::default());
    }
}
