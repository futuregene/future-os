//! Installing the `future-app` skill.
//!
//! The skill ships inside this binary rather than the platform catalogue: an
//! app is a local feature, and the instructions have to describe the exact
//! runtime this build carries (paths, routes, what `check` validates). Embedding
//! them keeps the two from drifting, and it works with no network.

use std::path::PathBuf;

use crate::Error;

pub const SKILL_ID: &str = "future-app";

const SKILL_MD: &str = include_str!("skill.md");

/// Where the agent looks for skills, in the same order the desktop does.
fn skills_root() -> PathBuf {
    crate::future_home_root().join("agent").join("skills")
}

pub fn skill_path() -> PathBuf {
    skills_root().join(SKILL_ID).join("SKILL.md")
}

/// Is the skill file on disk right now?
pub fn is_installed() -> bool {
    is_installed_at(&skill_path())
}

pub fn is_installed_at(path: &std::path::Path) -> bool {
    path.is_file()
}

/// Write the skill where the agent reads it. Idempotent: the file is only
/// touched when its contents differ, so enabling apps twice (or on every app
/// start) does not churn the modification time; an upgrade that changes
/// `SKILL_MD` replaces the old copy. Returns the path and whether the file was
/// actually written, so the caller only refreshes the agent's skill cache when
/// something changed.
pub fn install_skill() -> Result<(PathBuf, bool), Error> {
    install_skill_at(&skill_path())
}

pub fn install_skill_at(path: &std::path::Path) -> Result<(PathBuf, bool), Error> {
    let unchanged = std::fs::read_to_string(path)
        .map(|existing| existing == SKILL_MD)
        .unwrap_or(false);
    if unchanged {
        return Ok((path.to_path_buf(), false));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, SKILL_MD)?;
    Ok((path.to_path_buf(), true))
}

/// Remove the skill. Returns whether a file was removed. Apps are off: an
/// agent that still saw the skill would keep offering to build apps the user
/// cannot open. The directory goes too when nothing else lives in it.
pub fn uninstall_skill() -> Result<bool, Error> {
    uninstall_skill_at(&skill_path())
}

pub fn uninstall_skill_at(path: &std::path::Path) -> Result<bool, Error> {
    let removed = match std::fs::remove_file(path) {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    if removed {
        if let Some(parent) = path.parent() {
            // Only succeeds while empty, which is exactly the rule: a user's
            // other files in the skill directory keep it alive.
            let _ = std::fs::remove_dir(parent);
        }
    }
    Ok(removed)
}

pub fn skill_source() -> &'static str {
    SKILL_MD
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_skill_names_itself_and_its_triggers() {
        assert!(SKILL_MD.starts_with("---\n"));
        assert!(SKILL_MD.contains("name: future-app"));
        // The trigger the user asked for, verbatim: without it the agent has no
        // reason to reach for this file when someone asks for a app.
        assert!(SKILL_MD.contains("创建一个 xxx 的应用"));
        assert!(SKILL_MD.contains("future app check"));
        assert!(SKILL_MD.contains("## Open speed"));
        assert!(SKILL_MD.contains("primary\nmetric"));
        assert!(SKILL_MD.contains("\"draft\": false"));
        assert!(SKILL_MD.contains("future app rm <id> --yes"));
        assert!(SKILL_MD.contains("futureapp:visibilitychange"));
        assert!(SKILL_MD.contains("One event loop"));
        assert!(SKILL_MD.contains("openDb: (name?: string)"));
        assert!(SKILL_MD.contains("## Saving state between runs"));
        assert!(SKILL_MD.contains("## Changing an existing app"));
        assert!(SKILL_MD.contains("export `dispose()`"));
        assert!(SKILL_MD.contains("git log --oneline -10"));
        assert!(SKILL_MD.contains("never amend, squash or rebase"));
        assert!(SKILL_MD.contains("data-theme=\"dark\"` and `\"light\""));
        // The scheduled-job feature this used to point at does not exist.
        assert!(!SKILL_MD.contains("scheduled job"));
        assert!(SKILL_MD.contains("future app api <id> /overview"));
        assert!(SKILL_MD.contains("## Reading an app's data from another conversation"));
        // All apps share one workspace repository and name the app subdirectory.
        assert!(SKILL_MD.contains("AGENTS.md"));
        assert!(SKILL_MD.contains("_shared/"));
        assert!(SKILL_MD.contains("子目录 `system-monitor/`"));
        // The generated page must be mobile-compatible, not desktop-only.
        assert!(SKILL_MD.contains("Mobile-compatible, not desktop-only"));
    }

    #[test]
    fn install_is_idempotent_and_uninstall_removes_it() {
        let root = std::env::temp_dir().join(format!("futureos-skill-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let path = root.join("future-app").join("SKILL.md");
        assert!(!is_installed_at(&path));
        assert!(install_skill_at(&path).unwrap().1);
        assert!(is_installed_at(&path));
        // A second install leaves the file untouched (same content, same mtime
        // within the filesystem's resolution).
        let first = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(!install_skill_at(&path).unwrap().1);
        assert_eq!(first, std::fs::metadata(&path).unwrap().modified().unwrap());
        assert!(uninstall_skill_at(&path).unwrap());
        assert!(!is_installed_at(&path));
        assert!(!path.parent().unwrap().exists());
        // Removing again is a no-op, not an error.
        assert!(!uninstall_skill_at(&path).unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }
}
