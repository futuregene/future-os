//! Installing the `future-panel` skill.
//!
//! The skill ships inside this binary rather than the platform catalogue: a
//! panel is a local feature, and the instructions have to describe the exact
//! runtime this build carries (paths, routes, what `check` validates). Embedding
//! them keeps the two from drifting, and it works with no network.

use std::path::PathBuf;

use crate::Error;

pub const SKILL_ID: &str = "future-panel";

const SKILL_MD: &str = include_str!("skill.md");

/// Where the agent looks for skills, in the same order the desktop does.
fn skills_root() -> PathBuf {
    crate::future_home_root().join("agent").join("skills")
}

pub fn skill_path() -> PathBuf {
    skills_root().join(SKILL_ID).join("SKILL.md")
}

/// Write the skill where the agent reads it. Idempotent: re-running after an
/// upgrade rewrites the file, which is why the version lives in its frontmatter.
pub fn install_skill() -> Result<PathBuf, Error> {
    let path = skill_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, SKILL_MD)?;
    Ok(path)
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
        assert!(SKILL_MD.contains("name: future-panel"));
        // The trigger the user asked for, verbatim: without it the agent has no
        // reason to reach for this file when someone asks for a panel.
        assert!(SKILL_MD.contains("创建一个 xxx 的面板"));
        assert!(SKILL_MD.contains("future panel check"));
    }
}
