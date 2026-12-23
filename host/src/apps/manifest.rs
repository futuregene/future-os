//! App manifests and directory scanning.
//!
//! A app's identity is its directory name; `app.json` only describes it.
//! Discovery is a scan, never a registry, so an agent that writes a new directory
//! is picked up without a second bookkeeping step.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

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
    /// Optional JSON key of a numeric series (at most 24 points) shown as a
    /// small trend sparkline on the card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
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
/// A display scalar in a lite component: a string for labels/values or a
/// JSON number/bool for static data. Kept typed so number formatting survives
/// serialization to the desktop (`12` stays `12`, not `12.0`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LiteValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LiteSource {
    /// App-local read-only route, starting with `/api/`.
    pub api: String,
    /// Optional dot-separated selection inside the JSON response
    /// (`summary.today.tokens`, `rows.0.value`). Absent uses the whole body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiteBarItem {
    pub label: String,
    pub value: f64,
}

/// One read-only component in a declarative lite app. Every variant carries
/// either inline data, or exactly one `source` (an app backend read-only GET
/// route) — validation enforces the choice.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum LiteComponent {
    Metric {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<LiteValue>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<LiteSource>,
    },
    Text {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<LiteSource>,
    },
    List {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        items: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<LiteSource>,
    },
    Table {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        columns: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rows: Option<Vec<Vec<LiteValue>>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<LiteSource>,
    },
    Bar {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        items: Option<Vec<LiteBarItem>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<LiteSource>,
    },
    Line {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        points: Option<Vec<f64>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<LiteSource>,
    },
}

/// A declarative, native-rendered lite app. The desktop renders `components`
/// with its own theme and components instead of hosting an iframe; data is
/// either inline or read from the app's own read-only backend route.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LiteApp {
    /// Optional heading shown above the component grid; the manifest `title`
    /// stays the card/app name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Auto-refresh interval in seconds (5–3600). Absent means manual refresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_seconds: Option<u32>,
    pub components: Vec<LiteComponent>,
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
    /// Declarative lite app: FutureOS renders the listed components natively,
    /// so the app needs no iframe, page entry or frontend JavaScript. Backward
    /// compatible: absent for ordinary HTML/JS apps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lite: Option<LiteApp>,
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
    /// Safe operations the palette / automation can invoke directly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<AppAction>,
    /// Present for a lite app so the desktop knows to render it natively.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lite: Option<LiteApp>,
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

/// A lite component's one-line display string: 1–`max` characters, no
/// control characters. (`text` may contain newlines and tabs.)
fn lite_line(index: usize, field: &str, value: &str, max: usize) -> Result<(), String> {
    let length = value.chars().count();
    if value.trim().is_empty() || length > max || value.chars().any(|ch| ch.is_control()) {
        return Err(format!(
            "lite component {index}: {field} must be 1–{max} single-line characters"
        ));
    }
    Ok(())
}

fn lite_optional_line(
    index: usize,
    field: &str,
    value: Option<&str>,
    max: usize,
) -> Result<(), String> {
    match value {
        Some(text) => lite_line(index, field, text, max),
        None => Ok(()),
    }
}

fn lite_text_value(index: usize, field: &str, value: &LiteValue, max: usize) -> Result<(), String> {
    match value {
        LiteValue::String(text) => {
            if text.trim().is_empty() || text.chars().count() > max {
                return Err(format!(
                    "lite component {index}: {field} string must be 1–{max} characters"
                ));
            }
            if text.chars().any(|ch| ch.is_control()) {
                return Err(format!(
                    "lite component {index}: {field} string must be a single line"
                ));
            }
        }
        LiteValue::Int(_) => {}
        LiteValue::Float(number) if !number.is_finite() => {
            return Err(format!(
                "lite component {index}: {field} must be a finite number"
            ));
        }
        LiteValue::Float(_) | LiteValue::Bool(_) => {}
    }
    Ok(())
}

