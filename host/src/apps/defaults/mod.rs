//! The starter apps every install gets when apps are turned on.
//!
//! They ship inside the binary rather than the catalogue: enabling apps in
//! Settings must work offline and on a machine that has never seen the skill.
//! All starter apps install as subdirectories of the single apps workspace at
//! the root, sharing its one Git repository and `AGENTS.md`. Installation is by
//! id directory: an existing directory at the same manifest version is left
//! alone, so a user (or agent) who edited a starter app keeps their version.
//! When the bundled `app.json` version is newer than the installed one, the
//! bundled files are refreshed in place (keeping `data/` and extra files) so
//! fixes to the built-in apps reach existing installs. Source fingerprints in
//! `data/.future-default-state.json` protect an app whose source was edited or
//! rolled back from being overwritten by a later bundled update.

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
            ("build.mjs", include_str!("build.mjs")),
            ("dist/app.js", include_str!("system-monitor/dist/app.js")),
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
            ("build.mjs", include_str!("build.mjs")),
            ("dist/app.js", include_str!("token-usage/dist/app.js")),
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
            ("build.mjs", include_str!("build.mjs")),
            ("dist/app.js", include_str!("minesweeper/dist/app.js")),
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
            ("build.mjs", include_str!("build.mjs")),
            ("dist/app.js", include_str!("daily-toolkit/dist/app.js")),
            ("style.css", include_str!("daily-toolkit/style.css")),
        ],
    },
];

const STATE_FILE: &str = ".future-default-state.json";

/// FNV-1a is enough to notice a source edit; this is not a security boundary.
fn fingerprint(contents: &str) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in contents.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// The manifest's version is refreshed by the installer itself, so it does not
/// count as a user edit when comparing source fingerprints.
fn source_fingerprint(name: &str, contents: &str) -> String {
    if name == "app.json" {
        if let Ok(mut value) = serde_json::from_str::<serde_json::Value>(contents) {
            if let Some(object) = value.as_object_mut() {
                object.remove("version");
                if let Ok(normalized) = serde_json::to_string(&value) {
                    return fingerprint(&normalized);
                }
            }
        }
    }
    fingerprint(contents)
}

fn bundled_fingerprints(app: &DefaultApp) -> serde_json::Map<String, serde_json::Value> {
    app.files
        .iter()
        .map(|(name, contents)| {
            (
                (*name).to_string(),
                serde_json::Value::String(source_fingerprint(name, contents)),
            )
        })
        .collect()
}

fn installed_fingerprints(
    dir: &Path,
    app: &DefaultApp,
) -> serde_json::Map<String, serde_json::Value> {
    app.files
        .iter()
        .filter_map(|(name, _)| {
            let raw = std::fs::read_to_string(dir.join(name)).ok()?;
            Some((
                (*name).to_string(),
                serde_json::Value::String(source_fingerprint(name, &raw)),
            ))
        })
        .collect()
}

fn state_path(dir: &Path) -> std::path::PathBuf {
    dir.join("data").join(STATE_FILE)
}

/// `Some((bundled_version, customized, files))` for a valid state record.
fn read_state(dir: &Path) -> Option<(u32, bool, serde_json::Map<String, serde_json::Value>)> {
    let raw = std::fs::read_to_string(state_path(dir)).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    if value.get("schema").and_then(serde_json::Value::as_u64) != Some(1) {
        return None;
    }
    let version = value.get("version").and_then(serde_json::Value::as_u64)? as u32;
    let customized = value
        .get("customized")
        .and_then(serde_json::Value::as_bool)?;
    let files = value.get("files")?.as_object()?.clone();
    Some((version, customized, files))
}

fn write_state(
    dir: &Path,
    version: u32,
    customized: bool,
    files: serde_json::Map<String, serde_json::Value>,
) -> Result<(), Error> {
    std::fs::create_dir_all(dir.join("data"))?;
    let value = serde_json::json!({ "schema": 1, "version": version, "customized": customized, "files": files });
    std::fs::write(state_path(dir), serde_json::to_vec_pretty(&value)?)?;
    Ok(())
}

