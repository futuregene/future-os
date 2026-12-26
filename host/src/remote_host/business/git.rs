//! The phone's Git sheet: the session workspace's history as a lane graph, and
//! one commit's patch.
//!
//! Both commands are read-only and session-rooted: the workspace comes from the
//! session the phone is in, never from the request. The graph itself is built in
//! [`crate::remote_host::git_graph`], which is where the TUI's algorithm lives
//! ported for the host.
use future_remote_protocol::IncomingCmd;
use future_remote_server::services::ReplySink;
use serde_json::Value;

use super::reply;

pub(super) async fn execute(cmd: &IncomingCmd, sink: &dyn ReplySink) {
    match cmd.cmd_type.as_str() {
        "probe_git_repo" => {
            let session_id = cmd.session_id.clone();
            let result = crate::runtime::run_blocking(move || {
                let workspace = workspace_of(&session_id)?;
                crate::git_history::probe(&workspace).map_err(|error| error.to_string())
            })
            .await;
            match result {
                Ok(Ok(data)) => {
                    reply(
                        sink,
                        true,
                        serde_json::to_value(data).unwrap_or(Value::Null),
                        None,
                    )
                    .await
                }
                Ok(Err(error)) => reply(sink, false, Value::Null, Some(&error)).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "list_git_commits" => {
            let session_id = cmd.session_id.clone();
            // Where the caller's last page stopped: the cursor it answered with,
            // empty on the first page. The sheet appends a page at a time, and
            // the page size is the host's to keep.
            let cursor = cmd.cursor.clone();
            let result = crate::runtime::run_blocking(move || {
                let workspace = workspace_of(&session_id)?;
                crate::remote_host::git_graph::list(&workspace, &cursor)
                    .map_err(|error| error.to_string())
            })
            .await;
            match result {
                Ok(Ok(data)) => {
                    reply(
                        sink,
                        true,
                        serde_json::to_value(data).unwrap_or(Value::Null),
                        None,
                    )
                    .await
                }
                Ok(Err(error)) => reply(sink, false, Value::Null, Some(&error)).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "get_git_commit" => {
            let session_id = cmd.session_id.clone();
            let git_ref = cmd.git_ref.clone();
            let result = crate::runtime::run_blocking(move || {
                let workspace = workspace_of(&session_id)?;
                crate::remote_host::git_graph::detail(&workspace, &git_ref)
                    .map_err(|error| error.to_string())
            })
            .await;
            match result {
                Ok(Ok(data)) => {
                    reply(
                        sink,
                        true,
                        serde_json::to_value(data).unwrap_or(Value::Null),
                        None,
                    )
                    .await
                }
                Ok(Err(error)) => reply(sink, false, Value::Null, Some(&error)).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        _ => unreachable!("git handler received {}", cmd.cmd_type),
    }
}

/// The directory the session works in. The same resolution
/// `remote_host::session_files` uses, so the sheet and the file browser always
/// describe one workspace.
fn workspace_of(session_id: &str) -> Result<String, String> {
    if session_id.is_empty() {
        return Err("A session is required.".to_string());
    }
    let thread = crate::store::find_thread_by_agent_session(session_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "Session workspace is unavailable.".to_string())?;
    crate::agent_bridge::workspace_path_for_thread(&thread.id).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    // The store and the HOME redirect are process-global; the guard is held
    // across the handler's awaits exactly as the sibling business tests do.
    #![allow(clippy::await_holding_lock)]
    use super::*;
    use crate::remote::test_support::{HomeGuard, RecordingSink};
    use crate::store::{CreateThreadInput, CreateWorkspaceInput};
    use std::path::Path;
    use std::sync::atomic::{AtomicI64, Ordering};

    /// The instant the next fixture command commits at, one second after the
    /// one before it.
    ///
    /// `git log --date-order` is only a *total* order when the instants differ:
    /// it breaks a tie between two commits committed in the same second from
    /// the rev set the walk started at, so a fixture that let both commits land
    /// in one second read them in one order here and another on CI. The same
    /// lesson is written up in `git_history::tests`; this fixture inherits it.
    static CLOCK: AtomicI64 = AtomicI64::new(1_600_000_000);

    fn git(dir: &Path, args: &[&str]) {
        let at = CLOCK.fetch_add(1, Ordering::Relaxed);
        let stamp = format!("@{at} +0000");
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_DATE", &stamp)
            .env("GIT_COMMITTER_DATE", &stamp)
            .output()
            .expect("git is on PATH — this crate's own history tests require it too");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// A repository of two commits, built here so the expected picture is a
    /// property of the fixture rather than of whatever checkout the test ran in.
    fn two_commit_repo(dir: &Path) {
        git(dir, &["init", "--initial-branch=main"]);
        git(dir, &["config", "user.email", "reader@example.com"]);
        git(dir, &["config", "user.name", "Reader"]);
        for subject in ["first commit", "second commit"] {
            let name = subject.replace(' ', "-");
            std::fs::write(dir.join(format!("{name}.txt")), format!("{subject}\n")).unwrap();
            git(dir, &["add", "."]);
            git(dir, &["commit", "-m", subject]);
        }
    }

    /// Point a thread at `dir` and return the agent session id the phone would
    /// send, so the handler resolves the workspace from the session and never
    /// from the request.
    fn thread_in(dir: &Path, session_id: &str) -> String {
        let workspace = crate::store::create_workspace(CreateWorkspaceInput {
            name: Some("sheet".into()),
            path: dir.display().to_string(),
            description: None,
            create_directory: Some(false),
        })
        .expect("workspace row");
        crate::store::create_thread(CreateThreadInput {
            mode: "workspace".into(),
            title: Some("sheet".into()),
            workspace_id: Some(workspace.id),
            workspace_path: None,
            workspace_name: None,
            agent_session_id: Some(session_id.to_string()),
        })
        .expect("thread row");
        session_id.to_string()
    }

    fn command(cmd_type: &str, session_id: &str) -> IncomingCmd {
        IncomingCmd {
            cmd_type: cmd_type.into(),
            session_id: session_id.into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn the_git_sheet_reads_the_sessions_workspace_list_and_one_commit() {
        let _home = HomeGuard::new("business-git-sheet-ok");
        crate::store::initialize_app_store().expect("app store");
        let repo = tempfile::tempdir().expect("temp repo");
        two_commit_repo(repo.path());
        let session = thread_in(repo.path(), "sess_git_sheet_ok");

        let sink = RecordingSink::default();
        execute(&command("list_git_commits", &session), &sink).await;
        let listing = sink.ok_data();
        assert_eq!(
            listing["isRepo"], true,
            "the workspace is a repository, so the sheet draws an entry: {listing:?}"
        );
        assert_eq!(
            listing["repoName"].as_str(),
            repo.path().file_name().and_then(|n| n.to_str()),
            "the sheet's title is the repository's own directory name"
        );
        let rows = listing["commits"].as_array().expect("a commits array");
        assert_eq!(
            rows.len(),
            2,
            "the two fixture commits are both on the first page, got {rows:?}"
        );
        assert_eq!(
            rows[0]["subject"], "second commit",
            "newest first: the page walks the log downwards, got {rows:?}"
        );
        assert_eq!(
            rows[1]["subject"], "first commit",
            "the page's second row is the first commit, got {rows:?}"
        );

        // The row's `short` is what a tap asks the detail with, so ask with it:
        // a list that named a commit the detail cannot open would be a dead row.
        let short = rows[1]["short"].as_str().expect("a short id").to_string();
        let mut detail_cmd = command("get_git_commit", &session);
        detail_cmd.git_ref = short.clone();
        let sink = RecordingSink::default();
        execute(&detail_cmd, &sink).await;
        let detail = sink.ok_data();
        assert_eq!(
            detail["short"].as_str(),
            Some(short.as_str()),
            "the detail answers about the commit the row named: {detail:?}"
        );
        let patch = detail["patch"].as_str().expect("a patch");
        assert!(
            patch.contains("first commit"),
            "the patch carries the commit it is about, got: {patch:.300}"
        );
        assert!(
            patch.contains("+first commit"),
            "the patch carries the added line itself, not just the header, got: {patch:.300}"
        );
        assert_eq!(
            detail["truncated"], false,
            "a two-line patch is not cut: {detail:?}"
        );
    }

    /// The two arms that answer without a repository: the list says so in its
    /// own shape, and the detail refuses — neither may reach git and neither may
    /// report success.
    #[tokio::test]
    async fn a_plain_directory_is_a_non_repository_on_both_reads() {
        let _home = HomeGuard::new("business-git-sheet-plain");
        crate::store::initialize_app_store().expect("app store");
        let (_root, plain) = crate::test_support::outside_repo();
        let session = thread_in(&plain, "sess_git_sheet_plain");

        let sink = RecordingSink::default();
        execute(&command("list_git_commits", &session), &sink).await;
        let listing = sink.ok_data();
        assert_eq!(
            listing["isRepo"], false,
            "a plain directory is answered as not a repository: {listing:?}"
        );
        assert_eq!(
            listing["commits"].as_array().map(|rows| rows.len()),
            Some(0),
            "and with no rows, so the sheet draws no entry: {listing:?}"
        );

        let mut detail_cmd = command("get_git_commit", &session);
        detail_cmd.git_ref = "0123456".into();
        let sink = RecordingSink::default();
        execute(&detail_cmd, &sink).await;
        let error = sink.error_text();
        assert!(
            error.contains("not a Git repository") || error.contains("not a repository"),
            "the detail refuses a plain directory by saying so, got: {error}"
        );
    }
}
