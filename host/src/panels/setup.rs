//! What turning panels on means on disk.
//!
//! The settings switch is more than a boolean: enabling installs the
//! `future-panel` skill (so the agent knows the feature exists), writes the
//! starter panels, and reports whether a TypeScript runtime is present so the
//! desktop can offer to install one. Disabling stops the service and removes
//! the skill — an agent that cannot see the skill will not offer to build a
//! panel the user has no way to open.
//!
//! File work only; clearing the agent's skill cache is the caller's job
//! (`application::skills::refresh_skills`), since that is async.

use serde::Serialize;

use super::{defaults, manifest, server, skill, workspace};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelsSetupStatus {
    pub enabled: bool,
    pub runtime: Option<server::RuntimeInfo>,
    pub runtime_error: Option<String>,
    pub skill_installed: bool,
    pub panels: usize,
    pub defaults_installed: Vec<String>,
    /// Set by `apply_enabled`: whether the skill file on disk changed, so the
    /// caller only refreshes the agent's skill cache when there is something to
    /// pick up. Not part of the status payload.
    #[serde(skip)]
    pub skill_changed: bool,
}

/// Read-only view of what enabling panels has put on disk. Never writes and
/// never starts the service.
pub fn status(enabled: bool) -> PanelsSetupStatus {
    let root = manifest::root();
    let doctor = server::doctor();
    PanelsSetupStatus {
        enabled,
        runtime: doctor.interpreter,
        runtime_error: doctor.error,
        skill_installed: skill::is_installed(),
        panels: manifest::scan(&root)
            .map(|panels| panels.len())
            .unwrap_or(0),
        defaults_installed: defaults::installed(&root),
        skill_changed: false,
    }
}

/// Apply the switch. Enabling installs the skill (when missing or changed) and
/// any starter panel whose directory does not exist yet; disabling stops the
/// panel service and uninstalls the skill. Both directions are idempotent.
pub fn apply_enabled(enabled: bool) -> Result<PanelsSetupStatus, String> {
    let skill_changed = if enabled {
        let (_, changed) = skill::install_skill().map_err(|error| error.to_string())?;
        defaults::install_missing().map_err(|error| error.to_string())?;
        // Every panel is also a Git-backed workspace for its own conversation.
        // Best effort: a panel without a repo still opens, and the next launch
        // (or modification) retries.
        workspace::ensure_all();
        // A panel created while the service was running is picked up by the
        // next snapshot; nothing to restart here.
        changed
    } else {
        server::stop();
        skill::uninstall_skill().map_err(|error| error.to_string())?
    };
    let mut current = status(enabled);
    current.skill_changed = skill_changed;
    Ok(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enabling_installs_the_skill_and_starter_panels() {
        let root = std::env::temp_dir().join(format!("futureos-setup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let skill_path = root.join("skill").join("SKILL.md");
        skill::install_skill_at(&skill_path).unwrap();
        defaults::install_missing_at(&root).unwrap();
        assert!(skill::is_installed_at(&skill_path));
        assert_eq!(
            defaults::installed(&root).len(),
            defaults::DEFAULT_PANELS.len()
        );
        // Disabling removes the skill but leaves the panels alone: the user's
        // files are never deleted by a settings toggle.
        assert!(skill::uninstall_skill_at(&skill_path).unwrap());
        assert_eq!(
            defaults::installed(&root).len(),
            defaults::DEFAULT_PANELS.len()
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
