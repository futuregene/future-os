//! Tauri IPC adapter for shared application operations.
use crate::store;
pub(crate) fn close_thread_terminals(thread_id: &str) {
    crate::terminal::server::manager().close_thread(thread_id);
}
#[tauri::command]
pub async fn fork_thread(
    thread_id: String,
    source_entry_id: String,
    request_id: String,
) -> Result<String, crate::AppError> {
    future_host::application::threads::fork_thread(thread_id, source_entry_id, request_id).await
}

#[tauri::command]
pub fn list_threads() -> Result<Vec<store::ThreadRecord>, crate::AppError> {
    future_host::application::threads::list_threads()
}

#[tauri::command]
pub fn get_thread(thread_id: String) -> Result<Option<store::ThreadRecord>, crate::AppError> {
    future_host::application::threads::get_thread(thread_id)
}

#[tauri::command]
pub fn get_recent_thread() -> Result<Option<store::ThreadRecord>, crate::AppError> {
    future_host::application::threads::get_recent_thread()
}

#[tauri::command]
pub fn mark_thread_opened(thread_id: String) -> Result<(), crate::AppError> {
    future_host::application::threads::mark_thread_opened(thread_id)
}

#[tauri::command]
pub fn set_foreground_thread(thread_id: Option<String>) {
    future_host::application::threads::set_foreground_thread(thread_id);
}

#[tauri::command]
pub async fn create_thread(
    input: store::CreateThreadInput,
) -> Result<store::ThreadRecord, crate::AppError> {
    let started = std::time::Instant::now();
    let result = future_host::runtime::run_blocking(move || {
        future_host::application::threads::create_thread(input)
    })
    .await?;
    tracing::debug!(
        event = "desktop_storage_completed",
        operation = "create_thread",
        elapsed_ms = started.elapsed().as_millis() as u64,
        success = result.is_ok()
    );
    result
}

#[tauri::command]
pub async fn generate_thread_title(
    thread_id: String,
    language: String,
) -> Result<serde_json::Value, crate::AppError> {
    future_host::application::threads::generate_thread_title(thread_id, language).await
}

#[tauri::command]
pub async fn rename_thread(
    input: store::RenameThreadInput,
) -> Result<store::ThreadRecord, crate::AppError> {
    future_host::application::threads::rename_thread(input).await
}

#[tauri::command]
pub async fn update_thread_model(
    input: store::UpdateThreadModelInput,
) -> Result<store::ThreadRecord, crate::AppError> {
    future_host::application::threads::update_thread_model(input).await
}

#[tauri::command]
pub async fn update_thread_thinking_level(
    input: store::UpdateThreadThinkingLevelInput,
) -> Result<store::ThreadRecord, crate::AppError> {
    future_host::application::threads::update_thread_thinking_level(input).await
}

/// Apply an approval tier to the conversation the composer is showing.
#[tauri::command]
pub async fn update_thread_approval_tier(
    thread_id: String,
    tier: String,
) -> Result<serde_json::Value, crate::AppError> {
    future_host::application::threads::update_thread_approval_tier(thread_id, tier).await
}

#[tauri::command]
pub fn pin_thread(input: store::PinThreadInput) -> Result<store::ThreadRecord, crate::AppError> {
    future_host::application::threads::pin_thread(input)
}

#[tauri::command]
pub fn archive_thread(thread_id: String) -> Result<store::ThreadRecord, crate::AppError> {
    future_host::application::threads::archive_thread(thread_id)
}

#[tauri::command]
pub fn restore_thread(thread_id: String) -> Result<store::ThreadRecord, crate::AppError> {
    future_host::application::threads::restore_thread(thread_id)
}

/// Archive one fork tree; refuses (naming the member) while anything in it runs.
#[tauri::command]
pub async fn archive_thread_tree(
    thread_id: String,
) -> Result<store::ThreadRecord, crate::AppError> {
    future_host::application::threads::archive_thread_tree(thread_id).await
}

#[tauri::command]
pub fn restore_thread_tree(thread_id: String) -> Result<store::ThreadRecord, crate::AppError> {
    future_host::application::threads::restore_thread_tree(thread_id)
}

/// Archive each selected tree, reporting the ones a running member kept back.
#[tauri::command]
pub async fn batch_archive_threads(
    thread_ids: Vec<String>,
) -> Result<store::BatchArchiveResult, crate::AppError> {
    future_host::application::threads::batch_archive_threads(thread_ids).await
}