fn matches_fingerprints(
    dir: &Path,
    app: &DefaultApp,
    expected: &serde_json::Map<String, serde_json::Value>,
) -> bool {
    let current = installed_fingerprints(dir, app);
    expected
        .iter()
        .all(|(name, hash)| current.get(name) == Some(hash))
}

/// Write one starter app's bundled files under `root/<id>`.
fn write_files(dir: &Path, app: &DefaultApp) -> Result<(), Error> {
    std::fs::create_dir_all(dir.join("data"))?;
    for (name, contents) in app.files {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, contents)?;
    }
    Ok(())
}

/// Write one starter app under `root` unless its directory already exists.
fn install_one(root: &Path, app: &DefaultApp) -> Result<bool, Error> {
    let dir = manifest::app_dir(root, app.id);
    if dir.exists() {
        return Ok(false);
    }
    write_files(&dir, app)?;
    write_state(&dir, bundled_version(app), false, bundled_fingerprints(app))?;
    Ok(true)
}

/// The bundled manifest version, or 0 when the bundled app.json has none.
fn bundled_version(app: &DefaultApp) -> u32 {
    app.files
        .iter()
        .find(|(name, _)| *name == "app.json")
        .and_then(|(_, contents)| serde_json::from_str::<serde_json::Value>(contents).ok())
        .and_then(|manifest| manifest.get("version").and_then(serde_json::Value::as_u64))
        .map(|version| version as u32)
        .unwrap_or(0)
}

/// The installed manifest version, or `None` when app.json is missing or
/// unreadable (an unknown directory is never treated as an outdated starter).
fn installed_version(dir: &Path) -> Option<u32> {
    let raw = std::fs::read_to_string(dir.join("app.json")).ok()?;
    let manifest = serde_json::from_str::<serde_json::Value>(&raw).ok()?;
    Some(
        manifest
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32,
    )
}

/// Merge bundled files over an installed starter: only files matching the
/// recorded baseline are replaced, so user edits survive while untouched files
/// still pick up bundled fixes. Returns whether any file changed, whether a
/// user-modified file was preserved, and the next baseline map.
fn merge_bundled_files(
    dir: &Path,
    app: &DefaultApp,
    baseline: &serde_json::Map<String, serde_json::Value>,
) -> Result<(bool, bool, serde_json::Map<String, serde_json::Value>), Error> {
    let current = installed_fingerprints(dir, app);
    let mut next = serde_json::Map::new();
    let mut changed = false;
    let mut preserved = false;
    for (name, contents) in app.files {
        let bundled = source_fingerprint(name, contents);
        let base = baseline.get(*name).and_then(serde_json::Value::as_str);
        let now = current.get(*name).and_then(serde_json::Value::as_str);
        let user_modified = match (base, now) {
            (Some(base), Some(now)) => base != now,
            // Deleted or user-created files are edits too.
            (Some(_), None) | (None, Some(_)) => true,
            // A file newly added to the bundle.
            (None, None) => false,
        };
        if user_modified {
            preserved = true;
            if let Some(base) = base {
                next.insert((*name).to_string(), serde_json::json!(base));
            }
            continue;
        }
        let path = dir.join(name);
        let existing = std::fs::read_to_string(&path).ok();
        if existing.as_deref() != Some(*contents) {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&path, contents)?;
            changed = true;
        }
        next.insert((*name).to_string(), serde_json::json!(bundled));
    }
    Ok((changed, preserved, next))
}

