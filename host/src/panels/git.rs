//! Panel directories are Git repositories.
//!
//! A panel's directory is also its workspace, so the modification conversation
//! runs with the panel's own files as its working tree. This module only
//! initialises the repository (with the first commit); the agent commits its
//! own edits from the skill's workflow, leaving a history the user can review.

use std::path::Path;
use std::process::Command;

/// Files a panel owns that must never enter its history.
const GITIGNORE: &str = "data/\n.DS_Store\n";

/// Passed on every command so a user's global Git identity or signing rule can
/// never block a panel commit.
const IDENTITY: [&str; 6] = [
    "-c",
    "user.name=FutureOS",
    "-c",
    "user.email=futureos@local",
    "-c",
    "commit.gpgsign=false",
];

/// Whether `dir` already holds a repository (cheap stat, no process spawn).
pub fn is_repo(dir: &Path) -> bool {
    dir.join(".git").exists()
}

fn git(dir: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(IDENTITY)
        .args(args)
        .output()
        .map_err(|error| format!("git {}: {error}", args.join(" ")))
}

fn failure(action: &str, output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    format!("git {action} failed: {}", stderr.trim())
}

/// Initialise `dir` as a Git repository with an initial commit. Returns `true`
/// when a repository was created, `false` when one already existed — an
/// existing repository is never touched.
pub fn ensure_repo(dir: &Path) -> Result<bool, String> {
    if !dir.is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    if is_repo(dir) {
        return Ok(false);
    }
    let ignore = dir.join(".gitignore");
    if !ignore.exists() {
        std::fs::write(&ignore, GITIGNORE)
            .map_err(|error| format!("{}: {error}", ignore.display()))?;
    }
    let init = git(dir, &["init", "-q"])?;
    if !init.status.success() {
        return Err(failure("init", &init));
    }
    let add = git(dir, &["add", "-A"])?;
    if !add.status.success() {
        return Err(failure("add", &add));
    }
    let commit = git(
        dir,
        &["commit", "-q", "--allow-empty", "-m", "Create panel"],
    )?;
    if !commit.status.success() {
        return Err(failure("commit", &commit));
    }
    Ok(true)
}

/// Commit one path in an existing panel repository. Returns `true` when a commit
/// was created, `false` when the directory is not a repository or the path has
/// no changes. Callers treat a Git failure as non-fatal.
pub fn commit_path(dir: &Path, path: &str, message: &str) -> Result<bool, String> {
    if !is_repo(dir) {
        return Ok(false);
    }
    let add = git(dir, &["add", "--", path])?;
    if !add.status.success() {
        return Err(failure("add", &add));
    }
    let diff = git(dir, &["diff", "--cached", "--quiet", "--", path])?;
    if diff.status.success() {
        return Ok(false);
    }
    let commit = git(dir, &["commit", "-q", "-m", message, "--", path])?;
    if !commit.status.success() {
        return Err(failure("commit", &commit));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialises_once_and_keeps_data_out_of_history() {
        let dir = std::env::temp_dir().join(format!("futureos-panel-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("data")).expect("make panel dir");
        std::fs::write(dir.join("index.html"), "<h1>hi</h1>").expect("write panel");
        std::fs::write(dir.join("data/state.json"), "{}").expect("write data");

        assert!(
            ensure_repo(&dir).expect("init"),
            "first call creates the repo"
        );
        assert!(is_repo(&dir));
        assert!(
            !ensure_repo(&dir).expect("second call"),
            "existing repo stays"
        );

        let log = git(&dir, &["log", "--format=%s"]).expect("git log");
        let log = String::from_utf8_lossy(&log.stdout);
        assert_eq!(log.trim(), "Create panel");
        let tracked = git(&dir, &["ls-files"]).expect("git ls-files");
        let tracked = String::from_utf8_lossy(&tracked.stdout);
        assert!(tracked.contains(".gitignore"), "{tracked}");
        assert!(tracked.contains("index.html"), "{tracked}");
        assert!(
            !tracked.contains("data/"),
            "panel data is ignored: {tracked}"
        );

        // A later metadata edit commits the changed file only when it changed.
        std::fs::write(dir.join("index.html"), "<h1>changed</h1>").expect("edit panel");
        assert!(commit_path(&dir, "index.html", "Update panel").expect("commit"));
        assert!(!commit_path(&dir, "index.html", "Update panel").expect("no-op"));
        let log = git(&dir, &["log", "--format=%s"]).expect("git log");
        let log = String::from_utf8_lossy(&log.stdout);
        assert!(log.lines().any(|line| line == "Update panel"), "{log}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
