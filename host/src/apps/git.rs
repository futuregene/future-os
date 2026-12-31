//! The apps workspace is one Git repository.
//!
//! All apps share the single workspace at the apps root, with each app in its
//! own subdirectory. Modification conversations run from that root, so its
//! history covers every app; the agent commits its own edits from the skill's
//! workflow, leaving a history the user can review.

use std::collections::HashSet;
use std::path::Path;
use std::process::Command;

use crate::proc::NoWindow;
use serde::{Deserialize, Serialize};

/// Files the workspace owns that must never enter its history. `data/` has no
/// leading slash, so Git ignores every app's `data/` directory too.
const GITIGNORE: &str =
    "data/\n.DS_Store\n.runtime/\n.state/\nlogs/\napps.json\npackage.json\n*.log\n";

/// Passed on every command so a user's global Git identity or signing rule can
/// never block a app commit.
const IDENTITY: [&str; 10] = [
    "-c",
    "user.name=FutureOS",
    "-c",
    "user.email=futureos@local",
    "-c",
    "commit.gpgsign=false",
    // Paths with non-ASCII characters (Chinese filenames, for example) print
    // as raw UTF-8 instead of octal-quoted escapes in ls-tree/ls-files/diff.
    "-c",
    "core.quotepath=false",
    // Store and restore files byte-for-byte: a Windows global core.autocrlf
    // would otherwise rewrite LF files to CRLF on checkout, so a rollback
    // would not match the bytes originally committed.
    "-c",
    "core.autocrlf=false",
];

/// Commits returned by `future app history` when the caller gives no limit.
pub const DEFAULT_HISTORY_LIMIT: usize = 20;

/// Whether `dir` already holds a repository (cheap stat, no process spawn).
pub fn is_repo(dir: &Path) -> bool {
    dir.join(".git").exists()
}

fn git(dir: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    Command::new("git")
        .no_window()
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

/// One commit that touched an app's subdirectory, as `future app history`
/// reports it. `time` is the author date in strict ISO 8601 form.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AppCommit {
    pub sha: String,
    pub short_sha: String,
    pub time: String,
    pub author: String,
    pub subject: String,
    pub body: String,
}

/// One file the rollback changes, relative to the workspace repository.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RollbackChange {
    pub path: String,
    /// `added`, `modified`, `deleted` or `changed`.
    pub status: String,
}

/// The result of planning (or applying) a rollback of one app's tracked
/// files to an earlier commit. Applying records one new forward commit and
/// never rewrites history.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RollbackReport {
    pub app_id: String,
    pub target: String,
    pub target_short: String,
    pub target_subject: String,
    pub target_time: String,
    pub current: String,
    /// The new forward commit created by an applied rollback.
    pub commit: Option<String>,
    pub files: Vec<RollbackChange>,
    pub applied: bool,
}

fn check_app_workspace(dir: &Path, id: &str) -> Result<(), String> {
    if !super::manifest::valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    if !is_repo(dir) {
        return Err(format!(
            "{} is not a Git repository; the apps workspace has no history yet",
            dir.display()
        ));
    }
    if !super::manifest::app_dir(dir, id).is_dir() {
        return Err(format!("app {id} does not exist"));
    }
    Ok(())
}