fn lite_source_valid(index: usize, source: &LiteSource, has_backend: bool) -> Result<(), String> {
    if !has_backend {
        return Err(format!(
            "lite component {index}: source requires a backend (add \"backend\" to app.json)"
        ));
    }
    if !valid_action_path(&source.api) {
        return Err(format!(
            "lite component {index}: source api {:?} must be an app-local read-only path starting with /api/ (no .., //, # or whitespace)",
            source.api
        ));
    }
    if let Some(path) = &source.path {
        if path.trim().is_empty()
            || path.len() > 160
            || path.split('.').any(|segment| {
                segment.is_empty()
                    || !segment
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            })
        {
            return Err(format!(
                "lite component {index}: source path {:?} must be dot-separated keys or indexes (letters, digits, _ and -)",
                source.path.as_deref().unwrap_or("")
            ));
        }
    }
    Ok(())
}

fn lite_data_choice<T>(
    index: usize,
    field: &str,
    inline: Option<&T>,
    source: Option<&LiteSource>,
    has_backend: bool,
) -> Result<(), String> {
    match (inline, source) {
        (Some(_), Some(_)) => Err(format!(
            "lite component {index}: {field} needs either inline data or \"source\", not both"
        )),
        (None, None) => Err(format!(
            "lite component {index}: {field} needs inline data or \"source\""
        )),
        (_, Some(source)) => lite_source_valid(index, source, has_backend),
        _ => Ok(()),
    }
}

