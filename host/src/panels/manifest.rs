//! Panel manifests and directory scanning.
//!
//! A panel's identity is its directory name; `app.json` only describes it.
//! Discovery is a scan, never a registry, so an agent that writes a new directory
//! is picked up without a second bookkeeping step.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Error;

/// A panel id: lowercase kebab, 2–48 characters. The directory name must be the
/// id, and the id is also the URL prefix, so the rule is stricter than a title.
pub fn valid_id(id: &str) -> bool {
    if !(2..=48).contains(&id.len()) {
        return false;
    }
    let first = id.as_bytes()[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    id.bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !id.ends_with('-')
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelManifest {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default = "default_entry")]
    pub entry: String,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub version: Option<u32>,
    /// Still being built by an agent. `future panel new` scaffolds with this
    /// set; the panel page shows a "being made" state instead of the scaffold
    /// until the agent clears it, and `future panel check` refuses to pass a
    /// draft so the flow cannot lose that last step.
    #[serde(default)]
    pub draft: bool,
}

fn default_entry() -> String {
    "index.html".to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PanelStatus {
    Ok,
    Invalid,
    BackendError,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelSummary {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub icon: Option<String>,
    pub has_backend: bool,
    pub pinned: bool,
    pub status: PanelStatus,
    pub error: Option<String>,
    pub created_at: Option<String>,
    pub draft: bool,
}

/// The apps root under a FutureOS home, migrating the legacy `panels/`
/// layout on first access: the directory itself, the per-app `panel.json` →
/// `app.json`, the `panels.json` state file and the service log. Every step is
/// best-effort and idempotent — an already-migrated tree is untouched.
pub fn apps_root(home: &Path) -> PathBuf {
    let root = home.join("apps");
    let legacy = home.join("panels");
    if !root.exists() && legacy.is_dir() {
        let _ = std::fs::rename(&legacy, &root);
    }
    let legacy_state = root.join("panels.json");
    let state = root.join("apps.json");
    if legacy_state.is_file() && !state.exists() {
        let _ = std::fs::rename(&legacy_state, &state);
    }
    let legacy_log = root.join("logs").join("panel-host.log");
    let log = root.join("logs").join("app-host.log");
    if legacy_log.is_file() && !log.exists() {
        let _ = std::fs::rename(&legacy_log, &log);
    }
    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let legacy_manifest = dir.join("panel.json");
            let manifest = dir.join("app.json");
            if legacy_manifest.is_file() && !manifest.exists() {
                let _ = std::fs::rename(&legacy_manifest, &manifest);
            }
        }
    }
    root
}

pub fn root() -> PathBuf {
    apps_root(&crate::future_home_root())
}

pub fn panel_dir(root: &Path, id: &str) -> PathBuf {
    root.join(id)
}

/// Read and validate one panel's manifest.
pub fn load(root: &Path, id: &str) -> Result<PanelManifest, String> {
    if !valid_id(id) {
        return Err(format!("invalid panel id {id:?}"));
    }
    let path = panel_dir(root, id).join("app.json");
    let raw = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let manifest: PanelManifest = serde_json::from_str(&raw)
        .map_err(|error| format!("invalid {}: {error}", path.display()))?;
    validate(root, id, &manifest)?;
    Ok(manifest)
}

