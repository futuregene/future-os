//! The starter panels every install gets when panels are turned on.
//!
//! They ship inside the binary rather than the catalogue: enabling panels in
//! Settings must work offline and on a machine that has never seen the skill.
//! Installation is by id directory: an existing directory is never overwritten,
//! so a user (or the agent) who edited a starter panel keeps their version.

use std::path::Path;

use super::{git, manifest};
use crate::Error;

pub struct DefaultPanel {
    pub id: &'static str,
    /// `(relative path, contents)` — every file the panel needs.
    pub files: &'static [(&'static str, &'static str)],
}

pub const DEFAULT_PANELS: &[DefaultPanel] = &[
    DefaultPanel {
        id: "system-monitor",
        files: &[
            ("app.json", include_str!("system-monitor/app.json")),
            ("server.ts", include_str!("system-monitor/server.ts")),
            ("index.html", include_str!("system-monitor/index.html")),
            ("app.js", include_str!("system-monitor/app.js")),
            ("style.css", include_str!("system-monitor/style.css")),
        ],
    },
    DefaultPanel {
        id: "token-usage",
        files: &[
            ("app.json", include_str!("token-usage/app.json")),
            ("server.ts", include_str!("token-usage/server.ts")),
            ("index.html", include_str!("token-usage/index.html")),
            ("app.js", include_str!("token-usage/app.js")),
            ("style.css", include_str!("token-usage/style.css")),
        ],
    },
    DefaultPanel {
        id: "minesweeper",
        files: &[
            ("app.json", include_str!("minesweeper/app.json")),
            ("server.ts", include_str!("minesweeper/server.ts")),
            ("index.html", include_str!("minesweeper/index.html")),
            ("app.js", include_str!("minesweeper/app.js")),
            ("style.css", include_str!("minesweeper/style.css")),
        ],
    },
    DefaultPanel {
        id: "daily-toolkit",
        files: &[
            ("app.json", include_str!("daily-toolkit/app.json")),
            ("server.ts", include_str!("daily-toolkit/server.ts")),
            ("index.html", include_str!("daily-toolkit/index.html")),
            ("app.js", include_str!("daily-toolkit/app.js")),
            ("style.css", include_str!("daily-toolkit/style.css")),
        ],
    },
];

/// Write one starter panel under `root` unless its directory already exists.
fn install_one(root: &Path, panel: &DefaultPanel) -> Result<bool, Error> {
    let dir = manifest::panel_dir(root, panel.id);
    if dir.exists() {
        return Ok(false);
    }
    std::fs::create_dir_all(dir.join("data"))?;
    for (name, contents) in panel.files {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, contents)?;
    }
    if let Err(error) = git::ensure_repo(&dir) {
        tracing::warn!(
            event = "panel_git_init_failed",
            panel = panel.id,
            %error,
            "FutureOS: could not initialise the starter panel's Git repository"
        );
    }
    Ok(true)
}

/// Install every starter panel whose directory does not exist yet. Returns the
/// ids that were installed by this call (empty when everything is already
/// there, which is what the second enable and every app start see).
pub fn install_missing() -> Result<Vec<String>, Error> {
    install_missing_at(&manifest::root())
}

pub fn install_missing_at(root: &Path) -> Result<Vec<String>, Error> {
    let mut installed = Vec::new();
    for panel in DEFAULT_PANELS {
        if install_one(root, panel)? {
            installed.push(panel.id.to_string());
        }
    }
    Ok(installed)
}

/// Ids of the starter panels present under `root` right now.
pub fn installed(root: &Path) -> Vec<String> {
    DEFAULT_PANELS
        .iter()
        .filter(|panel| {
            manifest::panel_dir(root, panel.id)
                .join("app.json")
                .is_file()
        })
        .map(|panel| panel.id.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_starter_panel_installs_and_validates() {
        let root =
            std::env::temp_dir().join(format!("futureos-default-panels-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let installed = install_missing_at(&root).expect("install");
        assert_eq!(installed.len(), DEFAULT_PANELS.len());
        for panel in DEFAULT_PANELS {
            let manifest = manifest::load(&root, panel.id)
                .unwrap_or_else(|error| panic!("{}: {error}", panel.id));
            assert!(manifest.backend.is_some(), "{} has a backend", panel.id);
            assert!(manifest::panel_dir(&root, panel.id).join("data").is_dir());
        }
        // A second pass writes nothing: a starter panel a user altered stays theirs.
        let edited = manifest::panel_dir(&root, DEFAULT_PANELS[0].id).join("index.html");
        std::fs::write(&edited, "edited").unwrap();
        assert!(install_missing_at(&root).unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(&edited).unwrap(), "edited");
        let _ = std::fs::remove_dir_all(&root);
    }
}
