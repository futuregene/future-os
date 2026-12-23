//! Apps: small local apps made of HTML/JS and an optional TypeScript backend.
//!
//! One TypeScript service hosts every app on one loopback port; the part in
//! this module is discovery, scaffolding and the supervisor. The HTTP runtime and
//! its contract are documented in `runtime/main.ts` and `docs/guide/apps.md`.

pub mod actions;
pub mod bench;
pub mod conversation;
pub mod defaults;
pub mod git;
pub mod manifest;
pub mod memory;
pub mod remove;
pub mod runtime;
pub mod server;
pub mod setup;
pub mod skill;
pub mod state;
pub mod status;
pub mod widget;
pub mod workspace;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::store;
use serde_json::Value;

pub use actions::ActionCall;
pub use git::{AppCommit, RollbackChange, RollbackReport, DEFAULT_HISTORY_LIMIT};
pub use manifest::{
    valid_action_id, valid_id, AppAction, AppManifest, AppStatus, AppSummary, AppWidget,
    AppWidgetField, LiteApp, LiteBarItem, LiteComponent, LiteSource, LiteValue,
};
pub use remove::{remove, RemoveReport};
pub use widget::{AppWidgetEntry, AppWidgetSummary, WidgetMetric};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppsSnapshot {
    pub apps: Vec<AppSummary>,
    pub server_running: bool,
    pub runtime: Option<server::RuntimeInfo>,
    pub error: Option<String>,
}

/// Roots whose setup has completed in this process. The desktop polls the
/// catalogue every five seconds; installing/upgrading starter apps and
/// preparing the shared workspace does not need to run on every poll.
static PREPARED_ROOTS: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();

fn prepare_root_once(root: &Path) {
    let roots = PREPARED_ROOTS.get_or_init(|| Mutex::new(HashSet::new()));
    let mut prepared = roots.lock().unwrap_or_else(|poison| poison.into_inner());
    if prepared.contains(root) && root.is_dir() {
        return;
    }
    prepared.remove(root);
    let mut ok = true;
    // The desktop applies the apps switch from its window; a headless host (and
    // the phone reading its catalogue over the remote lane) has no window, so
    // the first read reconciles the disk with the stored switch. Idempotent and
    // best effort: a setup failure must never hide the catalogue.
    if let Err(reconcile_error) = setup::reconcile() {
        ok = false;
        tracing::warn!(
            event = "apps_reconcile_failed",
            %reconcile_error,
            "FutureOS: could not reconcile the apps setup files"
        );
    }
    // All apps share one repository and workspace at the apps root; prepare
    // its shared files and fold legacy per-app repositories on the first scan.
    // Best effort: a failure is logged and never hides an app. A failed first
    // attempt is retried by the next poll instead of being remembered.
    if let Err(workspace_error) = workspace::prepare_root(root) {
        ok = false;
        tracing::warn!(
            event = "app_workspace_prepare_failed",
            %workspace_error,
            "FutureOS: could not prepare the shared apps workspace"
        );
    }
    if ok {
        prepared.insert(root.to_path_buf());
    }
}

