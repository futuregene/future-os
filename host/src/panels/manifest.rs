//! Panel manifests and directory scanning.
//!
//! A panel's identity is its directory name; `panel.json` only describes it.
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

pub fn root() -> PathBuf {
    crate::future_home_root().join("panels")
}

pub fn panel_dir(root: &Path, id: &str) -> PathBuf {
    root.join(id)
}

/// Read and validate one panel's manifest.
pub fn load(root: &Path, id: &str) -> Result<PanelManifest, String> {
    if !valid_id(id) {
        return Err(format!("invalid panel id {id:?}"));
    }
    let path = panel_dir(root, id).join("panel.json");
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
        if relative.is_absolute()
            || relative
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
        {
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
        if !panel_dir(root, &id).join("panel.json").is_file() {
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
        std::fs::write(dir.join("panel.json"), r#"{"id":"other","title":"Demo"}"#).unwrap();
        assert!(load(&root, "demo").unwrap_err().contains("does not match"));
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
        std::fs::write(demo.join("panel.json"), r#"{"id":"demo","title":"Demo"}"#).unwrap();
        let panels = scan(&root).unwrap();
        assert_eq!(panels.len(), 1, "{panels:?}");
        assert_eq!(panels[0].id, "demo");
        std::fs::remove_dir_all(&root).ok();
    }
}