fn text(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// List commits that touched `id/` in the shared workspace repository,
/// newest first, capped at `limit`.
pub fn history(dir: &Path, id: &str, limit: usize) -> Result<Vec<AppCommit>, String> {
    check_app_workspace(dir, id)?;
    if limit == 0 {
        return Err("history limit must be at least 1".to_string());
    }
    let pathspec = format!("{id}/");
    let count = limit.to_string();
    let format = "--format=%H%x1f%h%x1f%aI%x1f%an%x1f%s%x1f%b%x1e";
    let output = git(dir, &["log", "-n", &count, format, &pathspec])?;
    if !output.status.success() {
        return Err(failure("log", &output));
    }
    Ok(parse_history(&text(&output)))
}

fn parse_history(raw: &str) -> Vec<AppCommit> {
    raw.split('\x1e')
        .filter_map(|record| {
            let record = record.trim_matches(|c| c == '\n' || c == '\r');
            if record.is_empty() {
                return None;
            }
            let mut fields = record.splitn(6, '\x1f');
            let sha = fields.next()?.trim().to_string();
            let short_sha = fields.next()?.trim().to_string();
            let time = fields.next()?.trim().to_string();
            let author = fields.next()?.trim().to_string();
            let subject = fields.next()?.trim().to_string();
            let body = fields.next().unwrap_or("").trim().to_string();
            Some(AppCommit {
                sha,
                short_sha,
                time,
                author,
                subject,
                body,
            })
        })
        .collect()
}

fn resolve_commit(dir: &Path, commit: &str) -> Result<String, String> {
    let trimmed = commit.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return Err(format!("invalid commit {commit:?}"));
    }
    // The suffix forces the object to be a commit rather than a tree, blob
    // or arbitrary ref name.
    let spec = format!("{trimmed}^{{commit}}");
    let output = git(dir, &["rev-parse", "--verify", &spec])?;
    if !output.status.success() {
        return Err(format!(
            "commit {trimmed:?} is not a valid commit in the apps repository"
        ));
    }
    let sha = text(&output).trim().to_string();
    if sha.is_empty() {
        return Err(format!(
            "commit {trimmed:?} is not a valid commit in the apps repository"
        ));
    }
    Ok(sha)
}