/// Refresh an existing starter app when the bundled manifest version is newer.
/// `data/` and files the user added are kept; untouched bundled files are
/// replaced while user-modified files stay as they are.
fn update_outdated_one(root: &Path, app: &DefaultApp) -> Result<bool, Error> {
    let dir = manifest::app_dir(root, app.id);
    if !dir.is_dir() {
        return Ok(false);
    }
    let Some(installed) = installed_version(&dir) else {
        return Ok(false);
    };
    let bundled = bundled_version(app);
    if installed >= bundled {
        // Existing installs predate the state file: compare them with the
        // bundle now so a later update knows whether their source was edited.
        if read_state(&dir).is_none() {
            let customized = !matches_fingerprints(&dir, app, &bundled_fingerprints(app));
            let files = if customized {
                installed_fingerprints(&dir, app)
            } else {
                bundled_fingerprints(app)
            };
            write_state(&dir, installed, customized, files)?;
        }
        return Ok(false);
    }
    let Some((_, customized, files)) = read_state(&dir) else {
        // Installs that predate source tracking have no baseline to compare
        // against, so keep their source intact instead of overwriting edits.
        write_state(&dir, bundled, true, serde_json::Map::new())?;
        return Ok(false);
    };
    // Older preserved apps recorded the installed files themselves as the
    // baseline; keep their whole source rather than guessing what was edited.
    if customized && matches_fingerprints(&dir, app, &files) {
        write_state(&dir, bundled, true, files)?;
        return Ok(false);
    }
    let (changed, preserved, next_files) = merge_bundled_files(&dir, app, &files)?;
    write_state(&dir, bundled, preserved, next_files)?;
    Ok(changed)
}

/// Install every starter app whose directory does not exist yet, and refresh
/// outdated starter apps whose bundled version is newer. Returns the ids that
/// were installed or updated by this call (empty when everything is current,
/// which is what the second enable and every app start see).
pub fn install_missing() -> Result<Vec<String>, Error> {
    install_missing_at(&manifest::root())
}

