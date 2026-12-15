//! Panels: small local apps made of HTML/JS and an optional TypeScript backend.
//!
//! One TypeScript service hosts every panel on one loopback port; the part in
//! this module is discovery, scaffolding and the supervisor. The HTTP runtime and
//! its contract are documented in `runtime/main.ts` and `docs/guide/panels.md`.

pub mod conversation;
pub mod defaults;
pub mod git;
pub mod manifest;
pub mod remove;
pub mod runtime;
pub mod server;
pub mod setup;
pub mod skill;
pub mod state;
pub mod workspace;

use std::path::Path;

use serde::Serialize;
use serde_json::Value;

pub use manifest::{valid_id, PanelManifest, PanelStatus, PanelSummary};
pub use remove::{remove, RemoveReport};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelsSnapshot {
    pub panels: Vec<PanelSummary>,
    pub server_running: bool,
    pub runtime: Option<server::RuntimeInfo>,
    pub error: Option<String>,
}

/// Everything the list needs: directories, pins, runtime discovery, and the
/// live service's per-panel status when it happens to be running.
pub fn list() -> PanelsSnapshot {
    let root = manifest::root();
    let state = state::read(&root);
    let mut error = None;
    let mut panels = match manifest::scan(&root) {
        Ok(panels) => panels,
        Err(scan_error) => {
            error = Some(scan_error.to_string());
            Vec::new()
        }
    };
    panels = state::applied(panels, &state);
    // Existing panels created before panels were Git-managed (or by a version
    // that did not initialise them) get their repository on the first scan.
    // Best effort: an init failure is logged and never hides a panel.
    for panel in &panels {
        if panel.status == PanelStatus::Invalid {
            continue;
        }
        let dir = manifest::panel_dir(&root, &panel.id);
        if let Err(git_error) = git::ensure_repo(&dir) {
            tracing::warn!(
                event = "panel_git_init_failed",
                panel = %panel.id,
                %git_error,
                "FutureOS: could not initialise the panel Git repository"
            );
        }
    }
    let mut server_running = false;
    if let Some(health) = server::running_health() {
        match health {
            Ok(value) => {
                server_running = true;
                let live = value
                    .get("panels")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for panel in &mut panels {
                    if let Some(entry) = live
                        .iter()
                        .find(|entry| entry.get("id").and_then(Value::as_str) == Some(&panel.id))
                    {
                        if entry.get("ok").and_then(Value::as_bool) == Some(false) {
                            panel.status = PanelStatus::BackendError;
                            panel.error = entry
                                .get("error")
                                .and_then(Value::as_str)
                                .map(str::to_string);
                        }
                    }
                }
            }
            Err(health_error) => {
                if error.is_none() {
                    error = Some(health_error);
                }
            }
        }
    }
    PanelsSnapshot {
        panels,
        server_running,
        runtime: server::runtime_info(),
        error,
    }
}

pub fn set_pinned(id: &str, pinned: bool) -> Result<(), String> {
    if !valid_id(id) {
        return Err(format!("invalid panel id {id:?}"));
    }
    state::set_pinned(&manifest::root(), id, pinned).map_err(|error| error.to_string())
}

/// Move a panel by drag-and-drop. `pinned` is the target group and `index` the
/// insertion point in that group; crossing groups flips the pin state.
pub fn move_panel(id: &str, pinned: bool, index: usize) -> Result<(), String> {
    if !valid_id(id) {
        return Err(format!("invalid panel id {id:?}"));
    }
    state::move_panel(&manifest::root(), id, pinned, index).map_err(|error| error.to_string())
}

/// Edit a panel's display name and description in `panel.json`, keeping the
/// other manifest fields untouched. The panel repository records the change
/// (best effort) so a UI edit sits in the history like an Agent edit.
pub fn update_meta(
    id: &str,
    title: &str,
    description: Option<&str>,
) -> Result<PanelManifest, String> {
    if !valid_id(id) {
        return Err(format!("invalid panel id {id:?}"));
    }
    let root = manifest::root();
    let updated = manifest::update_meta(&root, id, title, description)?;
    let dir = manifest::panel_dir(&root, id);
    if let Err(error) = git::commit_path(&dir, "panel.json", "Update panel name and description") {
        tracing::warn!(
            event = "panel_meta_commit_failed",
            panel = %id,
            %error,
            "FutureOS: could not commit the panel metadata change"
        );
    }
    Ok(updated)
}

fn write(path: &Path, contents: &str) -> Result<(), String> {
    std::fs::write(path, contents).map_err(|error| format!("{}: {error}", path.display()))
}