/// One page of a conversation list (`chat`, `workspace:<id>`, `recent`, `archived`).
#[tauri::command]
pub fn list_threads_page(
    scope: String,
    cursor: Option<String>,
    limit: i64,
) -> Result<store::ThreadsPage, crate::AppError> {
    future_host::application::threads::list_threads_page(scope, cursor, limit)
}

/// The pinned conversations of a scope, whole (the rail's shortcut section).
#[tauri::command]
pub fn list_pinned_threads(scope: String) -> Result<Vec<store::ThreadRecord>, crate::AppError> {
    future_host::application::threads::list_pinned_threads(scope)
}

/// Every conversation whose run has not finished, for the recent view.
#[tauri::command]
pub async fn list_active_threads() -> Result<Vec<store::ThreadRecord>, crate::AppError> {
    future_host::application::threads::list_active_threads().await
}

/// Server-side search, split into active and archived results.
#[tauri::command]
pub fn search_threads(
    query: String,
    limit: i64,
) -> Result<store::ThreadSearchResults, crate::AppError> {
    future_host::application::threads::search_threads(query, limit)
}

#[tauri::command]
pub async fn delete_thread(
    input: store::DeleteThreadInput,
) -> Result<store::ThreadRecord, crate::AppError> {
    future_host::application::threads::delete_thread(input).await
}

#[tauri::command]
pub async fn batch_delete_threads(
    input: store::BatchDeleteThreadsInput,
) -> Result<store::BatchDeleteResult, crate::AppError> {
    future_host::application::threads::batch_delete_threads(input).await
}

#[tauri::command]
pub async fn list_streaming_thread_ids() -> Result<Vec<String>, crate::AppError> {
    future_host::application::threads::list_streaming_thread_ids().await
}

#[tauri::command]
pub async fn get_thread_agent_state(
    thread_id: String,
) -> Result<serde_json::Value, crate::AppError> {
    future_host::application::threads::get_thread_agent_state(thread_id).await
}

#[tauri::command]
pub async fn compact_thread_context(
    thread_id: String,
) -> Result<serde_json::Value, crate::AppError> {
    future_host::application::threads::compact_thread_context(thread_id).await
}

#[tauri::command]
pub async fn get_session_entries(thread_id: String) -> Result<serde_json::Value, crate::AppError> {
    future_host::application::threads::get_session_entries(thread_id).await
}

#[tauri::command]
pub async fn get_session_entries_page(
    thread_id: String,
    before: Option<i64>,
    limit: i64,
    history_source: Option<String>,
) -> Result<serde_json::Value, crate::AppError> {
    future_host::application::threads::get_session_entries_page(
        thread_id,
        before,
        limit,
        history_source,
    )
    .await
}

#[tauri::command]
pub fn archive_finished_runs(thread_id: String) -> Result<usize, crate::AppError> {
    future_host::application::threads::archive_finished_runs(thread_id)
}

#[tauri::command]
pub fn get_thread_cleanup_summary(
    thread_id: String,
) -> Result<store::ThreadCleanupSummary, crate::AppError> {
    future_host::application::threads::get_thread_cleanup_summary(thread_id)
}

#[tauri::command]
pub async fn attach_remote_stream(thread_id: String) -> Result<serde_json::Value, crate::AppError> {
    future_host::application::threads::attach_remote_stream(thread_id).await
}

#[tauri::command]
pub fn observe_session(thread_id: String, session_id: String) -> Result<(), crate::AppError> {
    future_host::application::threads::observe_session(thread_id, session_id)
}

