//! The starter apps every install gets when apps are turned on.
//!
//! They ship inside the binary rather than the catalogue: enabling apps in
//! Settings must work offline and on a machine that has never seen the skill.
//! All starter apps install as subdirectories of the single apps workspace at
//! the root, sharing its one Git repository and `AGENTS.md`. Installation is by
//! id directory: an existing directory is never overwritten, so a user (or the
//! agent) who edited a starter app keeps their version.

use std::path::Path;

use super::{git, manifest, workspace};
use crate::Error;

pub struct DefaultApp {
    pub id: &'static str,
    /// `(relative path, contents)` — every file the app needs.
    pub files: &'static [(&'static str, &'static str)],
}

pub const DEFAULT_APPS: &[DefaultApp] = &[
    DefaultApp {
        id: "system-monitor",
        files: &[
            ("app.json", include_str!("system-monitor/app.json")),
            ("server.ts", include_str!("system-monitor/server.ts")),
            ("index.html", include_str!("system-monitor/index.html")),
            ("app.js", include_str!("system-monitor/app.js")),
            ("style.css", include_str!("system-monitor/style.css")),
        ],
    },
    DefaultApp {
        id: "token-usage",
        files: &[
            ("app.json", include_str!("token-usage/app.json")),
            ("server.ts", include_str!("token-usage/server.ts")),
            ("index.html", include_str!("token-usage/index.html")),
            ("app.js", include_str!("token-usage/app.js")),
            ("style.css", include_str!("token-usage/style.css")),
        ],
    },
    DefaultApp {
        id: "minesweeper",
        files: &[
            ("app.json", include_str!("minesweeper/app.json")),
            ("server.ts", include_str!("minesweeper/server.ts")),
            ("index.html", include_str!("minesweeper/index.html")),
            ("app.js", include_str!("minesweeper/app.js")),
            ("style.css", include_str!("minesweeper/style.css")),
        ],
    },
    DefaultApp {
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

/// Write one starter app under `root` unless its directory already exists.
fn install_one(root: &Path, app: &DefaultApp) -> Result<bool, Error> {
    let dir = manifest::app_dir(root, app.id);
    if dir.exists() {
        return Ok(false);
    }
    std::fs::create_dir_all(dir.join("data"))?;
    for (name, contents) in app.files {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, contents)?;
    }
    Ok(true)
}

/// Install every starter app whose directory does not exist yet. Returns the
/// ids that were installed by this call (empty when everything is already
/// there, which is what the second enable and every app start see).
pub fn install_missing() -> Result<Vec<String>, Error> {
    install_missing_at(&manifest::root())
}

pub fn install_missing_at(root: &Path) -> Result<Vec<String>, Error> {
    let mut installed = Vec::new();
    for app in DEFAULT_APPS {
        if install_one(root, app)? {
            installed.push(app.id.to_string());
        }
    }
    match workspace::prepare_root(root) {
        Ok(_) => {
            for id in &installed {
                let path = format!("{id}/");
                if let Err(error) = git::commit_paths(root, &[path.as_str()], "Install starter app")
                {
                    tracing::warn!(
                        event = "app_git_commit_failed",
                        app = %id,
                        %error,
                        "FutureOS: could not commit a starter app"
                    );
                }
            }
        }
        Err(error) => {
            tracing::warn!(
                event = "app_workspace_prepare_failed",
                %error,
                "FutureOS: could not prepare the shared apps workspace"
            );
        }
    }
    Ok(installed)
}

/// Ids of the starter apps present under `root` right now.
pub fn installed(root: &Path) -> Vec<String> {
    DEFAULT_APPS
        .iter()
        .filter(|app| manifest::app_dir(root, app.id).join("app.json").is_file())
        .map(|app| app.id.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_starter_app_installs_and_validates() {
        let root =
            std::env::temp_dir().join(format!("futureos-default-apps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let installed = install_missing_at(&root).expect("install");
        assert_eq!(installed.len(), DEFAULT_APPS.len());
        for app in DEFAULT_APPS {
            let manifest =
                manifest::load(&root, app.id).unwrap_or_else(|error| panic!("{}: {error}", app.id));
            assert!(manifest.backend.is_some(), "{} has a backend", app.id);
            assert!(manifest::app_dir(&root, app.id).join("data").is_dir());
        }
        // A second pass writes nothing: a starter app a user altered stays theirs.
        let edited = manifest::app_dir(&root, DEFAULT_APPS[0].id).join("index.html");
        std::fs::write(&edited, "edited").unwrap();
        assert!(install_missing_at(&root).unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(&edited).unwrap(), "edited");
        let _ = std::fs::remove_dir_all(&root);
    }
}
