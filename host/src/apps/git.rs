//! The apps workspace is one Git repository.
//!
//! All apps share the single workspace at the apps root, with each app in its
//! own subdirectory. Modification conversations run from that root, so its
//! history covers every app; the agent commits its own edits from the skill's
//! workflow, leaving a history the user can review.

use std::path::Path;
use std::process::Command;

/// Files the workspace owns that must never enter its history. `data/` has no
/// leading slash, so Git ignores every app's `data/` directory too.
const GITIGNORE: &str =
    "data/\n.DS_Store\n.runtime/\n.state/\nlogs/\napps.json\npackage.json\n*.log\n";

/// Passed on every command so a user's global Git identity or signing rule can
/// never block a app commit.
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

/// Remove legacy per-app `.git` directories under `dir` before creating the
/// one shared root repository. Their history is folded into the root's initial
/// commit from the current working tree, so nested repositories cannot turn
/// app directories into gitlinks.
fn remove_legacy_nested_repos(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() || !path.join("app.json").is_file() {
            continue;
        }
        let nested = path.join(".git");
        if nested.is_dir() {
            if let Err(error) = std::fs::remove_dir_all(&nested) {
                tracing::warn!(
                    event = "app_legacy_git_cleanup_failed",
                    path = %nested.display(),
                    %error,
                    "FutureOS: could not remove a legacy app Git directory"
                );
            }
        } else if nested.is_file() {
            let _ = std::fs::remove_file(&nested);
        }
    }
}

/// Initialise `dir` as the shared Git repository with an initial commit.
/// Returns `true` when a repository was created, `false` when one already
/// existed — an existing repository is never touched.
pub fn ensure_repo(dir: &Path) -> Result<bool, String> {
    if !dir.is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    if is_repo(dir) {
        return Ok(false);
    }
    remove_legacy_nested_repos(dir);
    let ignore = dir.join(".gitignore");
    if !ignore.exists() {
        std::fs::write(&ignore, GITIGNORE)
            .map_err(|error| format!("{}: {error}", ignore.display()))?;
    }
    // The Android/TV dulwich git shim parses `commit` with an argparse that
    // rejects `-q`, `--allow-empty` and `--` (it accepts no pathspec at all),
    // so use the flags both it and standard Git understand.
    let init = git(dir, &["init"])?;
    if !init.status.success() {
        return Err(failure("init", &init));
    }
    let add = git(dir, &["add", "-A"])?;
    if !add.status.success() {
        return Err(failure("add", &add));
    }
    // `.gitignore` was just created, so there is always something to commit.
    let commit = git(dir, &["commit", "-m", "Create app"])?;
    if !commit.status.success() {
        return Err(failure("commit", &commit));
    }
    Ok(true)
}

/// Commit paths in an existing workspace repository. Returns `true` when a
/// commit was created, `false` when the directory is not a repository or the
/// paths have no changes. Callers treat a Git failure as non-fatal.
pub fn commit_paths(dir: &Path, paths: &[&str], message: &str) -> Result<bool, String> {
    if !is_repo(dir) || paths.is_empty() {
        return Ok(false);
    }
    // Paths on every command are app ids, so the `--` separator is not needed
    // and is rejected by the TV's dulwich git shim.
    let mut add_args = vec!["add", "-A"];
    add_args.extend_from_slice(paths);
    let add = git(dir, &add_args)?;
    if !add.status.success() {
        return Err(failure("add", &add));
    }
    let mut diff_args = vec!["diff", "--cached", "--quiet"];
    diff_args.extend_from_slice(paths);
    let diff = git(dir, &diff_args)?;
    if diff.status.success() {
        return Ok(false);
    }
    // The dulwich shim's `commit` accepts only `-m`/`--message` (no `-q`, no
    // pathspec), so commit the index we just staged. This differs from
    // `commit -- <paths>` only if the caller had other content already staged:
    // that content joins this commit too. All callers stage and commit one app
    // right after another, so the index holds only these paths.
    let commit_args = ["commit", "-m", message];
    let commit = git(dir, &commit_args)?;
    if !commit.status.success() {
        return Err(failure("commit", &commit));
    }
    Ok(true)
}