#[tauri::command]
pub fn reconcile_thread_workspace(session_id: String, cwd: String) -> Result<(), crate::AppError> {
    future_host::application::threads::reconcile_thread_workspace(session_id, cwd)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::await_holding_lock)]
    use super::*;
    use crate::auth_store::test_support::HomeGuard;

    /// The storage timing event (`desktop_storage_completed`) is a `debug!`,
    /// and its field values are only *evaluated* when a subscriber has that
    /// level enabled. The subscriber the app installs process-wide is at
    /// `info!`, so the call is covered while its two field lines are not. A
    /// thread-local default at DEBUG, for the one call, executes them.
    fn debug_events() -> tracing::subscriber::DefaultGuard {
        tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::DEBUG)
                .with_writer(std::io::sink)
                .finish(),
        )
    }

    fn init(label: &str) -> HomeGuard {
        let home = HomeGuard::new(label);
        crate::store::initialize_app_store().expect("init store");
        home
    }

    fn make_thread(home: &HomeGuard, agent_session_id: Option<&str>) -> store::ThreadRecord {
        let _ = home;
        crate::store::create_thread(store::CreateThreadInput {
            mode: "chat".into(),
            title: Some("Chat".into()),
            workspace_id: None,
            workspace_path: None,
            workspace_name: None,
            agent_session_id: agent_session_id.map(str::to_string),
        })
        .expect("create thread")
    }

    #[test]
    fn async_command_wrappers_reject_malformed_bodies() {
        crate::commands::ipc_harness::assert_all_reject_bad_body(
            tauri::generate_handler![
                fork_thread,
                rename_thread,
                update_thread_model,
                update_thread_thinking_level,
                update_thread_approval_tier,
                delete_thread,
                batch_delete_threads,
                get_thread_agent_state,
                get_session_entries,
                archive_finished_runs,
                attach_remote_stream,
                compact_thread_context
            ],
            &[
                "fork_thread",
                "rename_thread",
                "update_thread_model",
                "update_thread_thinking_level",
                "update_thread_approval_tier",
                "delete_thread",
                "batch_delete_threads",
                "get_thread_agent_state",
                "get_session_entries",
                "archive_finished_runs",
                "attach_remote_stream",
                "compact_thread_context",
            ],
        );
        // `fork_thread` takes three arguments, so the empty-body rejection only
        // exercises its *first* argument's error arm (attributed to the signature
        // line). Fail the *last* argument instead to hit the error arm attributed
        // to the `#[tauri::command]` attribute line.
        crate::commands::ipc_harness::assert_all_reject_bodies(
            tauri::generate_handler![fork_thread],
            &[(
                "fork_thread",
                serde_json::json!({ "threadId": "t", "sourceEntryId": "e" }),
            )],
        );
        // The same last-argument rule for the other multi-argument commands:
        // the title generator and the paged history reader each fail on their
        // *last* argument once the earlier ones are satisfied.
        crate::commands::ipc_harness::assert_all_reject_bodies(
            tauri::generate_handler![
                generate_thread_title,
                get_session_entries_page,
                update_thread_approval_tier
            ],
            &[
                (
                    "generate_thread_title",
                    serde_json::json!({ "threadId": "t" }),
                ),
                (
                    "get_session_entries_page",
                    serde_json::json!({ "threadId": "t", "before": null }),
                ),
                // The approval tier rides on the same rule: satisfying
                // `threadId` alone leaves `tier` to fail, which is the arm the
                // macro attributes to the attribute line.
                (
                    "update_thread_approval_tier",
                    serde_json::json!({ "threadId": "t" }),
                ),
                // The paged reader's last argument is an `Option`, which a
                // missing key legitimately fills with `None`, so the body above
                // fails earlier — on `limit`. A *wrong-typed* last argument is
                // what reaches the wrapper's final `?`, the arm the macro
                // attributes to the `#[tauri::command]` line.
                (
                    "get_session_entries_page",
                    serde_json::json!({
                        "threadId": "t",
                        "before": null,
                        "limit": 20,
                        "historySource": 5,
                    }),
                ),
            ],
        );
        // The single-argument commands that were uncovered until this round
        // take their one argument from the same empty body.
        crate::commands::ipc_harness::assert_all_reject_bad_body(
            tauri::generate_handler![create_thread, archive_thread_tree, batch_archive_threads],
            &[
                "create_thread",
                "archive_thread_tree",
                "batch_archive_threads",
            ],
        );
    }

    #[test]
    fn thread_read_and_pin_commands_round_trip() {
        let _home = init("cmd_threads");
        assert!(list_threads().expect("list empty").is_empty());
        assert!(get_recent_thread().expect("recent empty").is_none());

        let thread = make_thread(&_home, None);
        assert_eq!(list_threads().expect("list").len(), 1);
        assert_eq!(
            get_thread(thread.id.clone()).expect("get").map(|t| t.id),
            Some(thread.id.clone())
        );
        assert!(get_thread("ghost".into()).expect("ghost").is_none());
        assert_eq!(
            get_recent_thread().expect("recent").map(|t| t.id),
            Some(thread.id.clone())
        );

        let pinned = pin_thread(store::PinThreadInput {
            thread_id: thread.id.clone(),
            pinned: true,
        })
        .expect("pin");
        assert!(pinned.pinned);

        let archived = archive_thread(thread.id.clone()).expect("archive");
        assert_eq!(archived.status, "archived");

        let restored = restore_thread(thread.id.clone()).expect("restore");
        assert_eq!(restored.status, "active");
    }

    /// The store-backed half of the conversation surface: the rows the sidebar
    /// and the cleanup dialog read, plus the terminal closer every deletion
    /// path runs first. Each assertion is on a value derived from the argument
    /// (the created title, the recency stamp the id was written to, the count
    /// for *this* conversation), so a dropped argument changes the answer.
    #[tokio::test]
    async fn the_store_backed_thread_commands_forward_their_arguments() {
        let _home = init("cmd_threads_wave");

        let _debug = debug_events();
        let created = create_thread(store::CreateThreadInput {
            mode: "chat".into(),
            title: Some("Created".into()),
            workspace_id: None,
            workspace_path: None,
            workspace_name: None,
            agent_session_id: None,
        })
        .await
        .expect("create thread");
        assert_eq!(created.title, "Created");
        assert_eq!(created.mode, "chat");

        // The terminal closer answers nothing: it forwards the id to the
        // terminal server when one is running and is a documented no-op when
        // none is (a libtest process usually has none, but another test in the
        // same binary may have started one, so the assertion cannot rest on
        // which). What it must never do is take the conversation with it.
        close_thread_terminals(&created.id);
        close_thread_terminals("thread_absent");
        assert!(
            get_thread(created.id.clone()).expect("get").is_some(),
            "closing a conversation's terminals does not remove the conversation"
        );

        mark_thread_opened(created.id.clone()).expect("mark opened");
        let reopened = get_thread(created.id.clone())
            .expect("get thread")
            .expect("the thread exists");
        assert!(
            reopened.last_opened_at.is_some(),
            "the recency stamp was written to the conversation the caller named"
        );

        // Nothing has finished in a fresh conversation, so the archive call
        // reports nothing ...
        assert_eq!(
            archive_finished_runs(created.id.clone()).expect("archive with no run"),
            0
        );
        crate::store::create_run(store::CreateRunInput {
            id: Some("run_wave_finished".into()),
            thread_id: created.id.clone(),
            trigger_message_id: None,
            model_provider: None,
            model_id: None,
        })
        .expect("create run");
        crate::update_run_status(store::UpdateRunStatusInput {
            run_id: "run_wave_finished".into(),
            status: "completed".into(),
            error_message: None,
            error_type: None,
        })
        .expect("finish run");
        // ... and exactly the one finished run once there is one.
        assert_eq!(
            archive_finished_runs(created.id.clone()).expect("archive"),
            1
        );

        let summary = get_thread_cleanup_summary(created.id.clone()).expect("cleanup summary");
        assert_eq!(summary.thread_id, created.id);
        assert_eq!(
            summary.cleanup_status, "active",
            "a conversation that still exists is reported as active, not pending cleanup"
        );
    }

    /// The agent-backed half. Every call here is given an argument the shared
    /// service refuses by name (no session, a blank title, a mismatched
    /// observer binding) or one whose effect it echoes back, so the assertion
    /// both covers the forwarding and names the layer that rejected it.
    ///
    /// `update_thread_model` / `update_thread_thinking_level` are deliberately
    /// thin: the row write is a documented no-op (the values live in the agent
    /// session), so what this module can prove is that the conversation the
    /// caller named is the one returned — the agent-side propagation is covered
    /// where the RPC is built.
    #[tokio::test]
    async fn the_agent_backed_thread_commands_forward_their_arguments() {
        use crate::commands::agent_mock::{mock_agent_lock, script_mock_agent, MockScript};
        use std::collections::HashMap;

        let _lock = mock_agent_lock();
        let home = init("cmd_threads_agent");
        crate::commands::agent_mock::ensure_mock_agent();
        script_mock_agent(MockScript {
            data: HashMap::from([(
                "generate_session_title".to_string(),
                serde_json::json!({ "title": "Generated" }).to_string(),
            )]),
            ..Default::default()
        });

        let bound = make_thread(&home, Some("wave-session"));
        let plain = make_thread(&home, None);

        let no_session = fork_thread(plain.id.clone(), "entry".into(), "req".into())
            .await
            .expect_err("a conversation without an agent session cannot be forked");
        assert!(
            no_session.to_string().contains("No agent session"),
            "{no_session}"
        );

        let title = generate_thread_title(bound.id.clone(), "zh".into())
            .await
            .expect("generate title");
        assert_eq!(title["title"], serde_json::json!("Generated"));

        let blank = rename_thread(store::RenameThreadInput {
            thread_id: bound.id.clone(),
            title: "   ".into(),
        })
        .await
        .expect_err("a blank title is refused before it reaches the agent");
        assert!(
            blank.to_string().contains("title cannot be empty"),
            "{blank}"
        );
        let renamed = rename_thread(store::RenameThreadInput {
            thread_id: bound.id.clone(),
            title: "Renamed".into(),
        })
        .await
        .expect("rename");
        assert_eq!(renamed.id, bound.id);
        assert_eq!(renamed.title, "Renamed");

        let model = update_thread_model(store::UpdateThreadModelInput {
            thread_id: bound.id.clone(),
            model_provider: Some("future".into()),
            model_id: Some("future/gpt-5".into()),
        })
        .await
        .expect("update model");
        assert_eq!(model.id, bound.id);
        let thinking = update_thread_thinking_level(store::UpdateThreadThinkingLevelInput {
            thread_id: bound.id.clone(),
            thinking_level: Some("high".into()),
        })
        .await
        .expect("update thinking level");
        assert_eq!(thinking.id, bound.id);
        let ghost_model = update_thread_model(store::UpdateThreadModelInput {
            thread_id: "thread_absent".into(),
            model_provider: None,
            model_id: Some("future/gpt-5".into()),
        })
        .await
        .expect_err("an unknown conversation cannot take a model");
        assert_eq!(
            ghost_model.to_string(),
            "Thread could not be loaded.",
            "the id the caller named is the one the store looked up"
        );

        let no_context = compact_thread_context(plain.id.clone())
            .await
            .expect_err("nothing to compact without an agent session");
        assert!(
            no_context.to_string().contains("no context to compact"),
            "{no_context}"
        );

        let entries = get_session_entries(plain.id.clone())
            .await
            .expect("history of a conversation with no agent session");
        assert_eq!(entries["entries"], serde_json::json!([]));

        let no_stream = attach_remote_stream(plain.id.clone())
            .await
            .expect_err("there is no remote stream to attach to");
        assert!(
            no_stream.to_string().contains("no agent session"),
            "{no_stream}"
        );

        let mismatch = observe_session(bound.id.clone(), "other-session".into())
            .expect_err("the observer must name this conversation's own session");
        assert!(
            mismatch.to_string().contains("observer_binding_mismatch"),
            "{mismatch}"
        );

        reconcile_thread_workspace(
            "wave-session".into(),
            std::env::temp_dir().display().to_string(),
        )
        .expect("file the session under a new cwd");

        let deleted = delete_thread(store::DeleteThreadInput {
            thread_id: bound.id.clone(),
            delete_files: false,
        })
        .await
        .expect("delete thread");
        assert_eq!(deleted.id, bound.id);
        assert!(get_thread(bound.id.clone()).expect("get deleted").is_none());

        let batch = batch_delete_threads(store::BatchDeleteThreadsInput {
            thread_ids: vec![plain.id.clone(), "thread_absent".into()],
            delete_files: false,
        })
        .await
        .expect("batch delete");
        assert_eq!(batch.deleted_count, 1, "only the conversation that exists");
        assert_eq!(batch.failed.len(), 1, "{:?}", batch.failed);
        assert!(
            batch.failed[0].contains("thread_absent"),
            "{:?}",
            batch.failed
        );
        script_mock_agent(MockScript::default());
    }

    /// The rail's paged and shelf surface, the fork-tree operations and the
    /// foreground global. Each assertion is derived from an argument: the
    /// scope string decides which section answers, the `limit`/`cursor` pair
    /// decides a page's size and its successor, the pin flag decides the
    /// leading section, the batch's membership decides what it reports, and
    /// the foreground id decides what the auto-archive sweep may take.
    #[tokio::test]
    async fn the_paged_shelf_and_tree_commands_forward_their_arguments() {
        use crate::commands::agent_mock::{mock_agent_lock, MockScript};

        let _lock = mock_agent_lock();
        let home = init("cmd_threads_pages");
        // Every tree operation asks the Agent which sessions are still
        // streaming; an unreachable Agent answers "none".
        crate::commands::agent_mock::ensure_mock_agent();
        crate::commands::agent_mock::script_mock_agent(MockScript::default());

        let make = |title: &str| {
            crate::store::create_thread(store::CreateThreadInput {
                mode: "chat".into(),
                title: Some(title.into()),
                workspace_id: None,
                workspace_path: None,
                workspace_name: None,
                agent_session_id: None,
            })
            .expect("create thread")
        };
        let first = make("Alpha one");
        let second = make("Beta two");

        // `limit` is forwarded: one row and, because a row is left, a cursor.
        // The cursor then reaches the *other* row rather than restarting.
        let page = list_threads_page("chat".into(), None, 1).expect("first page");
        assert_eq!(page.threads.len(), 1, "the limit is forwarded");
        assert_eq!(page.total_roots, 2, "the scope counts both roots");
        let cursor = page
            .next_cursor
            .expect("one conversation was left, so the page offers the cursor past it");
        let next = list_threads_page("chat".into(), Some(cursor), 10).expect("second page");
        assert_eq!(next.threads.len(), 1);
        assert_ne!(
            page.threads[0].id, next.threads[0].id,
            "the cursor is forwarded, not a fresh first page"
        );
        assert!(next.next_cursor.is_none(), "the scope is exhausted");
        // A scope string the store does not know is refused rather than
        // answered with a default list.
        assert!(list_threads_page("nonsense".into(), None, 10).is_err());

        // The pinned section is the flag's answer, and a pinned conversation
        // leaves the paged list it leads.
        pin_thread(store::PinThreadInput {
            thread_id: first.id.clone(),
            pinned: true,
        })
        .expect("pin");
        assert_eq!(
            list_pinned_threads("chat".into())
                .expect("pinned")
                .iter()
                .map(|thread| thread.id.as_str())
                .collect::<Vec<_>>(),
            vec![first.id.as_str()]
        );
        assert!(
            !list_threads_page("chat".into(), None, 10)
                .expect("page after pin")
                .threads
                .iter()
                .any(|thread| thread.id == first.id),
            "a pinned conversation is not part of a page"
        );

        // The approval tier comes back read from the store, so the tier the
        // caller named is the one that was written; a value the store does not
        // know is normalised rather than forwarded verbatim, and an unknown
        // conversation is refused after the write.
        let tier = update_thread_approval_tier(first.id.clone(), "sandbox".into())
            .await
            .expect("set tier");
        assert_eq!(tier["approvalTier"], serde_json::json!("sandbox"));
        let normalised = update_thread_approval_tier(first.id.clone(), "permissive".into())
            .await
            .expect("set unknown tier");
        assert_eq!(
            normalised["approvalTier"],
            serde_json::json!("off"),
            "the answer is what the store wrote, not the string the caller passed"
        );
        let ghost_tier = update_thread_approval_tier("thread_absent".into(), "sandbox".into())
            .await
            .expect_err("an unknown conversation cannot take a tier");
        assert!(
            ghost_tier.to_string().contains("Thread not found"),
            "{ghost_tier}"
        );

        // The tree operations: one tree each way. The batch's second answer is
        // the *skip*, and what decides it is a member still running — set up
        // below as a run on the conversation, then finished, so the same batch
        // call answers differently without either call changing its arguments.
        let archived = archive_thread_tree(second.id.clone())
            .await
            .expect("archive tree");
        assert_eq!(archived.status, "archived");
        let restored = restore_thread_tree(second.id.clone()).expect("restore tree");
        assert_eq!(restored.status, "active");

        let workspace = crate::store::create_workspace(store::CreateWorkspaceInput {
            name: Some("Pages".into()),
            path: std::env::temp_dir()
                .join(format!("futureos-cmd-pages-{}", std::process::id()))
                .display()
                .to_string(),
            description: None,
            create_directory: Some(true),
        })
        .expect("create workspace");
        let busy = crate::store::create_thread(store::CreateThreadInput {
            mode: "workspace".into(),
            title: Some("Beta busy".into()),
            workspace_id: Some(workspace.id.clone()),
            workspace_path: None,
            workspace_name: None,
            agent_session_id: None,
        })
        .expect("create workspace thread");

        // The active stretch is the conversations with a run that has not
        // finished — decided by the run's status, not by the conversation's own.
        assert!(
            list_active_threads()
                .await
                .expect("active, none")
                .is_empty(),
            "no conversation has a run yet"
        );
        crate::store::create_run(store::CreateRunInput {
            id: Some("run_pages_active".into()),
            thread_id: busy.id.clone(),
            trigger_message_id: None,
            model_provider: None,
            model_id: None,
        })
        .expect("create run");
        assert_eq!(
            list_active_threads()
                .await
                .expect("active")
                .iter()
                .map(|thread| thread.id.as_str())
                .collect::<Vec<_>>(),
            vec![busy.id.as_str()]
        );

        let refused = batch_archive_threads(vec![busy.id.clone(), "thread_absent".into()])
            .await
            .expect("batch archive a running member");
        assert_eq!(
            refused.archived_count, 0,
            "a running member is not shelved: {:?}",
            refused.skipped
        );
        assert_eq!(refused.skipped.len(), 1, "{:?}", refused.skipped);
        assert_eq!(
            refused.skipped[0].thread_id, busy.id,
            "the skip names the member whose run has not finished"
        );

        crate::update_run_status(store::UpdateRunStatusInput {
            run_id: "run_pages_active".into(),
            status: "completed".into(),
            error_message: None,
            error_type: None,
        })
        .expect("finish run");
        let taken = batch_archive_threads(vec![busy.id.clone(), "thread_absent".into()])
            .await
            .expect("batch archive");
        assert_eq!(
            taken.archived_count, 1,
            "the same call now takes the tree: {:?}",
            taken.skipped
        );
        assert!(
            taken.skipped.is_empty(),
            "and an id the store does not hold is neither taken nor reported: {:?}",
            taken.skipped
        );
        restore_thread_tree(busy.id.clone()).expect("restore after batch");

        // Search is word- and limit-bound: the query is forwarded, so only the
        // conversation whose title holds it answers, and a word no title holds
        // answers nothing.
        let found = search_threads("busy".into(), 10).expect("search");
        assert_eq!(
            found
                .active
                .iter()
                .map(|thread| thread.id.as_str())
                .collect::<Vec<_>>(),
            vec![busy.id.as_str()],
            "{found:?}"
        );
        assert!(
            found.archived.is_empty(),
            "a restored conversation is in the active half, not the shelved one"
        );
        assert!(
            search_threads("no-such-title".into(), 10)
                .expect("search")
                .active
                .is_empty(),
            "the query is forwarded, not dropped in favour of an empty pattern"
        );

        // The foreground global, read by the auto-archive sweep: a conversation
        // the reader is looking at is not a candidate, and clearing it puts the
        // conversation back in front of the sweep. The conversation is
        // backdated past the idle period first — the sweep's own clock is the
        // only thing that decides the rest — and the second pass is the
        // positive control for the first.
        let foreground = make("Foreground");
        let three_days_ago = crate::store::now_millis() - 3 * 24 * 60 * 60 * 1000;
        crate::store::test_support::open_schema_connection()
            .execute(
                &format!(
                    "UPDATE threads SET created_at = {three_days_ago}, updated_at = {three_days_ago}, \
                     last_message_at = NULL, last_opened_at = NULL WHERE id = ?1"
                ),
                [foreground.id.as_str()],
            )
            .expect("backdate the conversation past the idle period");
        crate::store::update_app_settings(store::UpdateAppSettingsInput {
            auto_archive_enabled: Some(true),
            auto_archive_idle_days: Some(2),
            archive_run_log_cleanup: Some(false),
            ..Default::default()
        })
        .expect("enable auto archive");

        set_foreground_thread(Some(foreground.id.clone()));
        let kept = future_host::application::auto_archive::auto_archive_now()
            .await
            .expect("sweep");
        assert_eq!(
            kept.archived_trees, 0,
            "the foreground conversation is not a candidate: {kept:?}"
        );
        assert_eq!(
            get_thread(foreground.id.clone())
                .expect("get")
                .expect("still there")
                .status,
            "active",
            "the foreground conversation is not archived"
        );

        set_foreground_thread(None);
        let taken_by_idle = future_host::application::auto_archive::auto_archive_now()
            .await
            .expect("second sweep");
        assert_eq!(
            taken_by_idle.archived_trees, 1,
            "with no foreground, the same conversation is a candidate and is taken: {taken_by_idle:?}"
        );
        assert_eq!(
            get_thread(foreground.id.clone())
                .expect("get")
                .expect("an archived conversation is still a row")
                .status,
            "archived",
            "the id the wrapper stored was the id the sweep skipped"
        );
        let _ = home;
    }
}