fn tree_paths(dir: &Path, commit: &str, pathspec: &str) -> Result<Vec<String>, String> {
    let output = git(dir, &["ls-tree", "-r", "--name-only", commit, pathspec])?;
    if !output.status.success() {
        return Err(failure("ls-tree", &output));
    }
    Ok(text(&output)
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

fn tracked_paths(dir: &Path, pathspec: &str) -> Result<Vec<String>, String> {
    let output = git(dir, &["ls-files", pathspec])?;
    if !output.status.success() {
        return Err(failure("ls-files", &output));
    }
    Ok(text(&output)
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

fn diff_changes(
    dir: &Path,
    from: &str,
    to: &str,
    pathspec: &str,
) -> Result<Vec<RollbackChange>, String> {
    // Disable rename detection so every line names one path; the status is
    // the git name-status letter mapped to a word.
    let output = git(
        dir,
        &[
            "-c",
            "diff.renames=false",
            "diff",
            "--name-status",
            from,
            to,
            pathspec,
        ],
    )?;
    if !output.status.success() {
        return Err(failure("diff", &output));
    }
    let mut changes = Vec::new();
    for line in text(&output).lines() {
        if line.is_empty() {
            continue;
        }
        let Some((code, path)) = line.split_once('\t') else {
            continue;
        };
        let status = match code.chars().next() {
            Some('A') => "added",
            Some('M' | 'T') => "modified",
            Some('D') => "deleted",
            _ => "changed",
        };
        changes.push(RollbackChange {
            path: path.to_string(),
            status: status.to_string(),
        });
    }
    Ok(changes)
}

fn remove_empty_parents(dir: &Path, id: &str, path: &str) {
    let mut current = Path::new(path).parent();
    while let Some(parent) = current {
        if parent.as_os_str().is_empty() || parent == Path::new(id) {
            break;
        }
        let full = dir.join(parent);
        if std::fs::remove_dir(&full).is_err() {
            break;
        }
        current = parent.parent();
    }
}

/// Make the working tree and index hold exactly the tracked files of
/// `pathspec` at `commit`, deleting tracked files absent from that commit.
/// Untracked files (including ignored `data/`) are left alone.
fn restore_subtree(
    dir: &Path,
    commit: &str,
    pathspec: &str,
    wanted: &[String],
) -> Result<(), String> {
    let before = tracked_paths(dir, pathspec)?;
    let wanted_set: HashSet<&str> = wanted.iter().map(String::as_str).collect();
    let extra: Vec<&str> = before
        .iter()
        .map(String::as_str)
        .filter(|path| !wanted_set.contains(path))
        .collect();

    // `checkout <commit> <pathspec>` stages and restores every file that
    // exists in the target subtree. Avoid `--`: the TV's dulwich git shim
    // rejects the separator.
    let checkout = git(dir, &["checkout", commit, pathspec])?;
    if !checkout.status.success() {
        return Err(failure("checkout", &checkout));
    }
    if !extra.is_empty() {
        for path in &extra {
            let full = dir.join(path);
            if full.is_file() {
                std::fs::remove_file(&full)
                    .map_err(|error| format!("{}: {error}", full.display()))?;
            }
            remove_empty_parents(dir, pathspec.trim_end_matches('/'), path);
        }
        // Stage the deletions explicitly so the index matches the restored
        // subtree; only these paths are touched.
        let mut add_args = vec!["add", "-A"];
        add_args.extend_from_slice(&extra);
        let add = git(dir, &add_args)?;
        if !add.status.success() {
            return Err(failure("add", &add));
        }
    }
    Ok(())
}

/// Restore the tracked files under `id/` to their state at `commit`.
///
/// With `apply = false` this is a dry run: it validates everything and
/// returns the files that would change without touching the working tree.
/// With `apply = true` it restores the files and records one new forward
/// commit containing only `id/` paths. Other apps' files (and their staged or
/// unstaged changes) are never part of that commit, `data/` stays untracked
/// and `.gitignore` rules continue to apply. History is never rewritten.
pub fn rollback(dir: &Path, id: &str, commit: &str, apply: bool) -> Result<RollbackReport, String> {
    check_app_workspace(dir, id)?;
    let target = resolve_commit(dir, commit)?;
    let pathspec = format!("{id}/");
    let target_paths = tree_paths(dir, &target, &pathspec)?;
    if target_paths.is_empty() {
        return Err(format!(
            "commit {} does not contain app {id}",
            &target[..target.len().min(7)]
        ));
    }

    let head = git(dir, &["rev-parse", "--verify", "HEAD"])?;
    if !head.status.success() {
        return Err(failure("rev-parse", &head));
    }
    let current = text(&head).trim().to_string();

    let info = git(dir, &["log", "-1", "--format=%s%x1f%aI", &target])?;
    if !info.status.success() {
        return Err(failure("log", &info));
    }
    let info = text(&info);
    let (target_subject, target_time) = info
        .trim_end()
        .split_once('\x1f')
        .map(|(subject, time)| (subject.to_string(), time.to_string()))
        .unwrap_or_default();

    let status = git(dir, &["status", "--porcelain", &pathspec])?;
    if !status.status.success() {
        return Err(failure("status", &status));
    }
    // Ignore untracked (`??`) files: they are not part of the rollback and
    // survive it. Any tracked modification or staged change under the app
    // would be overwritten, so refuse before touching anything.
    let dirty = text(&status)
        .lines()
        .any(|line| !line.is_empty() && !line.starts_with("??"));
    if dirty {
        return Err(format!(
            "app {id} has uncommitted changes; commit or discard them before rolling back"
        ));
    }

    let current_paths = tracked_paths(dir, &pathspec)?;
    let current_set: HashSet<&str> = current_paths.iter().map(String::as_str).collect();
    for path in &target_paths {
        if !current_set.contains(path.as_str()) && dir.join(path).exists() {
            return Err(format!(
                "untracked file {path} would be overwritten by rollback"
            ));
        }
    }

    let files = diff_changes(dir, &current, &target, &pathspec)?;
    let mut report = RollbackReport {
        app_id: id.to_string(),
        target_short: target[..target.len().min(7)].to_string(),
        target: target.clone(),
        target_subject,
        target_time,
        current: current.clone(),
        commit: None,
        files,
        applied: false,
    };
    if !apply || report.files.is_empty() {
        return Ok(report);
    }

    restore_subtree(dir, &target, &pathspec, &target_paths)?;

    // Commit exactly the app's paths, passing them as an explicit pathspec:
    // standard Git then records only these paths and leaves other apps'
    // staged and unstaged work in place. The TV's dulwich git shim accepts
    // no pathspec on `commit`, so fall back to the staged index (which
    // restore_subtree just made match the target subtree).
    let target_set: HashSet<&str> = target_paths.iter().map(String::as_str).collect();
    let mut commit_paths: Vec<&str> = target_paths.iter().map(String::as_str).collect();
    commit_paths.extend(
        current_paths
            .iter()
            .map(String::as_str)
            .filter(|path| !target_set.contains(path)),
    );
    let message = format!("app({id}): rollback to {}", report.target_short);
    let mut args = vec!["commit", "-m", message.as_str()];
    args.extend(commit_paths.iter().copied());
    let committed = git(dir, &args)?;
    let committed = if committed.status.success() {
        committed
    } else {
        let fallback = git(dir, &["commit", "-m", message.as_str()])?;
        if !fallback.status.success() {
            // Leave the app exactly as it was before the failed commit.
            let _ = restore_subtree(dir, &current, &pathspec, &current_paths);
            return Err(failure("commit", &fallback));
        }
        fallback
    };
    let _ = committed;

    let new_head = git(dir, &["rev-parse", "--verify", "HEAD"])?;
    if new_head.status.success() {
        report.commit = Some(text(&new_head).trim().to_string());
    }
    report.applied = true;
    Ok(report)
}

fn git_blob(dir: &Path, commit: &str, path: &str) -> Option<Vec<u8>> {
    let output = git(dir, &["show", &format!("{commit}:{path}")]).ok()?;
    output.status.success().then_some(output.stdout)
}

fn inline_attribute_assets(html: &str, files: &[(String, String)]) -> String {
    fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
        let lower = tag.to_ascii_lowercase();
        let needle = format!("{name}=\"");
        let start = lower.find(&needle)? + needle.len();
        tag[start..].find('"').map(|end| &tag[start..start + end])
    }
    fn lookup<'a>(files: &'a [(String, String)], path: &str) -> Option<&'a str> {
        let path = path.trim_start_matches("./").trim_start_matches('/');
        files
            .iter()
            .find(|(name, _)| name == path)
            .map(|(_, content)| content.as_str())
    }
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut cursor = 0;
    while let Some(offset) = lower[cursor..].find('<') {
        let start = cursor + offset;
        out.push_str(&html[cursor..start]);
        if lower[start..].starts_with("<link") {
            if let Some(rel_end) = lower[start..].find('>') {
                let end = start + rel_end + 1;
                let tag = &html[start..end];
                if lower[start..end].contains("stylesheet") {
                    if let Some(href) = attr(tag, "href") {
                        if let Some(content) = lookup(files, href) {
                            out.push_str(&format!(
                                "<style data-preview-source=\"{href}\">{content}</style>"
                            ));
                            cursor = end;
                            continue;
                        }
                    }
                }
                out.push_str(tag);
                cursor = end;
                continue;
            }
        }
        if lower[start..].starts_with("<script") {
            if let Some(open_rel) = lower[start..].find('>') {
                let open_end = start + open_rel + 1;
                if let Some(close_rel) = lower[open_end..].find("</script>") {
                    let close_end = open_end + close_rel + "</script>".len();
                    let open = &html[start..open_end];
                    if let Some(src) = attr(open, "src") {
                        if let Some(content) = lookup(files, src) {
                            let is_module = lower[start..open_end].contains("module");
                            out.push_str(&format!(
                                "<script{} data-preview-source=\"{src}\">{content}</script>",
                                if is_module { " type=\"module\"" } else { "" }
                            ));
                            cursor = close_end;
                            continue;
                        }
                    }
                    out.push_str(&html[start..close_end]);
                    cursor = close_end;
                    continue;
                }
            }
        }
        out.push('<');
        cursor = start + 1;
    }
    out.push_str(&html[cursor..]);
    out
}

/// Render an app's page at a historical commit as one self-contained HTML
/// document for the history dialog's live preview. Local stylesheets and
/// scripts are inlined; images and other binary assets keep their paths and
/// are best-effort. The working tree is never touched.
pub fn preview_document(dir: &Path, id: &str, commit: &str) -> Result<String, String> {
    check_app_workspace(dir, id)?;
    let target = resolve_commit(dir, commit)?;
    let manifest_raw = git_blob(dir, &target, &format!("{id}/app.json")).ok_or_else(|| {
        format!(
            "commit {} has no app.json for {id}",
            &target[..target.len().min(7)]
        )
    })?;
    let manifest: serde_json::Value = serde_json::from_slice(&manifest_raw)
        .map_err(|error| format!("historical app.json is invalid: {error}"))?;
    let entry = manifest
        .get("entry")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("index.html")
        .trim_start_matches("./")
        .to_string();
    let html_bytes = git_blob(dir, &target, &format!("{id}/{entry}"))
        .ok_or_else(|| format!("entry {entry:?} is missing at that commit"))?;
    let html = String::from_utf8_lossy(&html_bytes).into_owned();
    let paths = tree_paths(dir, &target, &format!("{id}/"))?;
    let mut files: Vec<(String, String)> = Vec::new();
    for path in paths {
        let relative = path
            .strip_prefix(&format!("{id}/"))
            .unwrap_or(&path)
            .to_string();
        let is_asset = [".css", ".js", ".mjs", ".html"]
            .iter()
            .any(|ext| relative.ends_with(ext));
        if !is_asset {
            continue;
        }
        if let Some(bytes) = git_blob(dir, &target, &path) {
            files.push((relative, String::from_utf8_lossy(&bytes).into_owned()));
        }
    }
    // `_shared/...` assets live at the workspace root, not inside the app.
    let shared_paths = tree_paths(dir, &target, "shared/").unwrap_or_default();
    for path in shared_paths {
        if !path.ends_with(".js") && !path.ends_with(".css") {
            continue;
        }
        if let Some(bytes) = git_blob(dir, &target, &path) {
            files.push((
                format!("_shared/{}", path.trim_start_matches("shared/")),
                String::from_utf8_lossy(&bytes).into_owned(),
            ));
        }
    }
    Ok(inline_attribute_assets(&html, &files))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_document_inlines_historical_styles_and_scripts() {
        let dir = temp_repo("preview-doc");
        let app = dir.join("demo");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("app.json"), r#"{"id":"demo","title":"Demo"}"#).unwrap();
        std::fs::write(
            app.join("index.html"),
            r#"<html><head><link rel="stylesheet" href="./style.css"></head><body><script src="./app.js"></script></body></html>"#,
        )
        .unwrap();
        std::fs::write(app.join("style.css"), "body{color:red}").unwrap();
        std::fs::write(app.join("app.js"), "console.log('v1')").unwrap();
        assert!(ensure_repo(&dir).unwrap());
        std::fs::write(app.join("style.css"), "body{color:blue}").unwrap();
        assert!(commit_paths(&dir, &["demo"], "Change colour").unwrap());
        let html = preview_document(&dir, "demo", "HEAD").unwrap();
        assert!(html.contains("body{color:blue}"));
        assert!(html.contains("console.log('v1')"));
        assert!(!html.contains("<link"));
        assert!(!html.contains("<script src"));
        assert!(html.contains("data-preview-source=\"./style.css\""));
    }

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

    fn temp_repo(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("futureos-app-git-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("make temp repo");
        dir
    }

    fn write_file(dir: &Path, rel: &str, contents: &str) {
        let full = dir.join(rel);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).expect("make parent");
        }
        std::fs::write(full, contents).expect("write file");
    }

    fn read_file(dir: &Path, rel: &str) -> String {
        std::fs::read_to_string(dir.join(rel)).expect("read file")
    }

    fn head_sha(dir: &Path) -> String {
        let out = git(dir, &["rev-parse", "HEAD"]).expect("rev-parse");
        assert!(out.status.success(), "rev-parse HEAD failed");
        text(&out).trim().to_string()
    }

    #[test]
    fn history_lists_only_commits_touching_the_app() {
        let dir = temp_repo("history");
        write_file(&dir, "demo/index.html", "<h1>one</h1>");
        write_file(&dir, "demo/中文 文件.txt", "一");
        write_file(&dir, "other/app.js", "one");
        assert!(ensure_repo(&dir).expect("init"));
        let initial = head_sha(&dir);

        write_file(&dir, "demo/index.html", "<h1>two</h1>");
        write_file(&dir, "demo/中文 文件.txt", "二");
        assert!(commit_path(&dir, "demo", "app(demo): 更新 中文").expect("commit demo"));
        let demo_commit = head_sha(&dir);
        assert_ne!(demo_commit, initial);

        write_file(&dir, "other/app.js", "two");
        assert!(commit_path(&dir, "other", "app(other): change").expect("commit other"));

        let commits = history(&dir, "demo", 10).expect("history");
        assert_eq!(commits.len(), 2, "only commits touching demo/: {commits:?}");
        assert_eq!(commits[0].sha, demo_commit);
        assert_eq!(commits[0].subject, "app(demo): 更新 中文");
        assert_eq!(commits[0].author, "FutureOS");
        assert!(!commits[0].time.is_empty());
        assert_eq!(commits[0].short_sha, demo_commit[..7]);
        assert_eq!(commits[1].sha, initial);
        assert_eq!(commits[1].subject, "Create app");

        let limited = history(&dir, "demo", 1).expect("limited history");
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].sha, demo_commit);

        assert!(history(&dir, "missing", 5)
            .unwrap_err()
            .contains("does not exist"));
        assert!(history(&dir, "Bad_ID", 5)
            .unwrap_err()
            .contains("invalid app id"));
        assert!(history(&dir, "demo", 0).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rollback_dry_run_and_apply_restore_only_the_target_app() {
        let dir = temp_repo("rollback");
        write_file(&dir, "demo/index.html", "<h1>v1</h1>");
        write_file(&dir, "demo/old.txt", "old");
        write_file(&dir, "demo/中文 文件.txt", "v1");
        write_file(&dir, "demo/data/state.json", "{\"kept\":true}");
        write_file(&dir, "other/app.js", "o1");
        assert!(ensure_repo(&dir).expect("init"));
        let v1 = head_sha(&dir);

        write_file(&dir, "demo/index.html", "<h1>v2</h1>");
        write_file(&dir, "demo/extra.js", "extra");
        write_file(&dir, "demo/中文 文件.txt", "v2");
        std::fs::remove_file(dir.join("demo/old.txt")).expect("remove old");
        write_file(&dir, "demo/data/state.json", "{\"kept\":2}");
        assert!(commit_path(&dir, "demo", "app(demo): v2").expect("commit v2"));
        let v2 = head_sha(&dir);

        // A staged change in another app must survive and stay out of the
        // rollback commit.
        write_file(&dir, "other/app.js", "o3");
        let add = git(&dir, &["add", "other/app.js"]).expect("stage other");
        assert!(add.status.success());
        write_file(&dir, "other/untracked.txt", "keep");

        let dry = rollback(&dir, "demo", &v1, false).expect("dry run");
        assert!(!dry.applied);
        assert!(dry.commit.is_none());
        assert_eq!(dry.target, v1);
        assert_eq!(dry.target_subject, "Create app");
        let statuses: std::collections::HashMap<&str, &str> = dry
            .files
            .iter()
            .map(|change| (change.path.as_str(), change.status.as_str()))
            .collect();
        assert_eq!(statuses.get("demo/index.html"), Some(&"modified"));
        assert_eq!(statuses.get("demo/old.txt"), Some(&"added"));
        assert_eq!(statuses.get("demo/extra.js"), Some(&"deleted"));
        assert_eq!(statuses.get("demo/中文 文件.txt"), Some(&"modified"));
        assert_eq!(read_file(&dir, "demo/index.html"), "<h1>v2</h1>");
        assert!(dir.join("demo/extra.js").is_file());

        let report = rollback(&dir, "demo", &v1, true).expect("apply");
        assert!(report.applied);
        let commit = report.commit.expect("new commit");
        assert_ne!(commit, v2);
        assert_eq!(read_file(&dir, "demo/index.html"), "<h1>v1</h1>");
        assert_eq!(read_file(&dir, "demo/old.txt"), "old");
        assert_eq!(read_file(&dir, "demo/中文 文件.txt"), "v1");
        assert!(!dir.join("demo/extra.js").exists());
        assert_eq!(
            read_file(&dir, "demo/data/state.json"),
            "{\"kept\":2}",
            "data/ is untouched by rollback"
        );
        assert_eq!(read_file(&dir, "other/app.js"), "o3");
        assert_eq!(read_file(&dir, "other/untracked.txt"), "keep");

        // The rollback commit is a new forward commit whose parent is the
        // previous HEAD and whose diff touches only demo/.
        let parent = git(&dir, &["rev-parse", &format!("{commit}^")]).expect("parent");
        assert!(parent.status.success());
        assert_eq!(text(&parent).trim(), v2);
        let changed = git(&dir, &["diff", "--name-only", &v2, &commit]).expect("diff");
        assert!(changed.status.success());
        let changed = text(&changed);
        assert!(!changed.trim().is_empty(), "rollback commit has changes");
        for path in changed.lines() {
            assert!(path.starts_with("demo/"), "only demo/ in rollback: {path}");
        }
        let subject = git(&dir, &["log", "-1", "--format=%s", &commit]).expect("subject");
        assert_eq!(
            text(&subject).trim(),
            format!("app(demo): rollback to {}", &v1[..7])
        );

        // The staged change in the other app is still staged.
        let status = git(&dir, &["status", "--porcelain"]).expect("status");
        let status = text(&status);
        assert!(status.contains("M  other/app.js"), "{status}");
        assert!(status.contains("?? other/untracked.txt"), "{status}");
        assert!(!status.contains("demo/"), "{status}");

        // data/ is still ignored and untracked.
        let tracked = git(&dir, &["ls-files", "demo/data"]).expect("ls-files");
        assert!(text(&tracked).trim().is_empty());

        let commits = history(&dir, "demo", 10).expect("history after rollback");
        assert_eq!(commits[0].sha, commit);
        assert_eq!(commits.len(), 3);

        // Rolling back to the same content is a no-op (no new commit).
        let again = rollback(&dir, "demo", &v1, true).expect("no-op rollback");
        assert!(!again.applied);
        assert!(again.commit.is_none());
        assert!(again.files.is_empty());
        assert_eq!(head_sha(&dir), commit);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rollback_restores_bytes_even_with_autocrlf_enabled() {
        let dir = temp_repo("rollback-autocrlf");
        write_file(&dir, "demo/index.html", "line one\nline two\n");
        assert!(ensure_repo(&dir).expect("init"));
        let v1 = head_sha(&dir);
        // Simulate a Windows global core.autocrlf=true in the repository
        // config: checkout must still restore the committed LF bytes.
        let config = git(&dir, &["config", "core.autocrlf", "true"]).expect("config");
        assert!(config.status.success());
        let original = std::fs::read(dir.join("demo/index.html")).expect("read original");

        write_file(&dir, "demo/index.html", "<h1>v2</h1>\n");
        assert!(commit_path(&dir, "demo", "app(demo): v2").expect("commit v2"));
        let report = rollback(&dir, "demo", &v1, true).expect("rollback");
        assert!(report.applied);
        let restored = std::fs::read(dir.join("demo/index.html")).expect("read restored");
        assert_eq!(restored, original);
        assert!(!restored.contains(&b'\r'), "no CRLF conversion on restore");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rollback_validates_and_leaves_the_tree_untouched_on_errors() {
        let dir = temp_repo("rollback-errors");
        write_file(&dir, "demo/index.html", "<h1>v1</h1>");
        write_file(&dir, "demo/old.txt", "old");
        write_file(&dir, "other/app.js", "o1");
        assert!(ensure_repo(&dir).expect("init"));
        let v1 = head_sha(&dir);

        write_file(&dir, "demo/index.html", "<h1>v2</h1>");
        assert!(commit_path(&dir, "demo", "app(demo): v2").expect("commit v2"));
        let v2 = head_sha(&dir);

        let before = read_file(&dir, "demo/index.html");
        let error = rollback(&dir, "demo", "not-a-commit", true).unwrap_err();
        assert!(error.contains("not a valid commit"), "{error}");
        let error = rollback(&dir, "demo", "--bad", true).unwrap_err();
        assert!(error.contains("invalid commit"), "{error}");
        assert_eq!(read_file(&dir, "demo/index.html"), before);
        assert_eq!(head_sha(&dir), v2);

        // A commit that does not contain the app directory at all.
        assert!(!commit_path(&dir, "demo", "app(demo): noop").expect("noop"));
        let no_app = git(&dir, &["rm", "-r", "demo"]).expect("git rm demo");
        assert!(no_app.status.success());
        let commit = git(&dir, &["commit", "-m", "Remove demo"]).expect("commit remove");
        assert!(commit.status.success());
        // Recreate the app directory (untracked in this commit) so the error
        // names the missing subtree rather than a missing app directory.
        write_file(&dir, "demo/index.html", "<h1>recreated</h1>");
        let error = rollback(&dir, "demo", &head_sha(&dir), true).unwrap_err();
        assert!(error.contains("does not contain app demo"), "{error}");
        let reset = git(&dir, &["reset", "--hard", &v2]).expect("restore");
        assert!(reset.status.success());
        assert_eq!(read_file(&dir, "demo/index.html"), "<h1>v2</h1>");

        // Dirty tracked files in the target app block the rollback.
        write_file(&dir, "demo/index.html", "<h1>dirty</h1>");
        let error = rollback(&dir, "demo", &v1, true).unwrap_err();
        assert!(error.contains("uncommitted changes"), "{error}");
        assert_eq!(read_file(&dir, "demo/index.html"), "<h1>dirty</h1>");
        assert_eq!(head_sha(&dir), v2);

        // An untracked file that the target commit would overwrite is caught.
        assert!(commit_path(&dir, "demo", "app(demo): commit dirty").expect("commit dirty"));
        let removed = git(&dir, &["rm", "demo/old.txt"]).expect("rm old tracked");
        assert!(removed.status.success());
        let removed = git(&dir, &["commit", "-m", "app(demo): drop old"]).expect("commit drop");
        assert!(removed.status.success());
        let before_collision = head_sha(&dir);
        write_file(&dir, "demo/old.txt", "untracked");
        let error = rollback(&dir, "demo", &v1, true).unwrap_err();
        assert!(
            error.contains("untracked file") && error.contains("demo/old.txt"),
            "{error}"
        );
        assert_eq!(head_sha(&dir), before_collision);
        assert_eq!(read_file(&dir, "demo/old.txt"), "untracked");

        assert!(rollback(&dir, "Bad_ID", &v1, true)
            .unwrap_err()
            .contains("invalid app id"));
        assert!(rollback(&dir, "missing", &v1, true)
            .unwrap_err()
            .contains("does not exist"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A strict dulwich-like shim whose `commit` accepts only `-m <message>`
    /// (no pathspec). Rollback must fall back to committing the staged index.
    #[cfg(unix)]
    #[test]
    fn rollback_falls_back_when_commit_rejects_a_pathspec() {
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

        let dir = temp_repo("rollback-shim");
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).expect("make shim dir");
        let shim = bin.join("git");
        std::fs::write(
            &shim,
            format!(
                "#!/bin/sh\n\
                 in_commit=0\n\
                 expect_message=0\n\
                 for arg in \"$@\"; do\n\
                   case \"$arg\" in\n\
                     -q|--) echo \"git: error: unrecognized arguments: $arg\" >&2; exit 2;;\n\
                   esac\n\
                   if [ \"$in_commit\" = 1 ]; then\n\
                     if [ \"$expect_message\" = 1 ]; then expect_message=0; continue; fi\n\
                     if [ \"$arg\" = \"-m\" ] || [ \"$arg\" = \"--message\" ]; then expect_message=1; continue; fi\n\
                     echo \"git: error: commit takes no pathspec: $arg\" >&2; exit 2\n\
                   fi\n\
                   if [ \"$arg\" = \"commit\" ]; then in_commit=1; fi\n\
                 done\n\
                 exec {real_git} \"$@\"\n"
            ),
        )
        .expect("write shim");
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755))
            .expect("chmod shim");

        let prev_path = std::env::var("PATH").unwrap_or_default();
        let path = format!("{}:{prev_path}", bin.display());
        let _path = crate::test_support::EnvGuard::set("PATH", std::ffi::OsStr::new(&path));

        let repo = dir.join("apps");
        write_file(&repo, "demo/index.html", "<h1>v1</h1>");
        assert!(ensure_repo(&repo).expect("init through shim"));
        let v1 = head_sha(&repo);
        write_file(&repo, "demo/index.html", "<h1>v2</h1>");
        assert!(commit_path(&repo, "demo", "app(demo): v2").expect("commit through shim"));

        let report = rollback(&repo, "demo", &v1, true).expect("rollback through shim");
        assert!(report.applied);
        assert!(report.commit.is_some());
        assert_eq!(read_file(&repo, "demo/index.html"), "<h1>v1</h1>");
        let log = git(&repo, &["log", "--format=%s"]).expect("git log");
        let log = text(&log);
        assert!(
            log.lines()
                .any(|line| line == format!("app(demo): rollback to {}", &v1[..7])),
            "{log}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