/// Scaffold a panel. The directory name is the id, and `panel.json` must agree,
/// so both are written together.
pub fn create(
    id: &str,
    title: &str,
    description: Option<&str>,
) -> Result<std::path::PathBuf, String> {
    let title = title.trim();
    if !valid_id(id) {
        return Err(
            "panel id must be 2–48 characters: lowercase letters, digits and dashes".to_string(),
        );
    }
    if title.is_empty() || title.chars().count() > 80 {
        return Err("title must be 1–80 characters".to_string());
    }
    let root = manifest::root();
    let dir = manifest::panel_dir(&root, id);
    if dir.exists() {
        return Err(format!("panel {id} already exists at {}", dir.display()));
    }
    std::fs::create_dir_all(dir.join("data")).map_err(|error| error.to_string())?;
    let manifest = serde_json::json!({
        "id": id,
        "title": title,
        "description": description.unwrap_or(""),
        "entry": "index.html",
        "backend": "server.ts",
        "createdAt": chrono::Utc::now().to_rfc3339(),
        "version": 1,
        "draft": true,
    });
    write(
        &dir.join("panel.json"),
        &serde_json::to_string_pretty(&manifest).expect("manifest serializes"),
    )?;
    write(&dir.join("index.html"), runtime::TEMPLATE_INDEX)?;
    write(&dir.join("app.js"), runtime::TEMPLATE_APP_JS)?;
    write(&dir.join("style.css"), runtime::TEMPLATE_STYLE_CSS)?;
    write(&dir.join("server.ts"), runtime::TEMPLATE_SERVER_TS)?;
    if let Err(error) = git::ensure_repo(&dir) {
        tracing::warn!(
            event = "panel_git_init_failed",
            panel = id,
            %error,
            "FutureOS: could not initialise the new panel's Git repository"
        );
    }
    Ok(dir)
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckReport {
    pub id: String,
    pub ok: bool,
    pub entry_status: Option<u16>,
    /// First-response latency of the entry request, wall clock on the client
    /// side of the loopback call — the same thing a browser pays when opening
    /// the panel. The runtime preloads the backend when the session is minted,
    /// so this is also the request that overlaps with the startup work.
    pub entry_ms: Option<u64>,
    pub backend_status: Option<u16>,
    /// Latency of the first backend request (`/api/__health`), covering the
    /// module import when the preload has not finished yet.
    pub backend_ms: Option<u64>,
    pub routes: Vec<String>,
    pub error: Option<String>,
    /// The panel still carries `"draft": true`; check fails until the agent
    /// clears it after finishing the panel.
    pub draft: bool,
}

/// End-to-end check used by the skill and by `future panel check`: manifest,
/// entry response, backend import and health, all against the real server.
pub fn check(id: &str) -> CheckReport {
    let root = manifest::root();
    let mut report = CheckReport {
        id: id.to_string(),
        ok: false,
        entry_status: None,
        entry_ms: None,
        backend_status: None,
        backend_ms: None,
        routes: Vec::new(),
        error: None,
        draft: false,
    };
    let manifest = match manifest::load(&root, id) {
        Ok(manifest) => manifest,
        Err(error) => {
            report.error = Some(error);
            return report;
        }
    };
    report.draft = manifest.draft;
    let started = match server::ensure_started_tracked(false) {
        Ok((info, started)) => (info, started),
        Err(error) => {
            report.error = Some(error);
            return report;
        }
    };
    let (_, started_here) = started;
    let result = (|| -> Result<(), String> {
        let (base, session) = server::session(id)?;
        let entry_started = std::time::Instant::now();
        let entry = server::request("GET", &format!("{base}/p/{id}/"), &[], None)?;
        report.entry_ms = Some(entry_started.elapsed().as_millis() as u64);
        report.entry_status = Some(entry.status);
        if !(200..300).contains(&entry.status) {
            return Err(format!("entry returned {}", entry.status));
        }
        if manifest.backend.is_some() {
            let backend_started = std::time::Instant::now();
            let response = server::request(
                "GET",
                &format!("{base}/p/{id}/api/__health"),
                &[("authorization", &format!("Bearer {session}"))],
                None,
            )?;
            report.backend_ms = Some(backend_started.elapsed().as_millis() as u64);
            report.backend_status = Some(response.status);
            let value = response
                .json()
                .map_err(|error| format!("backend health was not JSON: {error}"))?;
            if let Some(routes) = value.get("routes").and_then(Value::as_array) {
                report.routes = routes
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
            }
            if report.backend_status != Some(200) {
                return Err(value
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("backend health failed")
                    .to_string());
            }
        }
        Ok(())
    })();
    if started_here {
        server::stop();
    }
    match result {
        Ok(()) => report.ok = true,
        Err(error) => report.error = Some(error),
    }
    if report.draft {
        report.ok = false;
        if report.error.is_none() {
            report.error = Some(
                "panel is still marked draft — set \"draft\": false in panel.json when it is ready"
                    .to_string(),
            );
        }
    }
    report
}