fn validate(root: &Path, id: &str, manifest: &PanelManifest) -> Result<(), String> {
    if manifest.id != id {
        return Err(format!(
            "manifest id {:?} does not match directory {id:?}",
            manifest.id
        ));
    }
    let title = manifest.title.trim();
    if title.is_empty() || title.chars().count() > 80 {
        return Err("title must be 1–80 characters".to_string());
    }
    if let Some(description) = &manifest.description {
        if description.chars().count() > 240 {
            return Err("description must be at most 240 characters".to_string());
        }
    }
    for (label, value) in [
        ("entry", Some(&manifest.entry)),
        ("backend", manifest.backend.as_ref()),
    ] {
        let Some(value) = value else { continue };
        let relative = Path::new(value);
        if relative.components().any(|part| {
            matches!(
                part,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        }) {
            return Err(format!("{label} must be a relative path inside the panel"));
        }
        let file = panel_dir(root, id).join(relative);
        if !file.is_file() {
            return Err(format!("{label} {value:?} does not exist"));
        }
    }
    Ok(())
}

/// Every panel directory, invalid manifests included: a broken panel must be
/// visible in the list (and say why), not silently absent.
pub fn scan(root: &Path) -> Result<Vec<PanelSummary>, Error> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut panels = Vec::new();
    for entry in entries.flatten() {
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(_) => continue,
        };
        if !file_type.is_dir() {
            continue;
        }
        let id = entry.file_name().to_string_lossy().into_owned();
        if id.starts_with('.') || !valid_id(&id) {
            continue;
        }
        // A directory without a manifest is not a panel: the root also holds
        // `logs/` and `data/`-style scaffolding, and listing those as broken
        // panels would make `future panel check` fail on a healthy install.
        if !panel_dir(root, &id).join("app.json").is_file() {
            continue;
        }
        match load(root, &id) {
            Ok(manifest) => panels.push(PanelSummary {
                id,
                title: manifest.title,
                description: manifest.description,
                icon: manifest.icon,
                has_backend: manifest.backend.is_some(),
                pinned: false,
                status: PanelStatus::Ok,
                error: None,
                created_at: manifest.created_at,
                draft: manifest.draft,
            }),
            Err(error) => panels.push(PanelSummary {
                id: id.clone(),
                title: id,
                description: None,
                icon: None,
                has_backend: false,
                pinned: false,
                status: PanelStatus::Invalid,
                error: Some(error),
                created_at: None,
                draft: false,
            }),
        }
    }
    panels.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(panels)
}

