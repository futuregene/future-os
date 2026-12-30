//! Provision a versioned renderer next to the account ledger, never inside
//! the user's project. Only the worker can invoke it, under its own sandbox.
use super::*;
use sha2::{Digest, Sha256};
use std::io::Write;

const SOURCE: &[u8] = include_bytes!("../artifacts/council_publish.py");

fn helper(root: &Path) -> Option<PathBuf> {
    if !root.is_absolute() || root.is_symlink() || !root.is_dir() {
        return None;
    }
    let path = root.join(format!("publish-{:x}.py", Sha256::digest(SOURCE)));
    if !path.try_exists().ok()? {
        let mut tmp = tempfile::NamedTempFile::new_in(root).ok()?;
        tmp.write_all(SOURCE).ok()?;
        tmp.flush().ok()?;
        if let Err(error) = tmp.persist_noclobber(&path) {
            if error.error.kind() != std::io::ErrorKind::AlreadyExists {
                return None;
            }
        }
    }
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() != SOURCE.len() as u64 || std::fs::read(&path).ok()? != SOURCE
    {
        return None;
    }
    Some(path)
}

pub(super) fn guide(db: &Connection, message: &mut String) {
    let Some(path) = db
        .path()
        .and_then(|p| Path::new(p).parent())
        .and_then(helper)
    else {
        return;
    };
    let Some(path) = path.to_str().filter(|s| !s.chars().any(char::is_control)) else {
        return;
    };
    message.push_str("\nFor a PDF or PowerPoint deliverable, create the actual file in your working directory. Keep older versions, use a new filename for edits. For your own generated file only, run Python 3 with these arguments (JSON array, quote paths for your shell and replace the last argument): ");
    message.push_str(&json!(["-I", path, "OUTPUT.pdf"]).to_string());
    message.push_str(". Link the original file. End your reply with the exact futureos-document fenced receipt printed by the helper instead of HTML. Do not invent a receipt. If rendering is unavailable, give the file link and explain that the review preview is unavailable. Never run a converter outside your granted permissions.");
}

#[test]
fn never_replaces_or_recommends_a_modified_publisher() {
    let dir = tempfile::tempdir().unwrap();
    let p = helper(dir.path()).unwrap();
    assert_eq!(helper(dir.path()), Some(p.clone()));
    std::fs::write(&p, b"changed").unwrap();
    assert!(helper(dir.path()).is_none());
    assert_eq!(std::fs::read(p).unwrap(), b"changed");
}