fn validate_lite(manifest: &AppManifest, lite: &LiteApp) -> Result<(), String> {
    if let Some(title) = &lite.title {
        if title.trim().is_empty()
            || title.chars().count() > 80
            || title.chars().any(|ch| ch.is_control())
        {
            return Err("lite.title must be 1–80 single-line characters".to_string());
        }
    }
    if let Some(seconds) = lite.refresh_seconds {
        if !(5..=3600).contains(&seconds) {
            return Err("lite.refreshSeconds must be between 5 and 3600".to_string());
        }
    }
    if lite.components.is_empty() {
        return Err("lite.components must list at least one component".to_string());
    }
    if lite.components.len() > 32 {
        return Err("lite.components may list at most 32 components".to_string());
    }
    let has_backend = manifest.backend.is_some();
    for (index, component) in lite.components.iter().enumerate() {
        match component {
            LiteComponent::Metric {
                label,
                unit,
                hint,
                value,
                source,
            } => {
                let label = label
                    .as_deref()
                    .ok_or_else(|| format!("lite component {index}: metric label is required"))?;
                lite_line(index, "metric label", label, 60)?;
                lite_optional_line(index, "metric unit", unit.as_deref(), 16)?;
                lite_optional_line(index, "metric hint", hint.as_deref(), 160)?;
                lite_data_choice(index, "value", value.as_ref(), source.as_ref(), has_backend)?;
                if let Some(value) = value {
                    lite_text_value(index, "metric value", value, 80)?;
                }
            }
            LiteComponent::Text {
                title,
                text,
                source,
            } => {
                lite_optional_line(index, "title", title.as_deref(), 80)?;
                lite_data_choice(index, "text", text.as_ref(), source.as_ref(), has_backend)?;
                if let Some(text) = text {
                    let length = text.chars().count();
                    if text.trim().is_empty()
                        || length > 2000
                        || text
                            .chars()
                            .any(|ch| ch.is_control() && ch != '\n' && ch != '\t')
                    {
                        return Err(format!(
                            "lite component {index}: text must be 1–2000 characters"
                        ));
                    }
                }
            }
            LiteComponent::List {
                title,
                items,
                source,
            } => {
                lite_optional_line(index, "title", title.as_deref(), 80)?;
                lite_data_choice(index, "items", items.as_ref(), source.as_ref(), has_backend)?;
                if let Some(items) = items {
                    if items.len() > 50 {
                        return Err(format!(
                            "lite component {index}: list may hold at most 50 items"
                        ));
                    }
                    for item in items {
                        lite_line(index, "list item", item, 200)?;
                    }
                }
            }
            LiteComponent::Table {
                title,
                columns,
                rows,
                source,
            } => {
                lite_optional_line(index, "title", title.as_deref(), 80)?;
                if columns.is_empty() || columns.len() > 8 {
                    return Err(format!(
                        "lite component {index}: table columns must hold 1–8 column names"
                    ));
                }
                for column in columns {
                    lite_line(index, "table column", column, 40)?;
                }
                lite_data_choice(index, "rows", rows.as_ref(), source.as_ref(), has_backend)?;
                if let Some(rows) = rows {
                    if rows.len() > 100 {
                        return Err(format!(
                            "lite component {index}: table may hold at most 100 rows"
                        ));
                    }
                    for row in rows {
                        if row.len() != columns.len() {
                            return Err(format!(
                                "lite component {index}: every table row must have {} cells",
                                columns.len()
                            ));
                        }
                        for cell in row {
                            lite_text_value(index, "table cell", cell, 200)?;
                        }
                    }
                }
            }
            LiteComponent::Bar {
                title,
                items,
                source,
            } => {
                lite_optional_line(index, "title", title.as_deref(), 80)?;
                lite_data_choice(index, "items", items.as_ref(), source.as_ref(), has_backend)?;
                if let Some(items) = items {
                    if items.len() > 50 {
                        return Err(format!(
                            "lite component {index}: bar chart may hold at most 50 items"
                        ));
                    }
                    for item in items {
                        lite_line(index, "bar label", &item.label, 60)?;
                        if !item.value.is_finite() {
                            return Err(format!(
                                "lite component {index}: bar value must be a finite number"
                            ));
                        }
                    }
                }
            }
            LiteComponent::Line {
                title,
                points,
                source,
            } => {
                lite_optional_line(index, "title", title.as_deref(), 80)?;
                lite_data_choice(
                    index,
                    "points",
                    points.as_ref(),
                    source.as_ref(),
                    has_backend,
                )?;
                if let Some(points) = points {
                    if points.len() > 200 {
                        return Err(format!(
                            "lite component {index}: line chart may hold at most 200 points"
                        ));
                    }
                    if points.iter().any(|point| !point.is_finite()) {
                        return Err(format!(
                            "lite component {index}: line points must be finite numbers"
                        ));
                    }
                }
            }
        }
    }
    Ok(())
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
        // A lite app is rendered natively; its `entry` (default index.html) is
        // never requested, so it does not have to exist.
        if label == "entry" && manifest.lite.is_some() {
            continue;
        }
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
    if let Some(lite) = &manifest.lite {
        validate_lite(manifest, lite)?;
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
    if widget.fields.is_empty() && widget.text.is_none() && widget.series.is_none() {
        return Err("widget must declare at least one field, text or series key".to_string());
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
        ("series", widget.series.as_ref()),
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
            Ok(manifest) => apps.push(summarize(id, manifest)),
            Err(error) => apps.push(invalid_summary(id, error)),
        }
    }
    apps.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(apps)
}

fn summarize(id: String, manifest: AppManifest) -> AppSummary {
    AppSummary {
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
        actions: manifest.actions,
        lite: manifest.lite,
    }
}

fn invalid_summary(id: String, error: String) -> AppSummary {
    AppSummary {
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
        actions: Vec::new(),
        lite: None,
    }
}

/// Files whose existence `validate` checked. A cached valid app is only valid
/// while they still exist; edits to their contents do not change the summary.
fn manifest_dependencies(root: &Path, id: &str, manifest: &AppManifest) -> Vec<PathBuf> {
    let dir = app_dir(root, id);
    let mut files = Vec::new();
    if manifest.lite.is_none() {
        files.push(dir.join(&manifest.entry));
    }
    if let Some(backend) = &manifest.backend {
        files.push(dir.join(backend));
    }
    files
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

impl FileStamp {
    fn of(metadata: &std::fs::Metadata) -> Option<Self> {
        Some(Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
        })
    }
}

#[derive(Clone)]
struct CachedApp {
    manifest: FileStamp,
    dependencies: Vec<PathBuf>,
    summary: AppSummary,
}

