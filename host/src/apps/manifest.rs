//! App manifests and directory scanning.
//!
//! A app's identity is its directory name; `app.json` only describes it.
//! Discovery is a scan, never a registry, so an agent that writes a new directory
//! is picked up without a second bookkeeping step.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Error;

/// A app id: lowercase kebab, 2–48 characters. The directory name must be the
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

/// An action id: lowercase kebab, 1–48 characters. Action ids are unique
/// within one app and are the name `future app action <id> <action>` takes.
pub fn valid_action_id(id: &str) -> bool {
    if !(1..=48).contains(&id.len()) {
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

/// An action path is an app-local backend API path: it starts with `/api/`,
/// has no `..` segments, double slashes, fragments or whitespace, and stays
/// under this app's `/a/<id>/api` prefix.
pub fn valid_action_path(path: &str) -> bool {
    if path.len() > 512
        || !path.starts_with("/api/")
        || path.len() <= "/api/".len()
        || path.contains("//")
        || path.contains('#')
        || path.contains('\\')
        || path.chars().any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return false;
    }
    path.split('/')
        .all(|segment| segment != ".." && segment != ".")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppAction {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default = "default_action_method")]
    pub method: String,
    pub path: String,
}

fn default_action_method() -> String {
    "GET".to_string()
}

/// Default cache lifetime of one widget summary.
pub const WIDGET_DEFAULT_TTL_SECONDS: u32 = 60;
pub const WIDGET_MIN_TTL_SECONDS: u32 = 5;
pub const WIDGET_MAX_TTL_SECONDS: u32 = 3600;
pub const WIDGET_MAX_FIELDS: usize = 6;

/// A read-only summary the app's backend serves for its card on the app list.
/// The host fetches `path` with a normal per-app session and keeps only the
/// declared fields, so the card needs no iframe and no page session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppWidget {
    /// App-local GET route returning the summary as JSON (`/api/...`).
    pub path: String,
    #[serde(default = "default_widget_ttl")]
    pub ttl_seconds: u32,
    /// Optional JSON key (flat or dotted) of a short text line to show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Optional JSON key of the summary's update time (ISO 8601 or epoch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    /// Values shown as labelled metrics, in declaration order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<AppWidgetField>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppWidgetField {
    pub label: String,
    /// Flat or dotted path into the summary JSON (`cpu`, `stats.today`).
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suffix: Option<String>,
}

fn default_widget_ttl() -> u32 {
    WIDGET_DEFAULT_TTL_SECONDS
}

