//! Archive-time Shell output cleanup. Archiving stays successful when the
//! Agent cannot complete a cleanup; only confirmed rewrites are marked purged.

use crate::store;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CleanupReport {
    pub purged_sessions: usize,
    pub failed_sessions: usize,
}

impl CleanupReport {
    fn record(&mut self, outcome: Result<(), crate::Error>, thread_id: &str) {
        match outcome {
            Ok(()) => self.purged_sessions += 1,
            Err(error) => {
                self.failed_sessions += 1;
                tracing::warn!(event = "archive_run_log_cleanup_failed", thread_id, %error,
                    "conversation archived, but its Shell output cleanup did not complete");
            }
        }
    }
}

fn cleanup_enabled() -> bool {
    store::get_app_settings()
        .map(|settings| settings.archive_run_log_cleanup)
        .unwrap_or(false)
}

async fn purge_thread(thread: &store::ThreadRecord) -> Result<(), crate::Error> {
    let runs = store::list_runs(&thread.id)?;
    if runs.is_empty() || runs.iter().all(|run| run.logs_purged_at.is_some()) {
        return Ok(());
    }
    let Some(session_id) = thread
        .agent_session_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    else {
        return Ok(());
    };
    crate::agent_bridge::purge_archived_shell_outputs(session_id.to_string()).await?;
    store::mark_run_logs_purged(&thread.id, store::now_millis())?;
    Ok(())
}

/// Clean one already archived fork tree, best effort per member. A failure in
/// one session does not undo the archive or prevent the others from cleaning.
pub async fn thread_tree_if_enabled(thread_id: &str) -> CleanupReport {
    let mut report = CleanupReport::default();
    if !cleanup_enabled() {
        return report;
    }
    let members = match store::thread_archive_closure(thread_id) {
        Ok(members) => members,
        Err(error) => {
            report.record(Err(error), thread_id);
            return report;
        }
    };
    for member in &members {
        report.record(purge_thread(member).await, &member.id);
    }
    report
}

/// Clean every conversation hidden by a workspace archive. The workspace's
/// source directory and independent artifacts are never touched.
pub async fn workspace_if_enabled(workspace_id: &str) -> CleanupReport {
    let mut report = CleanupReport::default();
    if !cleanup_enabled() {
        return report;
    }
    let threads = match store::list_threads() {
        Ok(threads) => threads,
        Err(error) => {
            report.record(Err(error), workspace_id);
            return report;
        }
    };
    for thread in threads
        .iter()
        .filter(|thread| thread.workspace_id == workspace_id)
    {
        report.record(purge_thread(thread).await, &thread.id);
    }
    report
}

#[cfg(test)]
mod tests {
    // The mock Agent lock is held for the whole test on purpose: the shared mock
    // answers every command from one script table, so a test that dropped it
    // mid-await could have its replies replaced by another test's fixture.
    #![allow(clippy::await_holding_lock)]
    use super::*;
    use crate::auth_store::test_support::HomeGuard;
    use crate::test_support::command_agent::{mock_agent_lock, script_mock_agent, MockScript};

    fn init(label: &str) -> HomeGuard {
        let home = HomeGuard::new(label);
        crate::store::initialize_app_store().expect("init store");
        home
    }

    fn enable_cleanup() {
        crate::store::update_app_settings(crate::store::UpdateAppSettingsInput {
            archive_run_log_cleanup: Some(true),
            ..Default::default()
        })
        .expect("enable the cleanup");
    }

    /// A conversation, optionally on a workspace, optionally with one run and
    /// optionally carrying an Agent session id.
    fn workspace(home: &HomeGuard, name: &str) -> String {
        crate::store::test_support::seed_workspace(&home.path().join("workspaces"), name).id
    }

    fn seed(workspace_id: Option<&str>, session: Option<&str>, with_run: bool) -> String {
        // A chat conversation always resolves the *chat* workspace (its own
        // directory holds its Files tab), so enrolling one in a named workspace
        // takes workspace mode — the only path that honours `workspace_id`.
        let thread = crate::store::create_thread(crate::store::CreateThreadInput {
            mode: if workspace_id.is_some() {
                "workspace"
            } else {
                "chat"
            }
            .into(),
            title: Some("Chat".into()),
            workspace_id: workspace_id.map(str::to_string),
            workspace_path: None,
            workspace_name: None,
            agent_session_id: session.map(str::to_string),
        })
        .expect("create thread");
        if with_run {
            crate::store::create_run(crate::store::CreateRunInput {
                id: None,
                thread_id: thread.id.clone(),
                trigger_message_id: None,
                model_provider: None,
                model_id: None,
            })
            .expect("create run");
        }
        thread.id
    }