/// Commit one path in an existing workspace repository.
pub fn commit_path(dir: &Path, path: &str, message: &str) -> Result<bool, String> {
    commit_paths(dir, &[path], message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialises_once_and_keeps_data_out_of_history() {
        let dir = std::env::temp_dir().join(format!("futureos-app-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("data")).expect("make app dir");
        std::fs::write(dir.join("index.html"), "<h1>hi</h1>").expect("write app");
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
        assert_eq!(log.trim(), "Create app");
        let tracked = git(&dir, &["ls-files"]).expect("git ls-files");
        let tracked = String::from_utf8_lossy(&tracked.stdout);
        assert!(tracked.contains(".gitignore"), "{tracked}");
        assert!(tracked.contains("index.html"), "{tracked}");
        assert!(!tracked.contains("data/"), "app data is ignored: {tracked}");

        // A later metadata edit commits the changed file only when it changed.
        std::fs::write(dir.join("index.html"), "<h1>changed</h1>").expect("edit app");
        assert!(commit_path(&dir, "index.html", "Update app").expect("commit"));
        assert!(!commit_path(&dir, "index.html", "Update app").expect("no-op"));
        let log = git(&dir, &["log", "--format=%s"]).expect("git log");
        let log = String::from_utf8_lossy(&log.stdout);
        assert!(log.lines().any(|line| line == "Update app"), "{log}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The TV's dulwich shim rejects `-q` and `--` as unrecognized arguments
    /// (its `commit` argparse takes no pathspec either). A strict wrapper on
    /// PATH proves every workspace Git call avoids them.
    #[cfg(unix)]
    #[test]
    fn works_with_a_git_shim_that_rejects_q_and_double_dash() {
        if crate::test_support::reexec_test() {
            return;
        }
        use std::os::unix::fs::PermissionsExt;

        let real_git = Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .expect("locate real git");
        assert!(real_git.status.success(), "git must be on PATH");
        let real_git = String::from_utf8(real_git.stdout)
            .expect("git path is utf-8")
            .trim()
            .to_owned();

        let dir =
            std::env::temp_dir().join(format!("futureos-app-git-shim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).expect("make shim dir");
        let shim = bin.join("git");
        std::fs::write(
            &shim,
            format!(
                "#!/bin/sh\n\
                 for arg in \"$@\"; do\n\
                   case \"$arg\" in\n\
                     -q|--) echo \"git: error: unrecognized arguments: $arg\" >&2; exit 2;;\n\
                   esac\n\
                 done\n\
                 exec {real_git} \"$@\"\n"
            ),
        )
        .expect("write shim");
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755))
            .expect("chmod shim");

        let repo = dir.join("apps");
        std::fs::create_dir_all(repo.join("demo/data")).expect("make app dir");
        std::fs::write(repo.join("demo/index.html"), "<h1>one</h1>").expect("write app");
        std::fs::write(repo.join("demo/data/state.json"), "{}").expect("write data");

        let prev_path = std::env::var("PATH").unwrap_or_default();
        let path = format!("{}:{prev_path}", bin.display());
        let _path = crate::test_support::EnvGuard::set("PATH", std::ffi::OsStr::new(&path));

        assert!(ensure_repo(&repo).expect("init through shim"));
        std::fs::write(repo.join("demo/index.html"), "<h1>two</h1>").expect("edit app");
        assert!(
            commit_path(&repo, "demo", "Update app").expect("commit through shim"),
            "changed app commits"
        );
        assert!(
            !commit_path(&repo, "demo", "Update app").expect("no-op through shim"),
            "unchanged app is a no-op"
        );

        let log = git(&repo, &["log", "--format=%s"]).expect("git log");
        let log = String::from_utf8_lossy(&log.stdout);
        assert!(log.lines().any(|line| line == "Update app"), "{log}");
        assert!(log.lines().any(|line| line == "Create app"), "{log}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folds_legacy_per_app_repositories_into_the_shared_root() {
        let dir =
            std::env::temp_dir().join(format!("futureos-app-git-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = dir.join("demo");
        std::fs::create_dir_all(app.join(".git")).expect("legacy git dir");
        std::fs::write(app.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(app.join("app.json"), r#"{"id":"demo","title":"Demo"}"#).unwrap();

        assert!(ensure_repo(&dir).expect("init"));
        assert!(
            !app.join(".git").exists(),
            "legacy nested repo should be removed"
        );
        let tracked = git(&dir, &["ls-files"]).expect("git ls-files");
        let tracked = String::from_utf8_lossy(&tracked.stdout);
        assert!(tracked.contains("demo/app.json"), "{tracked}");
        assert!(tracked.contains(".gitignore"), "{tracked}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