/// A widget key is a dotted path of ASCII letters, digits, `_` and `-`.
pub fn valid_widget_key(key: &str) -> bool {
    if key.is_empty() || key.len() > 64 {
        return false;
    }
    key.split('.').all(|segment| {
        !segment.is_empty()
            && segment.len() <= 32
            && segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppManifest {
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
    /// Still being built by an agent. `future app new` scaffolds with this
    /// set; the app page shows a "being made" state instead of the scaffold
    /// until the agent clears it, and `future app check` refuses to pass a
    /// draft so the flow cannot lose that last step.
    #[serde(default)]
    pub draft: bool,
    /// Actions the agent or CLI may invoke by id. Each runs one of the app's
    /// own `/api/...` routes through the local app service.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<AppAction>,
    /// Run this app's backend in its own worker thread (`worker_threads`) so
    /// synchronous work in its routes cannot stall other apps' requests.
    #[serde(default)]
    pub isolate: bool,
    /// Optional read-only summary for the app's card on the list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widget: Option<AppWidget>,
}

fn default_entry() -> String {
    "index.html".to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppStatus {
    Ok,
    Invalid,
    BackendError,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSummary {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub icon: Option<String>,
    pub has_backend: bool,
    pub pinned: bool,
    pub status: AppStatus,
    pub error: Option<String>,
    pub created_at: Option<String>,
    pub draft: bool,
    /// The manifest declares a `widget` summary card.
    pub has_widget: bool,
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

pub fn app_dir(root: &Path, id: &str) -> PathBuf {
    root.join(id)
}

/// Read and validate one app's manifest.
pub fn load(root: &Path, id: &str) -> Result<AppManifest, String> {
    if !valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    let path = app_dir(root, id).join("app.json");
    let raw = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let manifest: AppManifest = serde_json::from_str(&raw)
        .map_err(|error| format!("invalid {}: {error}", path.display()))?;
    validate(root, id, &manifest)?;
    Ok(manifest)
}

fn validate(root: &Path, id: &str, manifest: &AppManifest) -> Result<(), String> {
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
            return Err(format!("{label} must be a relative path inside the app"));
        }
        let file = app_dir(root, id).join(relative);
        if !file.is_file() {
            return Err(format!("{label} {value:?} does not exist"));
        }
    }
    if !manifest.actions.is_empty() && manifest.backend.is_none() {
        return Err("actions require a backend (add \"backend\" to app.json)".to_string());
    }
    if let Some(widget) = &manifest.widget {
        validate_widget(manifest, widget)?;
    }
    let mut action_ids = std::collections::HashSet::new();
    for action in &manifest.actions {
        if !valid_action_id(&action.id) {
            return Err(format!(
                "invalid action id {:?} (use 1–48 lowercase letters, digits and dashes)",
                action.id
            ));
        }
        if !action_ids.insert(action.id.as_str()) {
            return Err(format!("duplicate action id {:?}", action.id));
        }
        if let Some(title) = &action.title {
            if title.trim().is_empty() || title.chars().count() > 80 {
                return Err(format!(
                    "action {:?} title must be 1–80 characters",
                    action.id
                ));
            }
        }
        if let Some(description) = &action.description {
            if description.chars().count() > 240 {
                return Err(format!(
                    "action {:?} description must be at most 240 characters",
                    action.id
                ));
            }
        }
        let method = action.method.trim().to_ascii_uppercase();
        if !matches!(method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE") {
            return Err(format!(
                "action {:?} has unsupported method {:?} (use GET, POST, PUT, PATCH or DELETE)",
                action.id, action.method
            ));
        }
        if !valid_action_path(&action.path) {
            return Err(format!(
                "action {:?} path {:?} must be an app-local path starting with /api/ (no .., //, # or whitespace)",
                action.id, action.path
            ));
        }
    }
    Ok(())
}

fn validate_widget(manifest: &AppManifest, widget: &AppWidget) -> Result<(), String> {
    if manifest.backend.is_none() {
        return Err("widget requires a backend (add \"backend\" to app.json)".to_string());
    }
    if !valid_action_path(&widget.path) {
        return Err(format!(
            "widget path {:?} must be an app-local path starting with /api/ (no .., //, # or whitespace)",
            widget.path
        ));
    }
    if !(WIDGET_MIN_TTL_SECONDS..=WIDGET_MAX_TTL_SECONDS).contains(&widget.ttl_seconds) {
        return Err(format!(
            "widget ttlSeconds must be {WIDGET_MIN_TTL_SECONDS}–{WIDGET_MAX_TTL_SECONDS}"
        ));
    }
    if widget.fields.len() > WIDGET_MAX_FIELDS {
        return Err(format!(
            "widget declares at most {WIDGET_MAX_FIELDS} fields"
        ));
    }
    if widget.fields.is_empty() && widget.text.is_none() {
        return Err("widget must declare at least one field or a text key".to_string());
    }
    let mut keys = std::collections::HashSet::new();
    for field in &widget.fields {
        let label = field.label.trim();
        if label.is_empty() || label.chars().count() > 40 {
            return Err("widget field label must be 1–40 characters".to_string());
        }
        if !valid_widget_key(&field.key) {
            return Err(format!(
                "widget field {:?} has invalid key {:?}",
                field.label, field.key
            ));
        }
        if !keys.insert(field.key.as_str()) {
            return Err(format!("duplicate widget field key {:?}", field.key));
        }
        for (name, value) in [
            ("prefix", field.prefix.as_ref()),
            ("suffix", field.suffix.as_ref()),
        ] {
            if let Some(text) = value {
                if text.chars().count() > 12 || text.chars().any(char::is_control) {
                    return Err(format!(
                        "widget field {:?} {name} must be at most 12 characters",
                        field.label
                    ));
                }
            }
        }
    }
    for (name, key) in [
        ("text", widget.text.as_ref()),
        ("updatedAt", widget.updated_at.as_ref()),
    ] {
        if let Some(key) = key {
            if !valid_widget_key(key) {
                return Err(format!("widget {name} key {key:?} is invalid"));
            }
        }
    }
    Ok(())
}

/// Every app directory, invalid manifests included: a broken app must be
/// visible in the list (and say why), not silently absent.
pub fn scan(root: &Path) -> Result<Vec<AppSummary>, Error> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut apps = Vec::new();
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
        // A directory without a manifest is not a app: the root also holds
        // `logs/` and `data/`-style scaffolding, and listing those as broken
        // apps would make `future app check` fail on a healthy install.
        if !app_dir(root, &id).join("app.json").is_file() {
            continue;
        }
        match load(root, &id) {
            Ok(manifest) => apps.push(AppSummary {
                id,
                title: manifest.title,
                description: manifest.description,
                icon: manifest.icon,
                has_backend: manifest.backend.is_some(),
                pinned: false,
                status: AppStatus::Ok,
                error: None,
                created_at: manifest.created_at,
                draft: manifest.draft,
                has_widget: manifest.widget.is_some(),
            }),
            Err(error) => apps.push(AppSummary {
                id: id.clone(),
                title: id,
                description: None,
                icon: None,
                has_backend: false,
                pinned: false,
                status: AppStatus::Invalid,
                error: Some(error),
                created_at: None,
                draft: false,
                has_widget: false,
            }),
        }
    }
    apps.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(apps)
}

/// Rewrite a app's display name and description in `app.json`, preserving
/// every other field verbatim. The whole manifest is validated before the file
/// is replaced, so an edit can never turn a working app into an invalid one.
pub fn update_meta(
    root: &Path,
    id: &str,
    title: &str,
    description: Option<&str>,
) -> Result<AppManifest, String> {
    let path = app_dir(root, id).join("app.json");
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
    let manifest: AppManifest = serde_json::from_value(value.clone())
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
        for bad in ["", "a", "App", "a_b", "-ab", "ab-", "a b", "面板"] {
            assert!(!valid_id(bad), "{bad}");
        }
    }

    #[test]
    fn a_manifest_must_match_its_directory() {
        let root = std::env::temp_dir().join(format!("futureos-app-{}", std::process::id()));
        let dir = root.join("demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "ok").unwrap();
        std::fs::write(dir.join("app.json"), r#"{"id":"other","title":"Demo"}"#).unwrap();
        assert!(load(&root, "demo").unwrap_err().contains("does not match"));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn metadata_edit_keeps_other_fields_and_validates() {
        let root = std::env::temp_dir().join(format!("futureos-app-edit-{}", std::process::id()));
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
    fn a_directory_without_a_manifest_is_not_a_app() {
        let root = std::env::temp_dir().join(format!("futureos-app-scan-{}", std::process::id()));
        std::fs::create_dir_all(root.join("logs")).unwrap();
        std::fs::create_dir_all(root.join(".state")).unwrap();
        let demo = root.join("demo");
        std::fs::create_dir_all(&demo).unwrap();
        std::fs::write(demo.join("index.html"), "ok").unwrap();
        std::fs::write(demo.join("app.json"), r#"{"id":"demo","title":"Demo"}"#).unwrap();
        let apps = scan(&root).unwrap();
        assert_eq!(apps.len(), 1, "{apps:?}");
        assert_eq!(apps[0].id, "demo");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn validate_rejects_missing_files_and_paths_outside_the_app() {
        let root =
            std::env::temp_dir().join(format!("futureos-app-validate-{}", std::process::id()));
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
        let root = std::env::temp_dir().join(format!("futureos-app-draft-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "ok").unwrap();
        std::fs::write(
            dir.join("app.json"),
            r#"{"id":"demo","title":"Demo","draft":true}"#,
        )
        .unwrap();
        let apps = scan(&root).unwrap();
        assert_eq!(apps.len(), 1);
        assert!(apps[0].draft);
        assert_eq!(apps[0].status, AppStatus::Ok);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn action_declarations_are_validated() {
        let root =
            std::env::temp_dir().join(format!("futureos-app-actions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "ok").unwrap();
        std::fs::write(dir.join("server.ts"), "export const routes = {};").unwrap();
        let write = |actions: serde_json::Value| {
            std::fs::write(
                dir.join("app.json"),
                serde_json::json!({
                    "id": "demo",
                    "title": "Demo",
                    "backend": "server.ts",
                    "actions": actions,
                })
                .to_string(),
            )
            .unwrap();
        };

        write(serde_json::json!([
            {"id": "refresh", "title": "Refresh", "description": "Reload data", "method": "POST", "path": "/api/refresh"},
            {"id": "status", "path": "/api/status?full=1"},
        ]));
        let manifest = load(&root, "demo").unwrap();
        assert_eq!(manifest.actions.len(), 2);
        assert_eq!(manifest.actions[0].method, "POST");
        assert_eq!(manifest.actions[1].method, "GET");

        let cases = [
            (
                serde_json::json!([{"id": "a", "path": "/api/x"}, {"id": "a", "path": "/api/y"}]),
                "duplicate",
            ),
            (
                serde_json::json!([{"id": "Bad_Id", "path": "/api/x"}]),
                "invalid action id",
            ),
            (
                serde_json::json!([{"id": "-x", "path": "/api/x"}]),
                "invalid action id",
            ),
            (serde_json::json!([{"id": "a", "path": "api/x"}]), "/api/"),
            (serde_json::json!([{"id": "a", "path": "/status"}]), "/api/"),
            (
                serde_json::json!([{"id": "a", "path": "/api/../escape"}]),
                "/api/",
            ),
            (serde_json::json!([{"id": "a", "path": "/api//x"}]), "/api/"),
            (
                serde_json::json!([{"id": "a", "path": "/api/x#frag"}]),
                "/api/",
            ),
            (
                serde_json::json!([{"id": "a", "path": "/api/x y"}]),
                "/api/",
            ),
            (serde_json::json!([{"id": "a", "path": "/api/"}]), "/api/"),
            (
                serde_json::json!([{"id": "a", "method": "TRACE", "path": "/api/x"}]),
                "unsupported method",
            ),
            (
                serde_json::json!([{"id": "a", "title": "   ", "path": "/api/x"}]),
                "title",
            ),
            (
                serde_json::json!([{"id": "a", "description": "x".repeat(241), "path": "/api/x"}]),
                "description",
            ),
        ];
        for (actions, expected) in cases {
            write(actions.clone());
            let error = load(&root, "demo").unwrap_err();
            assert!(error.contains(expected), "{actions}: {error}");
        }

        // Actions need a backend to route to.
        std::fs::write(
            dir.join("app.json"),
            serde_json::json!({"id": "demo", "title": "Demo", "actions": [{"id": "a", "path": "/api/x"}]})
                .to_string(),
        )
        .unwrap();
        assert!(load(&root, "demo").unwrap_err().contains("backend"));

        // Metadata edits keep the declared actions verbatim.
        std::fs::write(
            dir.join("app.json"),
            serde_json::json!({
                "id": "demo", "title": "Demo", "backend": "server.ts",
                "actions": [{"id": "refresh", "actionPath": "/api/refresh", "path": "/api/refresh", "method": "POST"}],
            })
            .to_string(),
        )
        .unwrap();
        let updated = update_meta(&root, "demo", "Renamed", None).unwrap();
        assert_eq!(updated.title, "Renamed");
        assert_eq!(updated.actions.len(), 1);
        assert_eq!(updated.actions[0].id, "refresh");
        let raw: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("app.json")).unwrap()).unwrap();
        assert_eq!(raw["actions"][0]["actionPath"], "/api/refresh");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn widget_declarations_are_validated() {
        let root = std::env::temp_dir().join(format!("futureos-app-widget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "ok").unwrap();
        std::fs::write(dir.join("server.ts"), "export const routes = {};").unwrap();
        let write = |widget: serde_json::Value| {
            std::fs::write(
                dir.join("app.json"),
                serde_json::json!({
                    "id": "demo",
                    "title": "Demo",
                    "backend": "server.ts",
                    "widget": widget,
                })
                .to_string(),
            )
            .unwrap();
        };

        write(serde_json::json!({
            "path": "/api/summary",
            "fields": [
                {"label": "CPU", "key": "cpu", "suffix": "%"},
                {"label": "Stats", "key": "stats.today"},
            ],
            "text": "note",
            "updatedAt": "at",
        }));
        let manifest = load(&root, "demo").unwrap();
        let widget = manifest.widget.expect("widget parsed");
        assert_eq!(widget.ttl_seconds, WIDGET_DEFAULT_TTL_SECONDS);
        assert_eq!(widget.fields.len(), 2);
        assert_eq!(widget.fields[0].suffix.as_deref(), Some("%"));
        assert!(scan(&root).unwrap()[0].has_widget);

        write(serde_json::json!({"path": "/api/summary", "ttlSeconds": 5}));
        assert!(load(&root, "demo").unwrap_err().contains("field or a text"));

        let cases = [
            (
                serde_json::json!({"path": "api/summary", "text": "note"}),
                "/api/",
            ),
            (
                serde_json::json!({"path": "/api/../x", "text": "note"}),
                "/api/",
            ),
            (
                serde_json::json!({"path": "/api/summary", "text": "note", "ttlSeconds": 4}),
                "ttlSeconds",
            ),
            (
                serde_json::json!({"path": "/api/summary", "text": "note", "ttlSeconds": 3601}),
                "ttlSeconds",
            ),
            (
                serde_json::json!({
                    "path": "/api/summary",
                    "fields": (0..7)
                        .map(|index| serde_json::json!({"label": format!("F{index}"), "key": format!("k{index}")}))
                        .collect::<Vec<_>>(),
                }),
                "at most",
            ),
            (
                serde_json::json!({"path": "/api/summary", "fields": [{"label": "   ", "key": "cpu"}]}),
                "label",
            ),
            (
                serde_json::json!({"path": "/api/summary", "fields": [{"label": "CPU", "key": "cpu..x"}]}),
                "invalid key",
            ),
            (
                serde_json::json!({"path": "/api/summary", "fields": [
                    {"label": "CPU", "key": "cpu"},
                    {"label": "CPU2", "key": "cpu"},
                ]}),
                "duplicate widget field",
            ),
            (
                serde_json::json!({"path": "/api/summary", "text": "note", "updatedAt": "bad key"}),
                "updatedAt",
            ),
            (
                serde_json::json!({"path": "/api/summary", "fields": [{"label": "CPU", "key": "cpu", "suffix": "1234567890123"}]}),
                "suffix",
            ),
        ];
        for (widget, expected) in cases {
            write(widget.clone());
            let error = load(&root, "demo").unwrap_err();
            assert!(error.contains(expected), "{widget}: {error}");
        }

        // A widget needs a backend route to call.
        std::fs::write(
            dir.join("app.json"),
            serde_json::json!({
                "id": "demo", "title": "Demo",
                "widget": {"path": "/api/summary", "text": "note"},
            })
            .to_string(),
        )
        .unwrap();
        assert!(load(&root, "demo").unwrap_err().contains("backend"));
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
