//! Read-only git review for the session workspace.
//!
//! This is a working-tree diff, not a claim that an agent turn owns every
//! change. Git is the source of truth; paths are passed as argv and `-z`
//! output is parsed as bytes, so spaces, quotes and newlines never become
//! shell syntax. Nothing here stages, commits, checks out or deletes files.

use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiffFile {
    pub path: String,
    pub status: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiffReview {
    pub files: Vec<DiffFile>,
    pub patch: String,
}

fn git(cwd: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

/// Paths touched by tracked edits and untracked files, in git's order.
pub fn files(cwd: &Path) -> Result<Vec<DiffFile>, String> {
    changed_paths(cwd)
}

/// Paths touched by tracked edits and untracked files, in git's order.
fn changed_paths(cwd: &Path) -> Result<Vec<DiffFile>, String> {
    let bytes = git(
        cwd,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?;
    let fields: Vec<&[u8]> = bytes
        .split(|byte| *byte == 0)
        .filter(|s| !s.is_empty())
        .collect();
    let mut files = Vec::new();
    let mut index = 0;
    while index < fields.len() {
        let field = fields[index];
        let status = String::from_utf8_lossy(field.get(..2).unwrap_or(field))
            .trim()
            .to_string();
        let path = String::from_utf8_lossy(field.get(3..).unwrap_or_default()).into_owned();
        index += 1;
        // In -z porcelain v1 the destination comes first and the source is a
        // second NUL field. The destination is the file being reviewed.
        if status.contains('R') || status.contains('C') {
            index += 1;
        }
        files.push(DiffFile { path, status });
    }
    Ok(files)
}

fn patch_for(cwd: &Path, file: &DiffFile) -> Result<String, String> {
    if file.status == "??" {
        let absolute = cwd.join(Path::new(&file.path));
        let body = std::fs::read(&absolute).map_err(|error| error.to_string())?;
        return Ok(if body.contains(&0) {
            format!("Binary file {} (untracked)\n", file.path)
        } else {
            let body = String::from_utf8_lossy(&body);
            let lines = body.lines().count();
            let mut out = format!("diff --git a/{0} b/{0}\nnew file\n--- /dev/null\n+++ b/{0}\n@@ -0,0 +1,{lines} @@\n", file.path);
            for line in body.lines() {
                out.push('+');
                out.push_str(line);
                out.push('\n');
            }
            out
        });
    }
    // One review covers staged and unstaged edits. An unborn HEAD falls back
    // to index/worktree patches rather than pretending the first commit is empty.
    match git(
        cwd,
        &[
            "diff",
            "HEAD",
            "--no-ext-diff",
            "--no-color",
            "--",
            &file.path,
        ],
    ) {
        Ok(patch) => Ok(String::from_utf8_lossy(&patch).into_owned()),
        Err(_) => {
            let mut patch = String::from_utf8_lossy(&git(
                cwd,
                &[
                    "diff",
                    "--cached",
                    "--no-ext-diff",
                    "--no-color",
                    "--",
                    &file.path,
                ],
            )?)
            .into_owned();
            patch.push_str(&String::from_utf8_lossy(&git(
                cwd,
                &["diff", "--no-ext-diff", "--no-color", "--", &file.path],
            )?));
            Ok(patch)
        }
    }
}

pub fn load(cwd: &Path, selected: &str) -> Result<DiffReview, String> {
    let files = changed_paths(cwd)?;
    let file = files
        .iter()
        .find(|file| file.path == selected)
        .or_else(|| files.first())
        .cloned();
    let patch = match file {
        Some(file) => patch_for(cwd, &file)?,
        None => String::new(),
    };
    Ok(DiffReview { files, patch })
}

/// A bounded preview avoids retaining a multi-megabyte patch in the frame
/// model. The complete file list remains available for navigation.
pub fn bounded_patch(patch: &str) -> String {
    const MAX_ROWS: usize = 2_000;
    const MAX_BYTES: usize = 256 * 1024;
    let mut out = String::new();
    for (index, line) in patch.lines().enumerate() {
        if index >= MAX_ROWS || out.len() + line.len() > MAX_BYTES {
            out.push_str("… diff preview truncated; inspect the file or git diff for the rest …\n");
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_a_large_patch_without_cutting_a_utf8_character() {
        let patch = format!("{}\n", "中".repeat(100_000));
        let bounded = bounded_patch(&patch);
        assert!(bounded.len() <= 256 * 1024 + 90);
        assert!(bounded.contains("truncated"));
    }

    fn git_in(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{stderr}");
    }

    /// A repository with one commit holding `base.txt`, so a test can start from
    /// a clean tree without inventing its own fixture.
    fn committed_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git_in(dir.path(), &["init", "-q"]);
        git_in(dir.path(), &["config", "user.email", "tui@example.invalid"]);
        git_in(dir.path(), &["config", "user.name", "TUI test"]);
        std::fs::write(dir.path().join("base.txt"), "base\n").unwrap();
        git_in(dir.path(), &["add", "."]);
        git_in(dir.path(), &["commit", "-qm", "base"]);
        dir
    }

    #[test]
    fn real_git_lists_edits_and_untracked_files_and_selects_their_patches() {
        let dir = committed_repo();
        let git = |args: &[&str]| git_in(dir.path(), args);
        std::fs::write(dir.path().join("tracked file.txt"), "old\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "base"]);
        std::fs::write(dir.path().join("tracked file.txt"), "new\n").unwrap();
        std::fs::write(dir.path().join("new.txt"), "hello\n").unwrap();

        let review = load(dir.path(), "new.txt").unwrap();
        assert_eq!(review.files.len(), 2);
        assert!(review.patch.contains("new file"));
        let tracked = load(dir.path(), "tracked file.txt").unwrap();
        assert!(tracked.patch.contains("-old"));
        assert!(tracked.patch.contains("+new"));

        std::fs::write(dir.path().join("tracked file.txt"), "staged\n").unwrap();
        git(&["add", "tracked file.txt"]);
        std::fs::write(
            dir.path().join("tracked file.txt"),
            "staged then unstaged\n",
        )
        .unwrap();
        let combined = load(dir.path(), "tracked file.txt").unwrap();
        assert!(combined.patch.contains("-old"));
        assert!(combined.patch.contains("+staged then unstaged"));
    }

    /// `-z` porcelain puts the destination first and the source in a second NUL
    /// field: a rename is one reviewable row, named by where the file went.
    #[test]
    fn a_rename_is_one_row_named_by_its_destination() {
        let dir = committed_repo();
        git_in(dir.path(), &["mv", "base.txt", "moved.txt"]);

        let review = load(dir.path(), "moved.txt").unwrap();
        let rows: Vec<(String, String)> = review
            .files
            .iter()
            .map(|file| (file.path.clone(), file.status.clone()))
            .collect();
        assert_eq!(
            rows,
            vec![("moved.txt".to_string(), "R".to_string())],
            "the source is part of this row, not a row of its own"
        );
        assert!(review.patch.contains("moved.txt"), "{}", review.patch);
    }

    /// A binary that git has never tracked is named, never printed: a NUL byte
    /// in the payload is what makes it binary, not an extension.
    #[test]
    fn an_untracked_binary_is_named_instead_of_printed() {
        let dir = committed_repo();
        std::fs::write(dir.path().join("blob.bin"), [0u8, 1, 2, 3]).unwrap();

        let review = load(dir.path(), "blob.bin").unwrap();
        assert_eq!(review.patch, "Binary file blob.bin (untracked)\n");
    }

    /// Before the first commit there is no `HEAD` to diff against, so the review
    /// is the index plus the working tree — not an empty "first commit".
    #[test]
    fn an_unborn_head_reviews_the_index_and_then_the_worktree() {
        let dir = tempfile::tempdir().unwrap();
        git_in(dir.path(), &["init", "-q"]);
        std::fs::write(dir.path().join("first.txt"), "one\n").unwrap();
        git_in(dir.path(), &["add", "first.txt"]);

        let staged = load(dir.path(), "first.txt").unwrap();
        assert!(staged.patch.contains("+one"), "{}", staged.patch);

        std::fs::write(dir.path().join("first.txt"), "one\ntwo\n").unwrap();
        let both = load(dir.path(), "first.txt").unwrap();
        assert!(
            both.patch.contains("+one") && both.patch.contains("+two"),
            "{}",
            both.patch
        );
    }

    /// A clean tree has no patch at all, and a selection that matches no row
    /// falls back to the first one instead of an empty preview.
    #[test]
    fn a_clean_tree_is_empty_and_an_unknown_selection_falls_back_to_the_first() {
        let dir = committed_repo();
        let quiet = load(dir.path(), "whatever.txt").unwrap();
        assert!(quiet.files.is_empty());
        assert_eq!(quiet.patch, "");

        std::fs::write(dir.path().join("changed.txt"), "x\n").unwrap();
        let fallback = load(dir.path(), "not-there.txt").unwrap();
        assert_eq!(fallback.files.len(), 1);
        assert!(fallback.patch.contains("changed.txt"), "{}", fallback.patch);
    }
}