    /// The product default is **on** (`read_value(...).unwrap_or(true)`), so
    /// turning it off is the explicit act, and off must mean *nothing* is
    /// attempted: an archive on a home whose Agent is unreachable must not turn
    /// into a failure.
    #[tokio::test]
    async fn cleanup_attempts_nothing_once_it_is_switched_off() {
        let _lock = mock_agent_lock();
        let home = init("archive_cleanup_off");
        crate::test_support::command_agent::ensure_mock_agent();
        script_mock_agent(MockScript::default());
        crate::store::update_app_settings(crate::store::UpdateAppSettingsInput {
            archive_run_log_cleanup: Some(false),
            ..Default::default()
        })
        .expect("switch the cleanup off");
        let workspace_id = workspace(&home, "ws-off");
        let thread = seed(Some(&workspace_id), None, true);

        assert_eq!(
            thread_tree_if_enabled(&thread).await,
            CleanupReport::default(),
            "a disabled cleanup reports nothing and does nothing"
        );
        assert_eq!(
            workspace_if_enabled(&workspace_id).await,
            CleanupReport::default()
        );
        // Nothing was marked purged, which is the only durable effect there is.
        assert!(crate::store::list_runs(&thread)
            .expect("runs")
            .iter()
            .all(|run| run.logs_purged_at.is_none()));

        script_mock_agent(MockScript::default());
    }

    /// Enabled, but the conversation never reached an Agent (no session id): the
    /// cleanup is a no-op for it and the report counts it as *purged*, because
    /// there is nothing left to purge. Archiving stays successful either way.
    #[tokio::test]
    async fn a_conversation_without_a_session_id_is_counted_and_skipped() {
        let _lock = mock_agent_lock();
        let home = init("archive_cleanup_no_session");
        crate::test_support::command_agent::ensure_mock_agent();
        script_mock_agent(MockScript::default());
        enable_cleanup();

        let workspace_id = workspace(&home, "ws-on");
        let with_run = seed(Some(&workspace_id), None, true);
        let _without_run = seed(Some(&workspace_id), None, false);

        let report = thread_tree_if_enabled(&with_run).await;
        assert_eq!(
            (report.purged_sessions, report.failed_sessions),
            (1, 0),
            "a session-less conversation needs no Agent call: {report:?}"
        );
        let report = workspace_if_enabled(&workspace_id).await;
        assert_eq!(
            (report.purged_sessions, report.failed_sessions),
            (2, 0),
            "both conversations of the workspace are visited: {report:?}"
        );
        assert!(
            crate::store::list_runs(&with_run)
                .expect("runs")
                .iter()
                .all(|run| run.logs_purged_at.is_none()),
            "nothing was purged, so nothing may be recorded as purged"
        );

        script_mock_agent(MockScript::default());
    }

    /// A broken store must be *reported*, not propagated: the archive already
    /// happened, and an error here would tell the caller it did not.
    #[tokio::test]
    async fn a_store_failure_is_recorded_against_the_selection() {
        let _lock = mock_agent_lock();
        let _home = init("archive_cleanup_broken");
        crate::test_support::command_agent::ensure_mock_agent();
        script_mock_agent(MockScript::default());
        enable_cleanup();

        let home = std::env::var("HOME").expect("test home");
        let conn =
            rusqlite::Connection::open(std::path::Path::new(&home).join(".future/app/app.db"))
                .expect("open db");
        conn.execute_batch("DROP TABLE threads;").unwrap();
        drop(conn);

        let report = thread_tree_if_enabled("thread").await;
        assert_eq!(
            (report.purged_sessions, report.failed_sessions),
            (0, 1),
            "the failure is reported against the selection: {report:?}"
        );
        let report = workspace_if_enabled("ws").await;
        assert_eq!(
            (report.purged_sessions, report.failed_sessions),
            (0, 1),
            "the workspace path reports it too: {report:?}"
        );

        script_mock_agent(MockScript::default());
    }

    /// The purge itself: a conversation that reached an Agent is asked to drop
    /// its Shell output, and the runs are marked purged only *after* the Agent
    /// confirms. A second pass then finds nothing left and says so, which is the
    /// branch that keeps a re-archive from asking twice.
    #[tokio::test]
    async fn a_confirmed_purge_marks_the_runs_and_is_not_repeated() {
        let _lock = mock_agent_lock();
        let home = init("archive_cleanup_purge");
        crate::test_support::command_agent::ensure_mock_agent();
        script_mock_agent(MockScript {
            session_ids: vec!["sess-purge".into()],
            ..Default::default()
        });
        enable_cleanup();
        let workspace_id = workspace(&home, "ws-purge");
        let thread = seed(Some(&workspace_id), Some("sess-purge"), true);
        // `mark_run_logs_purged` only rewrites *terminal* runs: a running run's
        // log may still be written, so purging it is not a fact yet.
        let path = std::path::Path::new(&std::env::var("HOME").expect("test home"))
            .join(".future/app/app.db");
        let conn = rusqlite::Connection::open(path).expect("open db");
        conn.execute(
            "UPDATE runs SET status = 'completed' WHERE thread_id = ?1",
            [&thread],
        )
        .expect("settle the run");
        drop(conn);

        let report = thread_tree_if_enabled(&thread).await;
        assert_eq!(
            (report.purged_sessions, report.failed_sessions),
            (1, 0),
            "the Agent confirmed, so the session counts as purged: {report:?}"
        );
        let runs = crate::store::list_runs(&thread).expect("runs");
        assert_eq!(runs.len(), 1);
        assert!(
            runs[0].logs_purged_at.is_some(),
            "a confirmed purge is recorded on the run, not just reported"
        );

        let again = thread_tree_if_enabled(&thread).await;
        assert_eq!(
            (again.purged_sessions, again.failed_sessions),
            (1, 0),
            "a second pass is a no-op that still reports success: {again:?}"
        );

        script_mock_agent(MockScript::default());
    }
}