/// Rewrite a panel's display name and description in `app.json`, preserving
/// every other field verbatim. The whole manifest is validated before the file
/// is replaced, so an edit can never turn a working panel into an invalid one.
pub fn update_meta(
    root: &Path,
    id: &str,
    title: &str,
    description: Option<&str>,
) -> Result<PanelManifest, String> {
    let path = panel_dir(root, id).join("app.json");
    let raw = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut value: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|error| format!("invalid {}: {error}", path.display()))?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| format!("invalid {}: expected a JSON object", path.display()))?;
    let title = title.trim();
    let description = description.map(str::trim).filter(|text| !text.is_empty());
    match description {
        Some(text) => {
            object.insert(
                "description".to_string(),
                serde_json::Value::String(text.to_string()),
            );
        }
        None => {
            object.remove("description");
        }
    }
    object.insert(
        "title".to_string(),
        serde_json::Value::String(title.to_string()),
    );
    let manifest: PanelManifest = serde_json::from_value(value.clone())
        .map_err(|error| format!("invalid {}: {error}", path.display()))?;
    validate(root, id, &manifest)?;
    let mut rendered = serde_json::to_string_pretty(&value)
        .map_err(|error| format!("cannot serialise {}: {error}", path.display()))?;
    rendered.push('\n');
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, rendered)
        .map_err(|error| format!("cannot write {}: {error}", temp.display()))?;
    std::fs::rename(&temp, &path).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        format!("cannot replace {}: {error}", path.display())
    })?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_kebab_and_bounded() {
        for good in ["ab", "system-monitor", "trade-os", "a1"] {
            assert!(valid_id(good), "{good}");
        }
        for bad in ["", "a", "Panel", "a_b", "-ab", "ab-", "a b", "面板"] {
            assert!(!valid_id(bad), "{bad}");
        }
    }

    #[test]
    fn a_manifest_must_match_its_directory() {
        let root = std::env::temp_dir().join(format!("futureos-panel-{}", std::process::id()));
        let dir = root.join("demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "ok").unwrap();
        std::fs::write(dir.join("app.json"), r#"{"id":"other","title":"Demo"}"#).unwrap();
        assert!(load(&root, "demo").unwrap_err().contains("does not match"));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn metadata_edit_keeps_other_fields_and_validates() {
        let root = std::env::temp_dir().join(format!("futureos-panel-edit-{}", std::process::id()));
        let dir = root.join("demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "ok").unwrap();
        std::fs::write(
            dir.join("app.json"),
            r#"{"id":"demo","title":"Old","description":"Old text","icon":"gauge","custom":{"keep":true}}"#,
        )
        .unwrap();

        let updated =
            update_meta(&root, "demo", "  New name  ", Some("  Fresh description ")).unwrap();
        assert_eq!(updated.title, "New name");
        assert_eq!(updated.description.as_deref(), Some("Fresh description"));
        let raw: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("app.json")).unwrap()).unwrap();
        assert_eq!(raw["icon"], "gauge");
        assert_eq!(raw["custom"]["keep"], true);

        update_meta(&root, "demo", "Only title", None).unwrap();
        let raw: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("app.json")).unwrap()).unwrap();
        assert!(raw.get("description").is_none());

        assert!(update_meta(&root, "demo", "   ", None)
            .unwrap_err()
            .contains("title"));
        let long_title = "x".repeat(81);
        assert!(update_meta(&root, "demo", &long_title, None)
            .unwrap_err()
            .contains("title"));
        let long_description = "x".repeat(241);
        assert!(update_meta(&root, "demo", "Name", Some(&long_description))
            .unwrap_err()
            .contains("description"));
        // Rejected edits leave the file untouched.
        let after: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("app.json")).unwrap()).unwrap();
        assert_eq!(after["title"], "Only title");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_directory_without_a_manifest_is_not_a_panel() {
        let root = std::env::temp_dir().join(format!("futureos-panel-scan-{}", std::process::id()));
        std::fs::create_dir_all(root.join("logs")).unwrap();
        std::fs::create_dir_all(root.join(".state")).unwrap();
        let demo = root.join("demo");
        std::fs::create_dir_all(&demo).unwrap();
        std::fs::write(demo.join("index.html"), "ok").unwrap();
        std::fs::write(demo.join("app.json"), r#"{"id":"demo","title":"Demo"}"#).unwrap();
        let panels = scan(&root).unwrap();
        assert_eq!(panels.len(), 1, "{panels:?}");
        assert_eq!(panels[0].id, "demo");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn validate_rejects_missing_files_and_paths_outside_the_panel() {
        let root =
            std::env::temp_dir().join(format!("futureos-panel-validate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("app.json"), r#"{"id":"demo","title":"Demo"}"#).unwrap();
        // The default entry does not exist yet.
        assert!(load(&root, "demo").unwrap_err().contains("does not exist"));
        std::fs::write(dir.join("index.html"), "ok").unwrap();
        assert!(load(&root, "demo").is_ok());

        for (field, value, expected) in [
            ("entry", r#""../outside.html""#, "relative path"),
            ("entry", r#""/etc/hosts""#, "relative path"),
            ("backend", r#""missing.ts""#, "does not exist"),
        ] {
            std::fs::write(
                dir.join("app.json"),
                format!(r#"{{"id":"demo","title":"Demo","{field}":{value}}}"#),
            )
            .unwrap();
            let error = load(&root, "demo").unwrap_err();
            assert!(error.contains(expected), "{field}={value}: {error}");
        }

        for (title, expected) in [("", "title"), (&"x".repeat(81), "title")] {
            std::fs::write(
                dir.join("app.json"),
                serde_json::json!({"id": "demo", "title": title, "entry": "index.html"})
                    .to_string(),
            )
            .unwrap();
            assert!(load(&root, "demo").unwrap_err().contains(expected));
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_draft_manifest_is_scanned_as_draft() {
        let root =
            std::env::temp_dir().join(format!("futureos-panel-draft-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "ok").unwrap();
        std::fs::write(
            dir.join("app.json"),
            r#"{"id":"demo","title":"Demo","draft":true}"#,
        )
        .unwrap();
        let panels = scan(&root).unwrap();
        assert_eq!(panels.len(), 1);
        assert!(panels[0].draft);
        assert_eq!(panels[0].status, PanelStatus::Ok);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_legacy_panels_layout_migrates_to_apps() {
        let home =
            std::env::temp_dir().join(format!("futureos-apps-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let legacy = home.join("panels");
        let demo = legacy.join("demo");
        std::fs::create_dir_all(legacy.join("logs")).unwrap();
        std::fs::create_dir_all(&demo).unwrap();
        std::fs::write(demo.join("index.html"), "ok").unwrap();
        std::fs::write(
            demo.join("panel.json"),
            r#"{"id":"demo","title":"Demo","entry":"index.html"}"#,
        )
        .unwrap();
        std::fs::write(legacy.join("panels.json"), r#"{"version":1}"#).unwrap();
        std::fs::write(legacy.join("logs").join("panel-host.log"), "log").unwrap();

        let root = apps_root(&home);
        assert_eq!(root, home.join("apps"));
        assert!(!legacy.exists());
        assert!(root.join("demo").join("app.json").is_file());
        assert!(!root.join("demo").join("panel.json").exists());
        assert!(root.join("apps.json").is_file());
        assert!(root.join("logs").join("app-host.log").is_file());
        // The migrated directory loads like any other app.
        let manifest = load(&root, "demo").unwrap();
        assert_eq!(manifest.title, "Demo");
        let _ = std::fs::remove_dir_all(&home);
    }
}