/// Everything the list needs: directories, pins, runtime discovery, and the
/// live service's per-app status when it happens to be running.
pub fn list() -> AppsSnapshot {
    let root = manifest::root();
    prepare_root_once(&root);
    let state = state::read(&root);
    let mut error = None;
    let mut apps = match manifest::scan_cached(&root) {
        Ok(apps) => apps,
        Err(scan_error) => {
            error = Some(scan_error.to_string());
            Vec::new()
        }
    };
    apps = state::applied(apps, &state);
    let mut server_running = false;
    if let Some(health) = server::running_health() {
        match health {
            Ok(value) => {
                server_running = true;
                let live = value
                    .get("apps")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for app in &mut apps {
                    if let Some(entry) = live
                        .iter()
                        .find(|entry| entry.get("id").and_then(Value::as_str) == Some(&app.id))
                    {
                        if entry.get("ok").and_then(Value::as_bool) == Some(false) {
                            app.status = AppStatus::BackendError;
                            app.error = entry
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
    AppsSnapshot {
        apps,
        server_running,
        runtime: server::runtime_info(),
        error,
    }
}

pub fn set_pinned(id: &str, pinned: bool) -> Result<(), String> {
    if !valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    state::set_pinned(&manifest::root(), id, pinned).map_err(|error| error.to_string())
}

/// Move a app by drag-and-drop. `pinned` is the target group and `index` the
/// insertion point in that group; crossing groups flips the pin state.
pub fn move_app(id: &str, pinned: bool, index: usize) -> Result<(), String> {
    if !valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    state::move_app(&manifest::root(), id, pinned, index).map_err(|error| error.to_string())
}

/// Commit history touching one app's subdirectory in the shared workspace
/// repository, newest first, capped at `limit`.
pub fn history(id: &str, limit: usize) -> Result<Vec<AppCommit>, String> {
    git::history(&manifest::root(), id, limit)
}

/// Restore one app's tracked files to an earlier commit in the shared
/// workspace repository. `apply = false` is a dry run; `apply = true` records
/// one new forward commit containing only that app's paths.
pub fn rollback(id: &str, commit: &str, apply: bool) -> Result<RollbackReport, String> {
    git::rollback(&manifest::root(), id, commit, apply)
}

/// Render an app page at a historical commit for the live preview in the
/// history dialog (local styles and scripts are inlined; the tree is untouched).
pub fn preview_document(id: &str, commit: &str) -> Result<String, String> {
    git::preview_document(&manifest::root(), id, commit)
}

/// Edit a app's display name and description in `app.json`, keeping the
/// other manifest fields untouched. The app repository records the change
/// (best effort) so a UI edit sits in the history like an Agent edit.
pub fn update_meta(
    id: &str,
    title: &str,
    description: Option<&str>,
) -> Result<AppManifest, String> {
    if !valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    let root = manifest::root();
    let updated = manifest::update_meta(&root, id, title, description)?;
    let path = format!("{id}/app.json");
    if let Err(error) =
        git::commit_paths(&root, &[path.as_str()], "Update app name and description")
    {
        tracing::warn!(
            event = "app_meta_commit_failed",
            app = %id,
            %error,
            "FutureOS: could not commit the app metadata change"
        );
    }
    Ok(updated)
}

/// What the phone needs to send an in-app modification to the app's
/// conversation: the app workspace plus the latest short-enough conversation
/// to continue when one exists.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppModifyTarget {
    pub workspace: store::WorkspaceRecord,
    pub session_id: Option<String>,
    pub thread_id: Option<String>,
}

/// Prepare the destination of an app modification, matching the desktop's own
/// flow: the app workspace, and the latest active unarchived conversation in
/// it when its context is not already over [`conversation::MAX_CONTEXT_ENTRIES`].
pub async fn modify_target(id: &str) -> Result<AppModifyTarget, String> {
    let workspace = workspace::ensure_workspace(id)?;
    let latest = store::list_threads()
        .map_err(|error| error.to_string())?
        .into_iter()
        .filter(|thread| {
            thread.workspace_id == workspace.id
                && thread.app_id.as_deref() == Some(id)
                && thread.status == "active"
                && thread.archived_at.is_none()
        })
        .max_by_key(|thread| {
            thread
                .last_message_at
                .unwrap_or(thread.updated_at)
                .max(thread.created_at)
        });
    let mut session_id = None;
    let mut thread_id = None;
    if let Some(thread) = latest {
        let has_session = thread
            .agent_session_id
            .as_deref()
            .is_some_and(|value| !value.is_empty());
        if has_session {
            let usable = conversation::thread_context(&thread.id)
                .await
                .map(|context| !context.too_long)
                .unwrap_or(false);
            if usable {
                session_id = thread.agent_session_id.clone();
                thread_id = Some(thread.id);
            }
        }
    }
    Ok(AppModifyTarget {
        workspace,
        session_id,
        thread_id,
    })
}

fn write(path: &Path, contents: &str) -> Result<(), String> {
    std::fs::write(path, contents).map_err(|error| format!("{}: {error}", path.display()))
}

/// Scaffold a app. The directory name is the id, and `app.json` must agree,
/// so both are written together.
pub fn create(
    id: &str,
    title: &str,
    description: Option<&str>,
) -> Result<std::path::PathBuf, String> {
    let title = title.trim();
    if !valid_id(id) {
        return Err(
            "app id must be 2–48 characters: lowercase letters, digits and dashes".to_string(),
        );
    }
    if title.is_empty() || title.chars().count() > 80 {
        return Err("title must be 1–80 characters".to_string());
    }
    let root = manifest::root();
    let dir = manifest::app_dir(&root, id);
    if dir.exists() {
        return Err(format!("app {id} already exists at {}", dir.display()));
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
        &dir.join("app.json"),
        &serde_json::to_string_pretty(&manifest).expect("manifest serializes"),
    )?;
    write(&dir.join("index.html"), runtime::TEMPLATE_INDEX)?;
    write(&dir.join("app.js"), runtime::TEMPLATE_APP_JS)?;
    write(&dir.join("style.css"), runtime::TEMPLATE_STYLE_CSS)?;
    write(&dir.join("server.ts"), runtime::TEMPLATE_SERVER_TS)?;
    if let Err(error) = workspace::prepare_root(&root) {
        tracing::warn!(
            event = "app_workspace_prepare_failed",
            app = id,
            %error,
            "FutureOS: could not prepare the shared apps workspace"
        );
    } else {
        let path = format!("{id}/");
        if let Err(error) = git::commit_paths(&root, &[path.as_str()], "Create app") {
            tracing::warn!(
                event = "app_git_commit_failed",
                app = id,
                %error,
                "FutureOS: could not commit the new app"
            );
        }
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
    /// the app. The runtime preloads the backend when the session is minted,
    /// so this is also the request that overlaps with the startup work.
    pub entry_ms: Option<u64>,
    pub backend_status: Option<u16>,
    /// Latency of the first backend request (`/api/__health`), covering the
    /// module import when the preload has not finished yet.
    pub backend_ms: Option<u64>,
    pub routes: Vec<String>,
    /// One outcome per route an app declares in its manifest (`widget` and
    /// `actions`). The widget route is fetched with a read-only GET and must
    /// return 2xx JSON; action routes are matched against the advertised route
    /// table (method included) without invoking them, so check has no side
    /// effects.
    pub declared_routes: Vec<DeclaredRouteReport>,
    pub error: Option<String>,
    /// The app still carries `"draft": true`; check fails until the agent
    /// clears it after finishing the app.
    pub draft: bool,
}

/// One declared route's check outcome: `kind` is `"widget"` or `"action"`,
/// and `id` is the action id (`"widget"` for the card widget).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeclaredRouteReport {
    pub kind: String,
    pub id: String,
    pub method: String,
    pub path: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One API call a app's backend answered, as `future app api` prints it.
#[derive(Clone, Debug)]
pub struct ApiCall {
    pub status: u16,
    pub body: Vec<u8>,
}

impl ApiCall {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Normalize the path `future app api <id> [<path>]` takes. It is relative
/// to the app's `/api` prefix; an empty path means the health route, which
/// lists the routes the backend exposes.
fn api_path(path: &str) -> Result<String, String> {
    let trimmed = path.trim();
    let with_slash = if trimmed.is_empty() {
        "/__health".to_string()
    } else if trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        format!("/{trimmed}")
    };
    let path_only = with_slash.split('?').next().unwrap_or("");
    if path_only.starts_with("//") || path_only.split('/').any(|segment| segment == "..") {
        return Err(format!("invalid app API path {path:?}"));
    }
    Ok(with_slash)
}

fn api_method(method: &str) -> Result<String, String> {
    let upper = method.trim().to_ascii_uppercase();
    match upper.as_str() {
        "" | "GET" | "POST" | "PUT" | "PATCH" | "DELETE" => Ok(if upper.is_empty() {
            "GET".to_string()
        } else {
            upper
        }),
        other => Err(format!(
            "unsupported method {other:?} (use GET, POST, PUT, PATCH or DELETE)"
        )),
    }
}

/// Read what a app's backend serves: `path` is relative to `/a/<id>/api`
/// (an empty path asks the backend for its route list), so another
/// conversation can look at a app's data with `future app api <id> ...`
/// without knowing the loopback port or handling a session token.
pub fn api(id: &str, method: &str, path: &str, body: Option<&str>) -> Result<ApiCall, String> {
    if !manifest::valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    let root = manifest::root();
    let manifest = manifest::load(&root, id).map_err(|error| format!("{id}: {error}"))?;
    if manifest.backend.is_none() {
        return Err(format!(
            "app {id} has no backend (no \"backend\" in app.json), so it exposes no API; its files live under {}",
            manifest::app_dir(&root, id).join("data").display()
        ));
    }
    let method = api_method(method)?;
    let api_path = api_path(path)?;
    let (base, session) = server::session(id)?;
    let url = format!("{base}/a/{id}/api{api_path}");
    let auth = format!("Bearer {session}");
    let mut headers = vec![("authorization", auth.as_str())];
    if body.is_some() {
        headers.push(("content-type", "application/json"));
    }
    let response = server::request(&method, &url, &headers, body.map(str::as_bytes))?;
    Ok(ApiCall {
        status: response.status,
        body: response.body,
    })
}

/// End-to-end check used by the skill and by `future app check`: manifest,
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
        declared_routes: Vec::new(),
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
    let lite = manifest.lite.as_ref();
    // A static lite app has no page or backend to check: the manifest
    // validation above is the whole verification, and no service is started.
    if lite.is_some() && manifest.backend.is_none() {
        report.ok = true;
        return finish_check(report);
    }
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
        // Lite apps render natively: their entry page is never requested.
        if lite.is_none() {
            let entry_started = std::time::Instant::now();
            let entry = server::request("GET", &format!("{base}/a/{id}/"), &[], None)?;
            report.entry_ms = Some(entry_started.elapsed().as_millis() as u64);
            report.entry_status = Some(entry.status);
            if !(200..300).contains(&entry.status) {
                return Err(format!("entry returned {}", entry.status));
            }
        }
        if manifest.backend.is_some() {
            let backend_started = std::time::Instant::now();
            let response = server::request(
                "GET",
                &format!("{base}/a/{id}/api/__health"),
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
            if let Some(lite) = lite {
                let mut checked: Vec<String> = Vec::new();
                for source in lite_sources(lite) {
                    if checked.iter().any(|seen| seen == &source) {
                        continue;
                    }
                    let path_only = source.split('?').next().unwrap_or(&source);
                    let route = path_only.strip_prefix("/api").unwrap_or(path_only);
                    let has_route = report.routes.iter().any(|advertised| {
                        advertised == &format!("GET {route}")
                            || advertised == &format!("GET {path_only}")
                            || advertised == route
                            || advertised == path_only
                    });
                    if !has_route {
                        return Err(format!(
                            "lite source {source} has no GET route in the backend"
                        ));
                    }
                    let after_api = source.strip_prefix("/api").unwrap_or(&source);
                    let data = server::request(
                        "GET",
                        &format!("{base}/a/{id}/api{after_api}"),
                        &[("authorization", &format!("Bearer {session}"))],
                        None,
                    )?;
                    if !(200..300).contains(&data.status) {
                        return Err(format!("lite source {source} returned {}", data.status));
                    }
                    data.json().map_err(|error| {
                        format!("lite source {source} did not return JSON: {error}")
                    })?;
                    checked.push(source);
                }
            }
            // Manifest-declared routes are part of the app's contract too:
            // the widget route must be advertised as GET and answer JSON, and
            // every action's method + path must exist in the route table.
            report.declared_routes =
                check_declared_routes(&manifest, &base, &session, &report.routes);
            if let Some(error) = report
                .declared_routes
                .iter()
                .find(|route| !route.ok)
                .and_then(|route| route.error.clone())
            {
                return Err(error);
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
    finish_check(report)
}

/// Does the backend's `/__health` route table advertise `method path`?
/// Advertised keys are backend-local (`GET /summary` for `/api/summary`), and
/// a bare path key without a method matches any method, mirroring the
/// runtime's `routes[key] ?? routes[path]` lookup.
fn route_advertised(routes: &[String], method: &str, path: &str) -> bool {
    let declared = path.split('?').next().unwrap_or(path);
    let relative = declared.strip_prefix("/api").unwrap_or(declared);
    let wanted = method.trim().to_ascii_uppercase();
    routes.iter().any(|entry| {
        let mut parts = entry.split_whitespace();
        let first = parts.next().unwrap_or("");
        let (route_method, route_path) = match parts.next() {
            Some(route_path) => (Some(first.to_ascii_uppercase()), route_path),
            None => (None, first),
        };
        let route_path = route_path.split('?').next().unwrap_or(route_path);
        if route_path != declared && route_path != relative {
            return false;
        }
        route_method.is_none_or(|route_method| route_method == wanted)
    })
}

fn check_declared_routes(
    manifest: &AppManifest,
    base: &str,
    session: &str,
    routes: &[String],
) -> Vec<DeclaredRouteReport> {
    let id = &manifest.id;
    let mut results = Vec::new();
    if let Some(widget) = &manifest.widget {
        let method = "GET".to_string();
        let mut entry = DeclaredRouteReport {
            kind: "widget".to_string(),
            id: "widget".to_string(),
            method: method.clone(),
            path: widget.path.clone(),
            ok: false,
            error: None,
        };
        if !route_advertised(routes, &method, &widget.path) {
            entry.error = Some(format!(
                "widget route {method} {} is not advertised by the backend route table",
                widget.path
            ));
        } else {
            let url = format!("{base}/a/{id}{}", widget.path);
            match server::request(
                "GET",
                &url,
                &[("authorization", &format!("Bearer {session}"))],
                None,
            ) {
                Ok(response) if (200..300).contains(&response.status) => match response.json() {
                    Ok(_) => entry.ok = true,
                    Err(error) => {
                        entry.error = Some(format!(
                            "widget route {method} {} did not return JSON: {error}",
                            widget.path
                        ));
                    }
                },
                Ok(response) => {
                    let detail = serde_json::from_slice::<Value>(&response.body)
                        .ok()
                        .and_then(|value| {
                            value
                                .get("error")
                                .and_then(Value::as_str)
                                .map(|message| format!(": {message}"))
                        })
                        .unwrap_or_default();
                    entry.error = Some(format!(
                        "widget route {method} {} returned {}{detail}",
                        widget.path, response.status
                    ));
                }
                Err(error) => {
                    entry.error = Some(format!(
                        "widget route {method} {} failed: {error}",
                        widget.path
                    ));
                }
            }
        }
        results.push(entry);
    }
    for action in &manifest.actions {
        let method = action.method.trim().to_ascii_uppercase();
        let ok = route_advertised(routes, &method, &action.path);
        let error = if ok {
            None
        } else {
            Some(format!(
                "action {:?} route {method} {} is not advertised by the backend route table",
                action.id, action.path
            ))
        };
        results.push(DeclaredRouteReport {
            kind: "action".to_string(),
            id: action.id.clone(),
            method,
            path: action.path.clone(),
            ok,
            error,
        });
    }
    results
}

/// Every backend route a lite app reads through `source.api`.
fn lite_sources(lite: &LiteApp) -> Vec<String> {
    let mut sources = Vec::new();
    let mut push = |source: &LiteSource| {
        if !sources.iter().any(|seen: &String| seen == &source.api) {
            sources.push(source.api.clone());
        }
    };
    for component in &lite.components {
        match component {
            LiteComponent::Metric { source, .. }
            | LiteComponent::Text { source, .. }
            | LiteComponent::List { source, .. }
            | LiteComponent::Table { source, .. }
            | LiteComponent::Bar { source, .. }
            | LiteComponent::Line { source, .. } => {
                if let Some(source) = source {
                    push(source);
                }
            }
        }
    }
    sources
}

/// A draft never passes; make the draft reason visible when nothing else has
/// already failed so the asset cannot be reported as ready.
fn finish_check(mut report: CheckReport) -> CheckReport {
    if report.draft {
        report.ok = false;
        if report.error.is_none() {
            report.error = Some(
                "app is still marked draft — set \"draft\": false in app.json when it is ready"
                    .to_string(),
            );
        }
    }
    report
}

/// One app packaged for a remote client: its page with local CSS/JS/assets
/// inlined and the remote bridge installed, so a client without access to the
/// host's loopback port can render it.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAppBundle {
    pub app_id: String,
    pub title: String,
    /// The app session token the page's proxied `/api` calls must present.
    pub token: String,
    pub html: String,
}

/// Build the self-contained page for one app over the remote command lane.
///
/// The token is minted by the app host (the same call the desktop's own open
/// uses) and embedded in the page's bridge, so the remote client never learns
/// the loopback port.
pub fn remote_bundle(id: &str, theme: Option<&str>) -> Result<RemoteAppBundle, String> {
    if !valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    let root = manifest::root();
    let manifest = manifest::load(&root, id).map_err(|error| format!("{id}: {error}"))?;
    let (base, token) = server::session(id)?;
    let theme = match theme {
        Some("dark") => "dark",
        Some("light") => "light",
        _ => "",
    };
    let url = format!("{base}/a/{id}/__future_remote?token={token}&theme={theme}");
    let response = server::request("GET", &url, &[], None)?;
    if !(200..300).contains(&response.status) {
        let detail = response.json().ok().and_then(|value| {
            value
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
        return Err(format!(
            "app bundle for {id} returned {}{}",
            response.status,
            detail
                .map(|message| format!(": {message}"))
                .unwrap_or_default()
        ));
    }
    let value = response
        .json()
        .map_err(|error| format!("app bundle for {id}: {error}"))?;
    let html = value
        .get("html")
        .and_then(Value::as_str)
        .ok_or_else(|| "app bundle had no html".to_string())?
        .to_string();
    let touch_root = root.clone();
    let touch_id = id.to_string();
    let _ = std::thread::Builder::new()
        .name("apps-touch".to_string())
        .spawn(move || {
            let _ = state::touch(&touch_root, &touch_id);
        });
    Ok(RemoteAppBundle {
        app_id: id.to_string(),
        title: manifest.title,
        token,
        html,
    })
}

/// Mint a fresh session token for one app without rebuilding its remote page
/// bundle. A remote client that receives a 401 from a long-lived app can swap
/// the token in place instead of transferring the whole inlined HTML again.
pub fn remote_token(id: &str) -> Result<String, String> {
    if !valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    let root = manifest::root();
    manifest::load(&root, id).map_err(|error| format!("{id}: {error}"))?;
    let (_, token) = server::session(id)?;
    Ok(token)
}

fn valid_remote_resource_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn encode_remote_query(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// One static resource of a remote app, addressed by its content hash.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAppResource {
    /// App-relative logical path (`_shared/...` for shared assets).
    pub path: String,
    /// SHA-256 hex of the resource bytes.
    pub hash: String,
    pub size: u64,
    pub mime: String,
    /// Loopback runtime path serving these bytes.
    pub url: String,
}

/// The content-addressed resource inventory of one remote app. A client sends
/// the hashes it already cached as `have` and fetches only `missing` through
/// the hash-addressed asset route; the full HTML bundle stays available for
/// older clients.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAppManifest {
    pub app_id: String,
    pub title: String,
    #[serde(default)]
    pub theme: String,
    pub revision: String,
    pub entry: String,
    pub resources: Vec<RemoteAppResource>,
    #[serde(default)]
    pub missing: Vec<String>,
    #[serde(default)]
    pub unchanged: u32,
}

/// Fetch one app's remote resource manifest. `have` lists content hashes the
/// client already cached; only valid hashes are forwarded.
pub fn remote_manifest(
    id: &str,
    theme: Option<&str>,
    have: &[String],
) -> Result<RemoteAppManifest, String> {
    if !valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    let root = manifest::root();
    manifest::load(&root, id).map_err(|error| format!("{id}: {error}"))?;
    let base = server::ensure_started(true)?.url;
    let theme = match theme {
        Some("dark") => "dark",
        Some("light") => "light",
        _ => "",
    };
    let mut url = format!("{base}/a/{id}/__future_remote_manifest?theme={theme}");
    let valid_have: Vec<&str> = have
        .iter()
        .map(String::as_str)
        .filter(|hash| valid_remote_resource_hash(hash))
        .collect();
    if !valid_have.is_empty() {
        url.push_str("&have=");
        url.push_str(&valid_have.join(","));
    }
    let response = server::request("GET", &url, &[], None)?;
    if !(200..300).contains(&response.status) {
        let detail = response.json().ok().and_then(|value| {
            value
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
        return Err(format!(
            "app manifest for {id} returned {}{}",
            response.status,
            detail
                .map(|message| format!(": {message}"))
                .unwrap_or_default()
        ));
    }
    let parsed: RemoteAppManifest = serde_json::from_value(response.json()?)
        .map_err(|error| format!("app manifest for {id}: {error}"))?;
    let touch_root = root;
    let touch_id = id.to_string();
    let _ = std::thread::Builder::new()
        .name("apps-touch".to_string())
        .spawn(move || {
            let _ = state::touch(&touch_root, &touch_id);
        });
    Ok(parsed)
}

/// Fetch one content-addressed static resource of a remote app.
pub fn remote_resource(id: &str, hash: &str) -> Result<Vec<u8>, String> {
    if !valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    if !valid_remote_resource_hash(hash) {
        return Err(format!("invalid resource hash {hash:?}"));
    }
    let root = manifest::root();
    manifest::load(&root, id).map_err(|error| format!("{id}: {error}"))?;
    let base = server::ensure_started(true)?.url;
    let url = format!("{base}/a/{id}/__future_remote_asset/{hash}");
    let response = server::request("GET", &url, &[], None)?;
    if !(200..300).contains(&response.status) {
        return Err(format!(
            "app resource {hash} for {id} returned {}",
            response.status
        ));
    }
    Ok(response.body)
}

/// Fetch the remote page bridge script for one app with the token and theme
/// baked in. Incremental resource clients assemble the page locally and need
/// the same bridge the full HTML bundle installs.
pub fn remote_bridge(id: &str, token: &str, theme: Option<&str>) -> Result<String, String> {
    if !valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    let root = manifest::root();
    manifest::load(&root, id).map_err(|error| format!("{id}: {error}"))?;
    let base = server::ensure_started(true)?.url;
    let theme = match theme {
        Some("dark") => "dark",
        Some("light") => "light",
        _ => "",
    };
    let url = format!(
        "{base}/a/{id}/__future_remote_bridge?token={}&theme={theme}",
        encode_remote_query(token)
    );
    let response = server::request("GET", &url, &[], None)?;
    if !(200..300).contains(&response.status) {
        return Err(format!("app bridge for {id} returned {}", response.status));
    }
    String::from_utf8(response.body)
        .map_err(|error| format!("app bridge for {id} was not UTF-8: {error}"))
}

/// One proxied app reply: status, headers and raw body.
pub type RemoteHttpReply = (u16, Vec<(String, String)>, Vec<u8>);

/// Proxy one HTTP request from a remote app page to the host's loopback app
/// runtime. `path` is relative to `/a/<id>` (`/api/...` or a static asset).
pub fn remote_http(
    id: &str,
    token: &str,
    method: &str,
    path: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
) -> Result<RemoteHttpReply, String> {
    if !valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    if token.trim().is_empty() {
        return Err("app session token is required".to_string());
    }
    let method = api_method(method)?;
    let raw = path.trim();
    if !raw.starts_with('/') || raw.starts_with("//") {
        return Err(format!("invalid app path {path:?}"));
    }
    let path_only = raw.split('?').next().unwrap_or("");
    if path_only.split('/').any(|segment| segment == "..") {
        return Err(format!("invalid app path {path:?}"));
    }
    let base = server::ensure_started(true)?.url;
    let url = format!("{base}/a/{id}{raw}");
    let mut owned: Vec<(String, String)> = vec![(
        "authorization".to_string(),
        format!("Bearer {}", token.trim()),
    )];
    for (name, value) in headers {
        let lower = name.trim().to_ascii_lowercase();
        if !matches!(
            lower.as_str(),
            "content-type" | "accept" | "x-app-refresh" | "if-none-match"
        ) {
            continue;
        }
        if value.contains('\r') || value.contains('\n') {
            continue;
        }
        owned.push((lower, value.clone()));
    }
    let refs: Vec<(&str, &str)> = owned
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let response = server::request(&method, &url, &refs, body)?;
    Ok((response.status, response.headers, response.body))
}

/// Maximum UTF-8 byte length of HTML or text accepted by [`save_as_app`].
pub const SAVE_AS_APP_MAX_BYTES: usize = 2 * 1024 * 1024;
const SAVE_AS_APP_SLUG_MAX: usize = 40;
const SAVE_AS_APP_TITLE_MAX_CHARS: usize = 80;

/// Pull executable inline scripts into adjacent files. The app runtime's CSP is
/// `script-src 'self'`, so inline scripts in a saved artifact would otherwise
/// be blocked; external files keep the artifact interactive without weakening
/// the shared app security policy.
fn externalize_inline_scripts(html: &str) -> (String, Vec<(String, String)>) {
    let lower = html.to_ascii_lowercase();
    let mut scripts: Vec<(String, String)> = Vec::new();
    let mut out = String::with_capacity(html.len());
    let mut pos = 0usize;
    while let Some(relative) = lower[pos..].find("<script") {
        let start = pos + relative;
        let Some(gt_relative) = lower[start..].find('>') else {
            break;
        };
        let attrs_end = start + gt_relative;
        let body_start = attrs_end + 1;
        let Some(close_relative) = lower[body_start..].find("</script>") else {
            break;
        };
        let close = body_start + close_relative;
        let attrs = &html[start + "<script".len()..attrs_end];
        let body = &html[body_start..close];
        let attr_lower = attrs.to_ascii_lowercase();
        let is_module =
            attr_lower.contains("type=\"module\"") || attr_lower.contains("type='module'");
        let executable = !attr_lower.contains("src=")
            && (is_module
                || !attr_lower.contains("type=")
                || attr_lower.contains("text/javascript")
                || attr_lower.contains("application/javascript"));
        out.push_str(&html[pos..start]);
        if executable && !body.trim().is_empty() {
            let name = format!("saved-script-{}.js", scripts.len() + 1);
            let muted = attrs.trim_end();
            let defer =
                if !is_module && !attr_lower.contains("defer") && !attr_lower.contains("async") {
                    " defer"
                } else {
                    ""
                };
            out.push_str(&format!("<script{muted} src=\"./{name}\"{defer}></script>"));
            scripts.push((name, body.to_string()));
        } else {
            out.push_str(&html[start..close + "</script>".len()]);
        }
        pos = close + "</script>".len();
    }
    out.push_str(&html[pos..]);
    (out, scripts)
}

fn decode_html_entities(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&#34;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn find_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut quote: Option<u8> = None;
    let mut index = start + 1;
    while index < bytes.len() {
        let byte = bytes[index];
        match quote {
            Some(open) if byte == open => quote = None,
            Some(_) => {}
            None if byte == b'\'' || byte == b'"' => quote = Some(byte),
            None if byte == b'>' => return Some(index),
            None => {}
        }
        index += 1;
    }
    None
}

/// Inline `onclick`-style attributes are also blocked by `script-src 'self'`.
/// Move them into one external handler file: each element gets a data attribute
/// and an equivalent `addEventListener` binding (`return false` still cancels
/// the default action). Returns the rewritten page and the optional handler JS.
fn externalize_inline_handlers(html: &str) -> (String, Option<String>) {
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut cursor = 0usize;
    let mut handlers: Vec<(usize, String, String)> = Vec::new();
    let mut next_handler = 0usize;
    while cursor < html.len() {
        let Some(relative) = html[cursor..].find('<') else {
            out.push_str(&html[cursor..]);
            break;
        };
        let start = cursor + relative;
        if html[start..].starts_with("<!--") {
            let Some(close) = html[start + 4..].find("-->") else {
                out.push_str(&html[cursor..]);
                break;
            };
            let end = start + 4 + close + 3;
            out.push_str(&html[cursor..end]);
            cursor = end;
            continue;
        }
        let Some(next) = bytes.get(start + 1).copied() else {
            out.push_str(&html[cursor..]);
            break;
        };
        if !next.is_ascii_alphabetic() {
            out.push_str(&html[cursor..=start]);
            cursor = start + 1;
            continue;
        }
        let Some(end) = find_tag_end(bytes, start) else {
            out.push_str(&html[cursor..]);
            break;
        };
        out.push_str(&html[cursor..start]);
        let tag = &html[start..=end];
        let mut tag_end = 1usize;
        while tag_end < tag.len()
            && !tag.as_bytes()[tag_end].is_ascii_whitespace()
            && tag.as_bytes()[tag_end] != b'>'
            && tag.as_bytes()[tag_end] != b'/'
        {
            tag_end += 1;
        }
        let name = tag[1..tag_end].to_ascii_lowercase();
        let mut rewrites: Vec<(usize, usize)> = Vec::new();
        let mut tag_handlers: Vec<(String, String)> = Vec::new();
        let mut attr = tag_end;
        while attr < tag.len().saturating_sub(1) {
            let ws_start = attr;
            while attr < tag.len() && tag.as_bytes()[attr].is_ascii_whitespace() {
                attr += 1;
            }
            if attr >= tag.len() - 1 || tag.as_bytes()[attr] == b'/' {
                break;
            }
            let attr_start = attr;
            while attr < tag.len()
                && !tag.as_bytes()[attr].is_ascii_whitespace()
                && tag.as_bytes()[attr] != b'='
                && tag.as_bytes()[attr] != b'>'
                && tag.as_bytes()[attr] != b'/'
            {
                attr += 1;
            }
            let attr_name = tag[attr_start..attr].to_ascii_lowercase();
            while attr < tag.len() && tag.as_bytes()[attr].is_ascii_whitespace() {
                attr += 1;
            }
            let mut value = String::new();
            if attr < tag.len() && tag.as_bytes()[attr] == b'=' {
                attr += 1;
                while attr < tag.len() && tag.as_bytes()[attr].is_ascii_whitespace() {
                    attr += 1;
                }
                if attr < tag.len()
                    && (tag.as_bytes()[attr] == b'\'' || tag.as_bytes()[attr] == b'"')
                {
                    let quote = tag.as_bytes()[attr];
                    attr += 1;
                    let value_start = attr;
                    while attr < tag.len() && tag.as_bytes()[attr] != quote {
                        attr += 1;
                    }
                    value = tag[value_start..attr].to_string();
                    if attr < tag.len() {
                        attr += 1;
                    }
                } else {
                    let value_start = attr;
                    while attr < tag.len()
                        && !tag.as_bytes()[attr].is_ascii_whitespace()
                        && tag.as_bytes()[attr] != b'>'
                    {
                        attr += 1;
                    }
                    value = tag[value_start..attr].to_string();
                }
            }
            if let Some(event) = attr_name.strip_prefix("on") {
                if !event.is_empty()
                    && event.bytes().all(|byte| byte.is_ascii_alphabetic())
                    && !value.trim().is_empty()
                {
                    rewrites.push((ws_start, attr));
                    tag_handlers.push((event.to_string(), decode_html_entities(&value)));
                }
            }
        }
        let mut rewritten = tag.to_string();
        if !tag_handlers.is_empty() {
            for (start, end) in rewrites.into_iter().rev() {
                rewritten.replace_range(start..end, "");
            }
            let insert_at = if rewritten.ends_with("/>") {
                rewritten.len() - 2
            } else {
                rewritten.len() - 1
            };
            let marker = next_handler;
            next_handler += 1;
            rewritten.insert_str(
                insert_at,
                &format!(" data-future-saved-handler=\"{marker}\""),
            );
            for (event, code) in tag_handlers {
                handlers.push((marker, event, code));
            }
        }
        out.push_str(&rewritten);
        let body_end = if name == "script" || name == "style" {
            let lower = html[end + 1..].to_ascii_lowercase();
            let close_tag = format!("</{name}");
            match lower.find(&close_tag) {
                Some(relative) => {
                    let close_start = end + 1 + relative;
                    match html[close_start..].find('>') {
                        Some(gt) => close_start + gt + 1,
                        None => html.len(),
                    }
                }
                None => html.len(),
            }
        } else {
            end + 1
        };
        out.push_str(&html[end + 1..body_end]);
        cursor = body_end;
    }
    if handlers.is_empty() {
        return (out, None);
    }
    let mut script = String::from("(function(){\n");
    for (marker, event, code) in handlers {
        let selector = serde_json::to_string(&format!("[data-future-saved-handler=\"{marker}\"]"))
            .expect("selector serializes");
        let event_name = serde_json::to_string(&event).expect("event serializes");
        script.push_str(&format!(
            "  {{\n    const el = document.querySelector({selector});\n    if (el) {{\n      el.addEventListener({event_name}, function(event) {{\n        const result = (function(event) {{\n{code}\n        }}).call(this, event);\n        if (result === false) event.preventDefault();\n      }});\n    }}\n  }}\n"
        ));
    }
    script.push_str("})();\n");
    let tag = "<script src=\"./saved-handlers.js\" defer></script>";
    let lower = out.to_ascii_lowercase();
    let injected = if let Some(close) = lower.rfind("</body>") {
        format!("{}{}{}", &out[..close], tag, &out[close..])
    } else if let Some(close) = lower.rfind("</html>") {
        format!("{}{}{}", &out[..close], tag, &out[close..])
    } else {
        format!("{out}{tag}")
    };
    (injected, Some(script))
}

/// Save HTML or plain text from a conversation artifact as a page-only local
/// app (no backend, not a draft) and return its generated app id.
///
/// The id is a kebab-case slug of the title; when that directory already
/// exists a numeric suffix is appended, so an existing app is never
/// overwritten. A complete HTML document is written as-is, an HTML fragment is
/// wrapped in a minimal document with the title, and plain text is escaped
/// inside a `<pre>` so it renders as readable text. The new app is committed
/// to the shared apps workspace (best effort), like [`create`].
pub fn save_as_app(title: &str, html: &str) -> Result<String, String> {
    let raw = html.strip_prefix('\u{feff}').unwrap_or(html);
    if raw.len() > SAVE_AS_APP_MAX_BYTES {
        return Err(format!(
            "content is too large ({} bytes; maximum {SAVE_AS_APP_MAX_BYTES})",
            raw.len()
        ));
    }
    if raw.contains('\0') {
        return Err("content contains a NUL character".to_string());
    }
    if raw.trim().is_empty() {
        return Err("content is empty".to_string());
    }
    let mut title: String = title
        .trim()
        .chars()
        .take(SAVE_AS_APP_TITLE_MAX_CHARS)
        .collect();
    if title.is_empty() {
        title = "Saved app".to_string();
    }
    let base = app_slug(&title);
    if !manifest::valid_id(&base) {
        return Err(format!("could not derive an app id from title {title:?}"));
    }
    let root = manifest::root();
    std::fs::create_dir_all(&root).map_err(|error| format!("{}: {error}", root.display()))?;
    let (id, dir) = create_unique_app_dir(&root, &base)?;
    let written = (|| -> Result<(), String> {
        let manifest = serde_json::json!({
            "id": id,
            "title": title,
            "entry": "index.html",
            "createdAt": chrono::Utc::now().to_rfc3339(),
            "version": 1,
            "draft": false,
        });
        write(
            &dir.join("app.json"),
            &serde_json::to_string_pretty(&manifest).expect("manifest serializes"),
        )?;
        let rendered = render_saved_html(&title, raw);
        let (page, mut scripts) = externalize_inline_scripts(&rendered);
        let (page, handler_script) = externalize_inline_handlers(&page);
        if let Some(script) = handler_script {
            scripts.push(("saved-handlers.js".to_string(), script));
        }
        write(&dir.join("index.html"), &page)?;
        for (name, contents) in scripts {
            write(&dir.join(name), &contents)?;
        }
        Ok(())
    })();
    if let Err(error) = written {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(error);
    }
    if let Err(error) = workspace::prepare_root(&root) {
        tracing::warn!(
            event = "app_workspace_prepare_failed",
            app = %id,
            %error,
            "FutureOS: could not prepare the shared apps workspace"
        );
    } else {
        let path = format!("{id}/");
        if let Err(error) = git::commit_paths(&root, &[path.as_str()], "Save artifact as app") {
            tracing::warn!(
                event = "app_git_commit_failed",
                app = %id,
                %error,
                "FutureOS: could not commit the saved artifact app"
            );
        }
    }
    Ok(id)
}

/// Byte-input variant of [`save_as_app`] that explicitly rejects invalid UTF-8.
pub fn save_as_app_bytes(title: &str, bytes: &[u8]) -> Result<String, String> {
    let html = std::str::from_utf8(bytes)
        .map_err(|error| format!("content is not valid UTF-8: {error}"))?;
    save_as_app(title, html)
}

/// Alias used by the desktop command: create a page-only app from HTML/text.
pub fn create_from_html(title: &str, html: &str) -> Result<String, String> {
    save_as_app(title, html)
}

/// Lowercase kebab slug of a title, bounded to leave room for a conflict
/// suffix inside the 48-character app id limit.
fn app_slug(title: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !slug.is_empty() && slug.len() < SAVE_AS_APP_SLUG_MAX {
                slug.push('-');
            }
            pending_dash = false;
            if slug.len() < SAVE_AS_APP_SLUG_MAX {
                slug.push(ch.to_ascii_lowercase());
            }
        } else if !slug.is_empty() {
            pending_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.len() < 2 {
        "app".to_string()
    } else {
        slug
    }
}

fn app_id_with_suffix(base: &str, index: u32) -> String {
    if index <= 1 {
        return base.to_string();
    }
    let suffix = format!("-{index}");
    let trimmed = base.trim_end_matches('-');
    let limit = 48usize.saturating_sub(suffix.len());
    let prefix: String = trimmed.chars().take(limit).collect();
    let prefix = prefix.trim_end_matches('-');
    format!("{prefix}{suffix}")
}

/// Claim a fresh `<root>/<id>` directory atomically (`create_dir` fails when it
/// exists), trying `base`, `base-2`, `base-3`, … and never touching an existing
/// directory.
fn create_unique_app_dir(root: &Path, base: &str) -> Result<(String, std::path::PathBuf), String> {
    for index in 1..=10_000u32 {
        let id = app_id_with_suffix(base, index);
        if !manifest::valid_id(&id) {
            return Err(format!("generated app id {id:?} is invalid"));
        }
        let dir = manifest::app_dir(root, &id);
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok((id, dir)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("{}: {error}", dir.display())),
        }
    }
    Err(format!("could not find a free app directory for {base:?}"))
}

fn contains_html_tag(content: &str) -> bool {
    let bytes = content.as_bytes();
    bytes.iter().enumerate().any(|(index, byte)| {
        *byte == b'<'
            && bytes
                .get(index + 1)
                .is_some_and(|next| next.is_ascii_alphabetic() || *next == b'/' || *next == b'!')
    })
}

fn escape_html_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn render_saved_html(title: &str, content: &str) -> String {
    let trimmed = content.trim_start();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("<!doctype html") || lower.starts_with("<html") || lower.contains("<html")
    {
        return content.to_string();
    }
    let escaped_title = escape_html_text(title);
    let body = if contains_html_tag(content) {
        content.to_string()
    } else {
        format!(
            "<pre style=\"white-space: pre-wrap; word-break: break-word; margin: 0; padding: 16px; font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;\">{}</pre>",
            escape_html_text(content)
        )
    };
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{escaped_title}</title>\n</head>\n<body>\n{body}\n</body>\n</html>\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_paths_are_relative_to_the_api_prefix() {
        assert_eq!(api_path("").unwrap(), "/__health");
        assert_eq!(api_path("overview?range=7d").unwrap(), "/overview?range=7d");
        assert_eq!(api_path("/overview").unwrap(), "/overview");
        assert_eq!(api_path("  /snapshot  ").unwrap(), "/snapshot");
        assert!(api_path("../manifest").is_err());
        assert!(api_path("/a/../b").is_err());
        assert!(api_path("//evil.example/x").is_err());
    }

    #[test]
    fn api_methods_are_checked() {
        assert_eq!(api_method("").unwrap(), "GET");
        assert_eq!(api_method("get").unwrap(), "GET");
        assert_eq!(api_method("Post").unwrap(), "POST");
        assert_eq!(api_method("DELETE").unwrap(), "DELETE");
        assert!(api_method("TRACE").is_err());
        assert!(api_method("GET /x").is_err());
    }

    #[test]
    fn remote_resource_hashes_are_validated() {
        assert!(valid_remote_resource_hash(&"a".repeat(64)));
        assert!(valid_remote_resource_hash(
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        ));
        assert!(!valid_remote_resource_hash(&"A".repeat(64)));
        assert!(!valid_remote_resource_hash("../"));
        assert!(!valid_remote_resource_hash(&"a".repeat(63)));
        assert!(remote_resource("../x", &"a".repeat(64))
            .unwrap_err()
            .contains("invalid app id"));
        assert!(remote_resource("ab", "../../etc/passwd")
            .unwrap_err()
            .contains("invalid resource hash"));
        assert!(remote_manifest("../x", None, &[])
            .unwrap_err()
            .contains("invalid app id"));
    }

    #[test]
    fn remote_bridge_validates_ids_and_encodes_query_values() {
        assert!(remote_bridge("../x", "t", None)
            .unwrap_err()
            .contains("invalid app id"));
        assert_eq!(encode_remote_query("a b&c"), "a%20b%26c");
        assert_eq!(encode_remote_query("tok-1_2.3"), "tok-1_2.3");
    }

    #[test]
    fn api_refuses_ids_and_apps_that_cannot_answer() {
        assert!(api("../x", "GET", "", None)
            .unwrap_err()
            .contains("invalid app id"));
        let root = manifest::root();
        let id = "futureos-api-test-missing";
        let _ = std::fs::remove_dir_all(manifest::app_dir(&root, id));
        let error = api(id, "GET", "", None).unwrap_err();
        assert!(error.contains(id), "{error}");
    }

    #[test]
    fn advertised_routes_match_method_and_path() {
        let routes = vec![
            "GET /summary".to_string(),
            "POST /refresh".to_string(),
            "/legacy".to_string(),
        ];
        assert!(route_advertised(&routes, "get", "/api/summary"));
        assert!(route_advertised(&routes, "GET", "/summary"));
        assert!(route_advertised(&routes, "GET", "/api/summary?range=7d"));
        assert!(!route_advertised(&routes, "POST", "/api/summary"));
        assert!(route_advertised(&routes, "POST", "/api/refresh"));
        assert!(!route_advertised(&routes, "GET", "/api/missing"));
        // A path-only key accepts any method, like the runtime's lookup.
        assert!(route_advertised(&routes, "POST", "/api/legacy"));
    }

    #[test]
    fn check_verifies_declared_widget_and_action_routes() {
        let _home = crate::auth_store::test_support::HomeGuard::new("apps-declared-check");
        let root = manifest::root();
        let id = "contract";
        let dir = manifest::app_dir(&root, id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "<!doctype html><h1>contract</h1>").unwrap();
        std::fs::write(
            dir.join("server.ts"),
            r#"export const routes = {
  "GET /widget": () => ({ cpu: 42, at: "2026-12-21T00:00:00Z" }),
  "GET /text": () => "not json",
  "GET /summary": () => ({ ok: true }),
  "POST /refresh": () => ({ ok: true }),
};
"#,
        )
        .unwrap();
        let manifest = |widget_path: &str, action_method: &str| {
            serde_json::json!({
                "id": id,
                "title": "Contract",
                "backend": "server.ts",
                "widget": {
                    "path": widget_path,
                    "ttlSeconds": 60,
                    "fields": [{ "label": "CPU", "key": "cpu", "suffix": "%" }]
                },
                "actions": [
                    { "id": "refresh", "method": action_method, "path": "/api/refresh" },
                    { "id": "summary", "method": "GET", "path": "/api/summary" }
                ]
            })
        };
        let write = |value: serde_json::Value| {
            std::fs::write(dir.join("app.json"), value.to_string()).unwrap();
        };

        // Every declared route exists with its method and the widget answers JSON.
        write(manifest("/api/widget", "POST"));
        let report = check(id);
        assert!(report.ok, "{report:?}");
        assert_eq!(report.declared_routes.len(), 3, "{report:?}");
        assert!(report.declared_routes.iter().all(|route| route.ok));
        let widget = report
            .declared_routes
            .iter()
            .find(|route| route.kind == "widget")
            .unwrap();
        assert_eq!(widget.method, "GET");
        assert_eq!(widget.path, "/api/widget");
        assert!(report.error.is_none());

        // A declared action whose method is not advertised fails the check.
        write(manifest("/api/widget", "GET"));
        let report = check(id);
        assert!(!report.ok, "{report:?}");
        let refresh = report
            .declared_routes
            .iter()
            .find(|route| route.kind == "action" && route.id == "refresh")
            .unwrap();
        assert!(!refresh.ok);
        let error = report.error.unwrap_or_default();
        assert!(error.contains("action \"refresh\""), "{error}");
        assert!(error.contains("GET /api/refresh"), "{error}");

        // An advertised widget route that does not return JSON fails the check.
        write(manifest("/api/text", "POST"));
        let report = check(id);
        assert!(!report.ok, "{report:?}");
        let widget = report
            .declared_routes
            .iter()
            .find(|route| route.kind == "widget")
            .unwrap();
        assert!(!widget.ok);
        assert!(widget.error.as_deref().unwrap_or_default().contains("JSON"));

        // A widget path the backend does not advertise never passes.
        write(manifest("/api/missing", "POST"));
        let report = check(id);
        assert!(!report.ok, "{report:?}");
        assert!(report.error.unwrap_or_default().contains("not advertised"));
    }

    #[test]
    fn lite_apps_check_as_static_without_starting_the_service() {
        let _home = crate::auth_store::test_support::HomeGuard::new("apps-lite-check");
        let root = manifest::root();
        let dir = manifest::app_dir(&root, "quick");
        std::fs::create_dir_all(&dir).unwrap();
        let write = |lite: Value| {
            let manifest = serde_json::json!({"id": "quick", "title": "Quick", "lite": lite});
            std::fs::write(dir.join("app.json"), manifest.to_string()).unwrap();
        };
        write(serde_json::json!({
            "components": [
                {"type": "metric", "label": "Count", "value": 3},
                {"type": "list", "items": ["a"]}
            ]
        }));
        let report = check("quick");
        assert!(report.ok, "{report:?}");
        assert!(report.entry_status.is_none());
        assert!(report.backend_status.is_none());

        // An invalid lite declaration is rejected by check with the schema error.
        write(serde_json::json!({"components": [{"type": "metric", "label": "X"}]}));
        let report = check("quick");
        assert!(!report.ok);
        assert!(report
            .error
            .unwrap_or_default()
            .contains("needs inline data or \"source\""));

        // Draft still fails, naming the draft step.
        std::fs::write(
            dir.join("app.json"),
            serde_json::json!({
                "id": "quick", "title": "Quick", "draft": true,
                "lite": {"components": [{"type": "metric", "label": "X", "value": 1}]}
            })
            .to_string(),
        )
        .unwrap();
        let report = check("quick");
        assert!(!report.ok);
        assert!(report.draft);
        assert!(report.error.unwrap_or_default().contains("draft"));

        // A lite app without a backend cannot declare widget or actions: the
        // manifest schema rejects both before a service is ever started.
        let widget_lite = serde_json::json!({
            "id": "quick", "title": "Quick",
            "lite": {"components": [{"type": "metric", "label": "X", "value": 1}]},
            "widget": {
                "path": "/api/widget",
                "fields": [{"label": "X", "key": "x"}]
            }
        });
        std::fs::write(dir.join("app.json"), widget_lite.to_string()).unwrap();
        let report = check("quick");
        assert!(!report.ok);
        assert!(report
            .error
            .unwrap_or_default()
            .contains("widget requires a backend"));

        let actions_lite = serde_json::json!({
            "id": "quick", "title": "Quick",
            "lite": {"components": [{"type": "metric", "label": "X", "value": 1}]},
            "actions": [{"id": "summary", "path": "/api/summary"}]
        });
        std::fs::write(dir.join("app.json"), actions_lite.to_string()).unwrap();
        let report = check("quick");
        assert!(!report.ok);
        assert!(report
            .error
            .unwrap_or_default()
            .contains("actions require a backend"));
    }

    #[test]
    fn save_as_app_writes_a_page_only_non_draft_app() {
        let _home = crate::auth_store::test_support::HomeGuard::new("apps-save-as-app");
        let root = manifest::root();
        let id = save_as_app("My Report", "<h1>Hello</h1>").expect("save fragment");
        assert_eq!(id, "my-report");
        let loaded = manifest::load(&root, &id).expect("manifest loads");
        assert_eq!(loaded.title, "My Report");
        assert_eq!(loaded.entry, "index.html");
        assert_eq!(loaded.version, Some(1));
        assert!(!loaded.draft);
        assert!(loaded.backend.is_none());
        assert!(loaded.actions.is_empty());
        assert!(loaded.lite.is_none());

        let html = std::fs::read_to_string(root.join(&id).join("index.html")).unwrap();
        assert!(html.starts_with("<!doctype html>"), "{html}");
        assert!(html.contains("<title>My Report</title>"), "{html}");
        assert!(html.contains("<h1>Hello</h1>"), "{html}");
        assert!(html.contains("charset=\"utf-8\""), "{html}");

        let apps = manifest::scan(&root).expect("scan");
        let summary = apps.iter().find(|app| app.id == id).expect("listed");
        assert_eq!(summary.status, AppStatus::Ok);
        assert!(!summary.has_backend);
        assert!(!summary.draft);
        assert_eq!(summary.title, "My Report");

        // A complete HTML document is stored verbatim, not wrapped twice.
        let document = "<!doctype html><html><body><p>full</p></body></html>";
        let doc_id = save_as_app("Full Document", document).expect("save document");
        let stored = std::fs::read_to_string(root.join(&doc_id).join("index.html")).unwrap();
        assert_eq!(stored, document);

        // Inline executable scripts become local files so the CSP allows them.
        let interactive = save_as_app(
            "Calculator",
            "<!doctype html><html><body><button id=b onclick=\"this.dataset.clicked='yes'; return false\">1</button><script>document.getElementById('b').onclick=()=>{}</script></body></html>",
        )
        .expect("save interactive document");
        let saved_html =
            std::fs::read_to_string(root.join(&interactive).join("index.html")).unwrap();
        assert!(!saved_html.contains("onclick=()=>{}"), "{saved_html}");
        assert!(
            saved_html.contains("src=\"./saved-script-1.js\" defer"),
            "{saved_html}"
        );
        let script =
            std::fs::read_to_string(root.join(&interactive).join("saved-script-1.js")).unwrap();
        assert!(script.contains("onclick"));
        assert!(
            saved_html.contains("data-future-saved-handler=\"0\""),
            "{saved_html}"
        );
        assert!(
            !saved_html.contains("onclick=\"this.dataset"),
            "{saved_html}"
        );
        assert!(
            saved_html.contains("src=\"./saved-handlers.js\" defer"),
            "{saved_html}"
        );
        let handlers =
            std::fs::read_to_string(root.join(&interactive).join("saved-handlers.js")).unwrap();
        assert!(
            handlers.contains("addEventListener(\"click\""),
            "{handlers}"
        );
        assert!(
            handlers.contains("this.dataset.clicked='yes'"),
            "{handlers}"
        );

        // Plain text is escaped inside a readable <pre>, never interpreted.
        let text_id = save_as_app("Notes <1>", "a < b & c").expect("save text");
        let stored = std::fs::read_to_string(root.join(&text_id).join("index.html")).unwrap();
        assert!(stored.contains("<pre "), "{stored}");
        assert!(stored.contains("a &lt; b &amp; c"), "{stored}");
        assert!(
            stored.contains("<title>Notes &lt;1&gt;</title>"),
            "{stored}"
        );
    }

    #[test]
    fn save_as_app_generates_unique_ids_without_overwriting_existing_apps() {
        let _home = crate::auth_store::test_support::HomeGuard::new("apps-save-as-app-unique");
        let root = manifest::root();
        // An existing directory with no manifest still owns its name.
        let existing = root.join("weekly-digest");
        std::fs::create_dir_all(&existing).unwrap();
        std::fs::write(existing.join("sentinel.txt"), "keep").unwrap();

        let first = create_from_html("Weekly digest", "<p>one</p>").unwrap();
        let second = save_as_app("Weekly digest", "<p>two</p>").unwrap();
        let third = save_as_app("Weekly digest", "<p>three</p>").unwrap();
        assert_eq!(first, "weekly-digest-2");
        assert_eq!(second, "weekly-digest-3");
        assert_eq!(third, "weekly-digest-4");
        assert_eq!(
            std::fs::read_to_string(existing.join("sentinel.txt")).unwrap(),
            "keep"
        );
        assert!(!existing.join("app.json").exists());

        // A long title is truncated so the suffixed id stays within 48 chars.
        let long_title = "A".repeat(120);
        let long_first = save_as_app(&long_title, "<p>1</p>").unwrap();
        let long_second = save_as_app(&long_title, "<p>2</p>").unwrap();
        assert!(manifest::valid_id(&long_first), "{long_first}");
        assert!(manifest::valid_id(&long_second), "{long_second}");
        assert_ne!(long_first, long_second);
        assert!(long_first.len() <= 48 && long_second.len() <= 48);
        let loaded = manifest::load(&root, &long_first).unwrap();
        assert_eq!(loaded.title.chars().count(), 80);
    }

    #[test]
    fn save_as_app_validates_content_title_and_paths() {
        let _home = crate::auth_store::test_support::HomeGuard::new("apps-save-as-app-validate");
        let root = manifest::root();
        assert!(save_as_app("Title", "  \n ").unwrap_err().contains("empty"));
        assert!(save_as_app("Title", "bad\0html")
            .unwrap_err()
            .contains("NUL"));
        let huge = "x".repeat(SAVE_AS_APP_MAX_BYTES + 1);
        assert!(save_as_app("Title", &huge)
            .unwrap_err()
            .contains("too large"));
        assert!(save_as_app_bytes("Title", &[0xff, 0xfe])
            .unwrap_err()
            .contains("UTF-8"));

        // Blank and non-ASCII titles still yield a valid id.
        let blank = save_as_app("   ", "<p>blank</p>").unwrap();
        assert_eq!(blank, "saved-app");
        assert_eq!(manifest::load(&root, &blank).unwrap().title, "Saved app");
        let unicode = save_as_app("周报 2026", "<p>中文</p>").unwrap();
        assert_eq!(unicode, "2026");

        // Path-like titles become slugs under the apps root, never traversal.
        let traversal = save_as_app("../../etc/passwd", "<p>x</p>").unwrap();
        assert_eq!(traversal, "etc-passwd");
        assert!(manifest::valid_id(&traversal));
        let dir = root.join(&traversal);
        assert!(dir.join("app.json").is_file());
        assert!(dir.starts_with(&root));
    }

    #[test]
    fn list_preparation_runs_once_but_new_apps_appear_immediately() {
        let _home = crate::auth_store::test_support::HomeGuard::new("apps-list-prepare-once");
        crate::store::initialize_app_store().expect("init store");
        let root = manifest::root();
        let first = list();
        assert!(first.error.is_none(), "{:?}", first.error);
        let shared = root.join("shared").join("app-lifecycle.js");
        assert!(shared.is_file(), "first list installs the shared files");

        // A newly written app is picked up by the next catalogue snapshot even
        // though setup itself is remembered for this root.
        let dir = manifest::app_dir(&root, "fresh-app");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "<!doctype html>").unwrap();
        std::fs::write(
            dir.join("app.json"),
            r#"{"id":"fresh-app","title":"Fresh"}"#,
        )
        .unwrap();
        let second = list();
        assert!(second.apps.iter().any(|app| app.id == "fresh-app"));

        // Setup is not repeated on every poll; deleting a shared file is
        // repaired by the next process setup or explicit apply, not a 5 s scan.
        std::fs::remove_file(&shared).unwrap();
        let third = list();
        assert!(third.apps.iter().any(|app| app.id == "fresh-app"));
        assert!(!shared.exists(), "second/third polls do not rerun setup");
        assert!(PREPARED_ROOTS
            .get()
            .unwrap()
            .lock()
            .unwrap()
            .contains(&root));
    }

    #[tokio::test]
    async fn modify_target_reuses_only_the_same_apps_conversation() {
        let _home = crate::auth_store::test_support::HomeGuard::new("apps-modify-target-per-app");
        crate::store::initialize_app_store().expect("init store");
        crate::apps::create("alpha", "Alpha", None).expect("create alpha");
        crate::apps::create("beta", "Beta", None).expect("create beta");
        let workspace = workspace::ensure_workspace("alpha").expect("shared workspace");
        let thread = |session: &str| {
            crate::store::create_thread(crate::store::CreateThreadInput {
                mode: "workspace".into(),
                title: Some("App edit".into()),
                workspace_id: Some(workspace.id.clone()),
                workspace_path: None,
                workspace_name: None,
                agent_session_id: Some(session.into()),
            })
            .expect("create thread")
        };
        // An unbound conversation (for example one from before threads carried
        // an app id) belongs to no app and must not be picked by the first one.
        let _unbound = thread("sess-unbound");
        let target = modify_target("alpha").await.expect("alpha target");
        assert!(target.thread_id.is_none());
        assert!(target.session_id.is_none());

        let alpha = thread("sess-alpha");
        crate::store::set_thread_app(&alpha.id, "alpha").expect("bind alpha");
        let beta = thread("sess-beta");
        crate::store::set_thread_app(&beta.id, "beta").expect("bind beta");

        let target = modify_target("alpha").await.expect("alpha target");
        assert_eq!(target.thread_id.as_deref(), Some(alpha.id.as_str()));
        assert_eq!(target.session_id.as_deref(), Some("sess-alpha"));
        let target = modify_target("beta").await.expect("beta target");
        assert_eq!(target.thread_id.as_deref(), Some(beta.id.as_str()));
        assert_eq!(target.session_id.as_deref(), Some("sess-beta"));
    }
}