#[derive(Default)]
struct RootScanCache {
    apps: HashMap<String, CachedApp>,
}

static SCAN_CACHE: OnceLock<Mutex<HashMap<PathBuf, RootScanCache>>> = OnceLock::new();

fn scan_cache() -> &'static Mutex<HashMap<PathBuf, RootScanCache>> {
    SCAN_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The catalogue snapshot used by the desktop's five-second list poll.
///
/// `scan` reads and validates every manifest on every call. For a thousand
/// apps that repeats the same JSON parsing and entry/backend checks every few
/// seconds even when nothing changed. This incremental variant keeps only the
/// derived summary and revalidates `app.json` by size + modification time plus
/// whether the declared entry/backend files still exist. Invalid manifests are
/// never cached, so fixing a missing file is picked up immediately; edits,
/// adds and removals invalidate the affected summary on the next scan.
pub fn scan_cached(root: &Path) -> Result<Vec<AppSummary>, Error> {
    let mut cache = scan_cache()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let entry = cache.entry(root.to_path_buf()).or_default();
    scan_with_cache(root, &mut entry.apps)
}

fn scan_with_cache(
    root: &Path,
    cached: &mut HashMap<String, CachedApp>,
) -> Result<Vec<AppSummary>, Error> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            cached.clear();
            return Ok(Vec::new());
        }
        Err(error) => return Err(error.into()),
    };
    let mut apps = Vec::new();
    let mut next = HashMap::new();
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
        let manifest_path = app_dir(root, &id).join("app.json");
        let Ok(metadata) = std::fs::metadata(&manifest_path) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let stamp = FileStamp::of(&metadata);
        let reusable = stamp.and_then(|stamp| {
            let saved = cached.get(&id)?;
            (saved.manifest == stamp && saved.dependencies.iter().all(|path| path.is_file()))
                .then(|| saved.clone())
        });
        if let Some(saved) = reusable {
            apps.push(saved.summary.clone());
            next.insert(id, saved);
            continue;
        }
        match load(root, &id) {
            Ok(manifest) => {
                let dependencies = manifest_dependencies(root, &id, &manifest);
                let summary = summarize(id.clone(), manifest);
                // Without a modification time there is no reliable cheap
                // invalidation, so keep the fresh summary out of the cache.
                if let Some(stamp) = stamp.filter(|stamp| stamp.modified.is_some()) {
                    next.insert(
                        id,
                        CachedApp {
                            manifest: stamp,
                            dependencies,
                            summary: summary.clone(),
                        },
                    );
                }
                apps.push(summary);
            }
            Err(error) => apps.push(invalid_summary(id, error)),
        }
    }
    *cached = next;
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
    fn scan_exposes_callable_actions_and_skips_them_for_invalid_apps() {
        let root =
            std::env::temp_dir().join(format!("futureos-app-scan-actions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let demo = root.join("demo");
        std::fs::create_dir_all(&demo).unwrap();
        std::fs::write(demo.join("index.html"), "ok").unwrap();
        std::fs::write(demo.join("server.ts"), "export default {};").unwrap();
        std::fs::write(
            demo.join("app.json"),
            r#"{"id":"demo","title":"Demo","backend":"server.ts","actions":[{"id":"summary","title":"Summary","method":"GET","path":"/api/summary"}]}"#,
        )
        .unwrap();
        let apps = scan(&root).unwrap();
        assert_eq!(apps[0].actions.len(), 1);
        assert_eq!(apps[0].actions[0].id, "summary");
        assert_eq!(apps[0].actions[0].method, "GET");
        assert_eq!(apps[0].actions[0].path, "/api/summary");

        std::fs::write(demo.join("app.json"), "{not json").unwrap();
        let apps = scan(&root).unwrap();
        assert!(apps[0].actions.is_empty());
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
            "series": "history",
        }));
        let manifest = load(&root, "demo").unwrap();
        let widget = manifest.widget.expect("widget parsed");
        assert_eq!(widget.ttl_seconds, WIDGET_DEFAULT_TTL_SECONDS);
        assert_eq!(widget.fields.len(), 2);
        assert_eq!(widget.fields[0].suffix.as_deref(), Some("%"));
        assert_eq!(widget.series.as_deref(), Some("history"));
        assert!(scan(&root).unwrap()[0].has_widget);

        write(serde_json::json!({"path": "/api/summary", "ttlSeconds": 5}));
        assert!(load(&root, "demo").unwrap_err().contains("series"));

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

    #[test]
    fn lite_manifests_validate_strictly_without_entry_or_backend() {
        let root = std::env::temp_dir().join(format!("futureos-app-lite-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("demo");
        std::fs::create_dir_all(&dir).unwrap();
        let write = |manifest: serde_json::Value| {
            std::fs::write(dir.join("app.json"), manifest.to_string()).unwrap();
        };

        // Every read-only component type validates with inline data; no
        // index.html exists and no service is needed.
        write(serde_json::json!({
            "id": "demo",
            "title": "Demo",
            "lite": {
                "title": "Overview",
                "refreshSeconds": 30,
                "components": [
                    {"type": "metric", "label": "CPU", "value": 12.5, "unit": "%", "hint": "now"},
                    {"type": "text", "title": "Note", "text": "Line one\nLine two"},
                    {"type": "list", "title": "Items", "items": ["a", "b"]},
                    {"type": "table", "title": "Rows", "columns": ["Name", "Value"], "rows": [["a", 1], ["b", true]]},
                    {"type": "bar", "title": "Bars", "items": [{"label": "a", "value": 3}]},
                    {"type": "line", "title": "Trend", "points": [1, 2.5, 3]}
                ]
            }
        }));
        let manifest = load(&root, "demo").expect("lite manifest loads without index.html");
        let lite = manifest.lite.expect("lite config");
        assert_eq!(lite.components.len(), 6);
        let apps = scan(&root).unwrap();
        assert_eq!(apps.len(), 1);
        assert!(apps[0].lite.is_some(), "summary carries the lite config");

        // One read-only backend source path may feed a component.
        std::fs::write(dir.join("server.ts"), "export const routes = {};").unwrap();
        write(serde_json::json!({
            "id": "demo",
            "title": "Demo",
            "backend": "server.ts",
            "lite": {
                "components": [
                    {"type": "metric", "label": "Tokens", "source": {"api": "/api/summary", "path": "today.tokens"}},
                    {"type": "table", "columns": ["A"], "source": {"api": "/api/summary", "path": "rows"}}
                ]
            }
        }));
        assert!(load(&root, "demo").is_ok());

        let invalid = |manifest: serde_json::Value, expected: &str| {
            write(manifest);
            let error = load(&root, "demo").unwrap_err();
            assert!(error.contains(expected), "{error}");
        };
        invalid(
            serde_json::json!({"id": "demo", "title": "Demo", "lite": {"components": []}}),
            "at least one",
        );
        invalid(
            serde_json::json!({"id": "demo", "title": "Demo", "lite": {"components": [{"type": "metric", "label": "X", "value": 1}], "extra": true}}),
            "unknown field",
        );
        invalid(
            serde_json::json!({"id": "demo", "title": "Demo", "lite": {"components": [{"type": "pie", "label": "X", "value": 1}]}}),
            "unknown variant",
        );
        invalid(
            serde_json::json!({"id": "demo", "title": "Demo", "lite": {"components": [{"type": "metric", "label": "X", "value": 1, "extra": 1}]}}),
            "unknown field",
        );
        invalid(
            serde_json::json!({"id": "demo", "title": "Demo", "lite": {"components": [{"type": "metric", "value": 1}]}}),
            "label is required",
        );
        invalid(
            serde_json::json!({"id": "demo", "title": "Demo", "lite": {"components": [{"type": "metric", "label": "X"}]}}),
            "needs inline data or \"source\"",
        );
        invalid(
            serde_json::json!({"id": "demo", "title": "Demo", "backend": "server.ts", "lite": {"components": [{"type": "metric", "label": "X", "value": 1, "source": {"api": "/api/x"}}]}}),
            "not both",
        );
        invalid(
            serde_json::json!({"id": "demo", "title": "Demo", "lite": {"components": [{"type": "metric", "label": "X", "source": {"api": "/api/x"}}]}}),
            "requires a backend",
        );
        invalid(
            serde_json::json!({"id": "demo", "title": "Demo", "backend": "server.ts", "lite": {"components": [{"type": "metric", "label": "X", "source": {"api": "../escape"}}]}}),
            "/api/",
        );
        invalid(
            serde_json::json!({"id": "demo", "title": "Demo", "backend": "server.ts", "lite": {"components": [{"type": "metric", "label": "X", "source": {"api": "/api/x", "path": "a[0]"}}]}}),
            "source path",
        );
        invalid(
            serde_json::json!({"id": "demo", "title": "Demo", "lite": {"refreshSeconds": 1, "components": [{"type": "metric", "label": "X", "value": 1}]}}),
            "refreshSeconds",
        );
        invalid(
            serde_json::json!({"id": "demo", "title": "Demo", "lite": {"components": [{"type": "table", "columns": [], "rows": []}]}}),
            "columns",
        );
        invalid(
            serde_json::json!({"id": "demo", "title": "Demo", "lite": {"components": [{"type": "table", "columns": ["A"], "rows": [["a", "b"]]}]}}),
            "cells",
        );
        invalid(
            serde_json::json!({"id": "demo", "title": "Demo", "lite": {"components": [{"type": "text", "text": ""}]}}),
            "text",
        );
        invalid(
            serde_json::json!({"id": "demo", "title": "Demo", "lite": {"components": [{"type": "bar", "items": [{"label": "X", "value": "high"}]}]}}),
            "invalid",
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn incremental_scan_reuses_summaries_and_revalidates_manifest_and_dependencies() {
        let root = std::env::temp_dir().join(format!("futureos-scan-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = app_dir(&root, "demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "<!doctype html>").unwrap();
        std::fs::write(dir.join("server.ts"), "export const routes = {};").unwrap();
        let write_manifest = |title: &str| {
            let manifest = serde_json::json!({
                "id": "demo",
                "title": title,
                "backend": "server.ts"
            });
            std::fs::write(dir.join("app.json"), manifest.to_string()).unwrap();
        };
        write_manifest("Alpha");

        let mut cache = HashMap::new();
        let first = scan_with_cache(&root, &mut cache).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].status, AppStatus::Ok);
        assert_eq!(first[0].title, "Alpha");
        assert!(cache.contains_key("demo"));

        // Mutate the cached summary: a second scan must clone it rather than
        // re-read app.json while its size/mtime and dependencies are unchanged.
        cache.get_mut("demo").unwrap().summary.title = "From cache".into();
        let second = scan_with_cache(&root, &mut cache).unwrap();
        assert_eq!(second[0].title, "From cache");

        // Editing app.json invalidates only that summary.
        write_manifest("Beta updated");
        let third = scan_with_cache(&root, &mut cache).unwrap();
        assert_eq!(third[0].title, "Beta updated");

        // Deleting a declared entry/backend file invalidates a cached valid
        // summary even though app.json itself did not change...
        std::fs::remove_file(dir.join("server.ts")).unwrap();
        let broken = scan_with_cache(&root, &mut cache).unwrap();
        assert_eq!(broken[0].status, AppStatus::Invalid);
        assert!(
            !cache.contains_key("demo"),
            "invalid summaries are not cached"
        );

        // ...and restoring the file recovers immediately, without a cache TTL.
        std::fs::write(dir.join("server.ts"), "export const routes = {};").unwrap();
        let recovered = scan_with_cache(&root, &mut cache).unwrap();
        assert_eq!(recovered[0].status, AppStatus::Ok);
        assert_eq!(recovered[0].title, "Beta updated");

        std::fs::remove_dir_all(&dir).unwrap();
        assert!(scan_with_cache(&root, &mut cache).unwrap().is_empty());
        assert!(cache.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
