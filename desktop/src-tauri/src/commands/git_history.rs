//! The Git log of one conversation's workspace, for this machine's own history
//! view.
//!
//! The read itself lives in `future_host::git_history` — the same module the
//! phone's sheet asks through `remote_host` — because one workspace has one
//! history and two readings of it would drift. What this file owns is only the
//! wiring: the path a thread's history is read in, and how the answer crosses
//! into the webview.
//!
//! Deliberately *not* a diff: `get_git_review` already reports the working tree
//! and the branch delta. This is the log — every commit, as the lanes that
//! produced them.
//!
//! Both commands take the workspace path rather than a thread id: the thread
//! knows its workspace, the caller already has the thread, and passing the path
//! keeps the read free of a second store lookup on every scroll.

/// The commit log of a workspace, as a lane graph.
///
/// `cursor` is what the panel's last page answered with, empty for the first
/// page: the panel appends a page at a time, the same way the phone's sheet does,
/// and both read the one page size the host keeps.
#[tauri::command]
pub async fn get_git_history(
    path: String,
    cursor: Option<String>,
) -> Result<future_host::git_history::GraphListing, crate::AppError> {
    let cursor = cursor.unwrap_or_default();
    future_host::runtime::run_blocking(move || {
        let _request =
            future_host::request_scope::admit().map_err(|e| crate::AppError::from(e.message()))?;
        // The read answers with `future_host::Error`, which `AppError` carries
        // through `From`: the closure's return type converts it, so there is
        // nothing to map and nothing to wrap.
        future_host::git_history::list(&path, &cursor)
    })
    .await?
}

/// One commit's stat and patch, bounded the way the phone's sheet bounds it.
#[tauri::command]
pub async fn get_git_commit(
    path: String,
    sha: String,
) -> Result<future_host::git_history::CommitDetail, crate::AppError> {
    future_host::runtime::run_blocking(move || {
        let _request =
            future_host::request_scope::admit().map_err(|e| crate::AppError::from(e.message()))?;
        future_host::git_history::detail(&path, &sha)
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// A one-commit repository in a directory of its own, and the commit's sha.
    ///
    /// The identity is passed per invocation rather than configured: a fixture
    /// that depended on the machine's `~/.gitconfig` would fail on a CI runner
    /// that has none.
    fn repo(label: &str) -> (PathBuf, String) {
        let dir = std::env::temp_dir().join(format!("futureos-git-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create repo dir");
        git(&dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("notes.txt"), "the first line\n").expect("write a file");
        git(&dir, &["add", "notes.txt"]);
        git(&dir, &["commit", "-q", "-m", "the first commit"]);
        let sha = git(&dir, &["rev-parse", "HEAD"]);
        (dir, sha)
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Coverage Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.com")
            .env("GIT_COMMITTER_NAME", "Coverage Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.com")
            .output()
            .expect("run git");
        // Hoisted: the format arguments of an `assert!` are only evaluated when
        // it fails, so an inline `from_utf8_lossy` is a line no green run ever
        // executes.
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        assert!(output.status.success(), "git {args:?} failed: {stderr}");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// Both wrappers end to end: the log a conversation's workspace answers, and
    /// one commit's patch. The path is the argument, so it is what the
    /// assertions are about — the repository named, its own commit, and the
    /// two refusals a caller can earn (a directory that is not a repository, a
    /// key that is not a commit id).
    #[tokio::test]
    async fn the_history_commands_read_the_repository_the_caller_named() {
        // Both wrappers admit their read through the host's command gate, and
        // the desktop's own stop path closes that gate for the rest of the
        // process. The fixture that exercises the stop holds the same
        // environment lock this guard takes (`HomeGuard`) while it does, so
        // reopening the gate here is serialized against it rather than racing
        // it — without this the case fails whenever that fixture ran first.
        let _home = crate::auth_store::test_support::HomeGuard::new("cmd_git_history");
        future_host::request_scope::reset_for_test();
        let (dir, sha) = repo("history");
        let path = dir.display().to_string();

        let listing = get_git_history(path.clone(), None)
            .await
            .expect("history of a real repository");
        assert!(listing.is_repo, "{listing:?}");
        assert_eq!(
            listing.repo_name,
            dir.file_name()
                .expect("the fixture directory has a name")
                .to_string_lossy(),
            "the name the sheet draws is the repository the caller named"
        );
        assert_eq!(listing.commits.len(), 1, "one commit was written");
        assert!(!listing.truncated, "one commit is one page");
        assert_eq!(
            listing.commits[0].short,
            sha[..7],
            "the row is the commit the fixture made"
        );
        assert_eq!(listing.commits[0].subject, "the first commit");

        let detail = get_git_commit(path.clone(), sha.clone())
            .await
            .expect("the commit's patch");
        assert!(
            detail.patch.contains("the first commit"),
            "the patch is the commit the caller named: {}",
            detail.patch
        );
        assert!(
            detail.patch.contains("the first line"),
            "and its file content: {}",
            detail.patch
        );
        assert_eq!(
            detail.short, sha,
            "the detail is keyed by the commit the caller named"
        );

        // A plain directory is not a repository: the answer says so instead of
        // failing, because the phone draws no entry at all.
        // TMPDIR can itself live in a checkout. Stop Git's upward search
        // above the empty directory rather than reading the enclosing repo.
        let root = tempfile::tempdir().expect("fixture root");
        std::fs::write(root.path().join(".git"), "gitdir: missing\n").expect("discovery boundary");
        let plain = root.path().join("plain");
        std::fs::create_dir(&plain).expect("create plain dir");
        let plain_path = plain.display().to_string();
        let plain_listing = get_git_history(plain_path.clone(), None)
            .await
            .expect("a plain directory answers, it does not fail");
        assert!(!plain_listing.is_repo, "{plain_listing:?}");
        assert!(plain_listing.commits.is_empty(), "{plain_listing:?}");

        // The commit key is validated before anything is read, and a
        // repository that does not hold this machine's commits refuses.
        let bad_key = get_git_commit(path.clone(), "not-a-commit".into())
            .await
            .expect_err("an id that is not hex is refused");
        assert!(bad_key.to_string().contains("not a commit id"), "{bad_key}");
        let not_repo = get_git_commit(plain_path, sha)
            .await
            .expect_err("a plain directory has no commits");
        assert!(
            not_repo.to_string().contains("not a Git repository"),
            "{not_repo}"
        );
    }

    #[test]
    fn async_command_wrappers_reject_malformed_bodies() {
        crate::commands::ipc_harness::assert_all_reject_bodies(
            tauri::generate_handler![get_git_history, get_git_commit],
            &[
                // `cursor` is an `Option`, so a *missing* key is a legitimate
                // `None`; a wrong-typed one is what reaches the last `?`.
                (
                    "get_git_history",
                    serde_json::json!({ "path": "/tmp", "cursor": 7 }),
                ),
                (
                    "get_git_commit",
                    serde_json::json!({ "path": "/tmp", "sha": 7 }),
                ),
            ],
        );
    }
}