pub fn install_missing_at(root: &Path) -> Result<Vec<String>, Error> {
    let mut changed: Vec<(&str, &str)> = Vec::new();
    for app in DEFAULT_APPS {
        if install_one(root, app)? {
            changed.push((app.id, "Install starter app"));
        } else if update_outdated_one(root, app)? {
            changed.push((app.id, "Update starter app"));
        }
    }
    let changed_ids: Vec<String> = changed.iter().map(|(id, _)| (*id).to_string()).collect();
    match workspace::prepare_root(root) {
        Ok(_) => {
            for (id, message) in &changed {
                let path = format!("{id}/");
                if let Err(error) = git::commit_paths(root, &[path.as_str()], message) {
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
    Ok(changed_ids)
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

    fn file_for(id: &str, name: &str) -> &'static str {
        DEFAULT_APPS
            .iter()
            .find(|app| app.id == id)
            .and_then(|app| app.files.iter().find(|(file, _)| *file == name))
            .map(|(_, contents)| *contents)
            .unwrap_or_else(|| panic!("{id}/{name} is bundled"))
    }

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
        // Each HTML starter ships both editable source and its self-contained entry.
        for id in [
            "system-monitor",
            "token-usage",
            "minesweeper",
            "daily-toolkit",
        ] {
            let app = DEFAULT_APPS.iter().find(|app| app.id == id).unwrap();
            let file = |name: &str| app.files.iter().find(|(file, _)| *file == name).unwrap().1;
            assert!(
                file("app.js").contains("../shared/app-lifecycle.js"),
                "{id} imports the shared lifecycle helper"
            );
            assert!(
                file("index.html").contains(r#"<script src="./dist/app.js"></script>"#),
                "{id} loads the remote-ready bundle"
            );
            let dir = manifest::app_dir(&root, id);
            for name in ["dist/app.js", "build.mjs"] {
                assert_eq!(std::fs::read_to_string(dir.join(name)).unwrap(), file(name));
            }
            assert!(
                file("index.html").contains(r#"name="viewport""#),
                "{id} keeps the mobile viewport"
            );
            assert!(
                file("style.css").contains("@media (max-width:"),
                "{id} keeps its narrow-screen layout"
            );
            assert!(
                file("style.css").contains("prefers-reduced-motion"),
                "{id} honours reduced motion"
            );
        }
        // daily-toolkit and minesweeper also adopt the shared render budget.
        for id in ["daily-toolkit", "minesweeper"] {
            let app = DEFAULT_APPS.iter().find(|app| app.id == id).unwrap();
            let file = |name: &str| app.files.iter().find(|(file, _)| *file == name).unwrap().1;
            assert!(
                file("app.js").contains("../shared/render-budget.js")
                    && file("app.js").contains("detectRenderBudget("),
                "{id} uses the shared render budget"
            );
            assert!(
                file("app.js").contains("createLifecycle(")
                    && file("app.js").contains("saveState")
                    && file("app.js").contains("restoreState"),
                "{id} persists and restores state through the lifecycle helper"
            );
        }
        // token-usage's heavy SQLite scan runs in its own worker.
        let token_manifest: serde_json::Value =
            serde_json::from_str(file_for("token-usage", "app.json")).unwrap();
        assert_eq!(token_manifest["isolate"], serde_json::json!(true));
        assert!(
            token_manifest["actions"]
                .as_array()
                .map(|actions| actions.iter().any(|action| action["id"] == "refresh"))
                .unwrap_or(false),
            "token-usage declares a refresh action"
        );
        let monitor_manifest: serde_json::Value =
            serde_json::from_str(file_for("system-monitor", "app.json")).unwrap();
        assert!(
            monitor_manifest["actions"]
                .as_array()
                .map(|actions| actions.iter().any(|action| action["id"] == "refresh"))
                .unwrap_or(false),
            "system-monitor declares a refresh action"
        );
        // token-usage routes its overview fetch through the shared query cache.
        let token_usage = DEFAULT_APPS
            .iter()
            .find(|app| app.id == "token-usage")
            .unwrap();
        let token_usage_js = token_usage
            .files
            .iter()
            .find(|(file, _)| *file == "app.js")
            .unwrap()
            .1;
        assert!(
            token_usage_js.contains("../shared/app-query.js")
                && token_usage_js.contains("createQuery("),
            "token-usage uses the shared query cache"
        );
        // A second pass writes nothing: a starter app a user altered stays theirs.
        let edited = manifest::app_dir(&root, DEFAULT_APPS[0].id).join("index.html");
        std::fs::write(&edited, "edited").unwrap();
        assert!(install_missing_at(&root).unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(&edited).unwrap(), "edited");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn outdated_starter_apps_are_refreshed_but_data_and_extra_files_stay() {
        let root = std::env::temp_dir().join(format!(
            "futureos-default-apps-update-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        install_missing_at(&root).expect("install");
        let app = DEFAULT_APPS
            .iter()
            .find(|app| app.id == "token-usage")
            .expect("token-usage starter");
        let dir = manifest::app_dir(&root, app.id);
        let bundled = bundled_version(app);
        assert!(
            bundled > 1,
            "token-usage carries the dedupe fix as version 2+"
        );
        let manifest_path = dir.join("app.json");
        let mut manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
        manifest["version"] = serde_json::json!(bundled - 1);
        std::fs::write(&manifest_path, serde_json::to_string(&manifest).unwrap()).unwrap();
        std::fs::write(dir.join("data").join("keep.txt"), "keep").unwrap();
        std::fs::write(dir.join("notes.txt"), "extra").unwrap();

        let changed = install_missing_at(&root).expect("update");
        assert_eq!(changed, vec!["token-usage".to_string()]);
        assert_eq!(
            std::fs::read_to_string(dir.join("server.ts")).unwrap(),
            app.files
                .iter()
                .find(|(name, _)| *name == "server.ts")
                .unwrap()
                .1
        );
        let updated_manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
        assert_eq!(updated_manifest["version"], serde_json::json!(bundled));
        assert_eq!(
            std::fs::read_to_string(dir.join("data").join("keep.txt")).unwrap(),
            "keep"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("notes.txt")).unwrap(),
            "extra"
        );
        // Current again: a further pass is a no-op.
        assert!(install_missing_at(&root).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn customized_starter_source_is_preserved_across_bundled_updates() {
        let root = std::env::temp_dir().join(format!(
            "futureos-default-apps-custom-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        install_missing_at(&root).expect("install");
        let app = DEFAULT_APPS
            .iter()
            .find(|app| app.id == "token-usage")
            .expect("token-usage starter");
        let dir = manifest::app_dir(&root, app.id);
        let bundled = bundled_version(app);
        let custom = "// personalized source\nexport const routes = {};\n";
        std::fs::write(dir.join("server.ts"), custom).unwrap();
        let manifest_path = dir.join("app.json");
        let mut manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
        manifest["version"] = serde_json::json!(bundled - 1);
        std::fs::write(&manifest_path, serde_json::to_string(&manifest).unwrap()).unwrap();

        assert_eq!(
            install_missing_at(&root).expect("check update"),
            vec!["token-usage".to_string()]
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("server.ts")).unwrap(),
            custom
        );
        // Untouched files still receive the bundled version.
        let updated_manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
        assert_eq!(updated_manifest["version"], serde_json::json!(bundled));
        // The applied bundled version is recorded, so scans stay a no-op.
        assert!(install_missing_at(&root).expect("second check").is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn customized_starter_updates_only_unmodified_files() {
        let root = std::env::temp_dir().join(format!(
            "futureos-default-apps-merge-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        install_missing_at(&root).expect("install");
        let app = DEFAULT_APPS
            .iter()
            .find(|app| app.id == "daily-toolkit")
            .expect("daily-toolkit starter");
        let dir = manifest::app_dir(&root, app.id);
        let bundled = bundled_version(app);
        let bundled_file = |name: &str| {
            app.files
                .iter()
                .find(|(file, _)| *file == name)
                .map(|(_, contents)| *contents)
                .unwrap()
        };
        // Simulate a user edit to index.html and an untouched old app.js from
        // the previous bundled version (its baseline hash matches old content).
        let old_app_js = "// old bundled app.js\n";
        let custom_index = "<!-- personalized index -->\n";
        std::fs::write(dir.join("app.js"), old_app_js).unwrap();
        std::fs::write(dir.join("index.html"), custom_index).unwrap();
        let (_, customized, mut files) = read_state(&dir).expect("state");
        assert!(!customized);
        files.insert(
            "app.js".to_string(),
            serde_json::Value::String(source_fingerprint("app.js", old_app_js)),
        );
        write_state(&dir, bundled, false, files).unwrap();
        let manifest_path = dir.join("app.json");
        let mut manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
        manifest["version"] = serde_json::json!(bundled - 1);
        std::fs::write(&manifest_path, serde_json::to_string(&manifest).unwrap()).unwrap();

        assert_eq!(
            install_missing_at(&root).expect("update"),
            vec!["daily-toolkit".to_string()]
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("app.js")).unwrap(),
            bundled_file("app.js")
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("index.html")).unwrap(),
            custom_index
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("style.css")).unwrap(),
            bundled_file("style.css")
        );
        let (_, customized, _) = read_state(&dir).expect("state after merge");
        assert!(customized);
        assert!(install_missing_at(&root).expect("second check").is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_starter_without_state_is_preserved_across_bundled_updates() {
        let root = std::env::temp_dir().join(format!(
            "futureos-default-apps-legacy-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        install_missing_at(&root).expect("install");
        let app = DEFAULT_APPS
            .iter()
            .find(|app| app.id == "token-usage")
            .expect("token-usage starter");
        let dir = manifest::app_dir(&root, app.id);
        let bundled = bundled_version(app);
        let custom = "// legacy personalized source\n";
        std::fs::write(dir.join("server.ts"), custom).unwrap();
        let manifest_path = dir.join("app.json");
        let mut manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
        manifest["version"] = serde_json::json!(bundled - 1);
        std::fs::write(&manifest_path, serde_json::to_string(&manifest).unwrap()).unwrap();
        std::fs::remove_file(state_path(&dir)).unwrap();

        assert!(install_missing_at(&root).expect("check update").is_empty());
        assert_eq!(
            std::fs::read_to_string(dir.join("server.ts")).unwrap(),
            custom
        );
        let (_, customized, _) = read_state(&dir).expect("state recorded");
        assert!(customized);
        assert!(install_missing_at(&root).expect("second check").is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn defaults_contract_tests_pass() {
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/apps/defaults_contract.test.mjs");
        let output = std::process::Command::new("node")
            .arg("--test")
            .arg(&script)
            .stdin(std::process::Stdio::null())
            .output();
        let output = match output {
            Ok(output) => output,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => panic!("run default app contract tests: {error}"),
        };
        assert!(
            output.status.success(),
            "default app contract tests failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
