//! `future app status`: live runtime status for one or more apps.
//!
//! The information is already produced by the running app host (`GET
//! /__apps/health`) and by the app manifests on disk; this module joins them
//! into one stable snapshot: service identity, cache usage against budgets,
//! idle reclamation and worker-isolation counters, plus per-app health,
//! loaded/worker flags and the size of its `data/` directory. It never starts
//! the service: with no live host the caller gets a clear error instead.

use std::path::Path;

use serde::Serialize;
use serde_json::Value;

use super::manifest::{self, AppStatus, AppSummary};
use super::{server, AppsSnapshot};

/// Error text shared with tests and the CLI when no live service is found.
pub const SERVICE_NOT_RUNNING: &str = "app service is not running (start it with `future app open <id>` or open an app in the desktop)";

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ServerStatus {
    pub running: bool,
    pub pid: Option<u64>,
    pub port: Option<u16>,
    pub started_at: Option<u64>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RouteCacheStatus {
    pub entries: u64,
    pub bytes: u64,
    pub budget_entries: u64,
    pub budget_app_bytes: u64,
    pub budget_total_bytes: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CacheBucketStatus {
    pub entries: u64,
    pub bytes: u64,
    pub budget_entries: u64,
    pub budget_bytes: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CacheStatus {
    pub route: RouteCacheStatus,
    pub html: CacheBucketStatus,
    pub remote_resource: CacheBucketStatus,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct IdleStatus {
    pub threshold_ms: u64,
    pub unloaded: u64,
    pub dbs_closed: u64,
    pub loaded_apps: Vec<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct IsolationStatus {
    pub enabled: bool,
    pub idle_ms: u64,
    pub max_workers: u64,
    pub workers: Vec<String>,
    pub spawns: u64,
    pub requests: u64,
    pub crashes: u64,
    pub idle_exits: u64,
    pub capacity_evictions: u64,
    pub fallbacks: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ServiceMemoryStatus {
    pub rss_bytes: u64,
    pub heap_used_bytes: u64,
    pub external_bytes: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DataUsage {
    pub path: String,
    pub bytes: u64,
    pub files: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppRuntimeStatus {
    pub id: String,
    pub title: String,
    pub status: AppStatus,
    pub draft: bool,
    pub has_backend: bool,
    pub ok: bool,
    pub error: Option<String>,
    pub isolated: bool,
    pub loaded: bool,
    pub worker_running: bool,
    pub data: DataUsage,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppsStatus {
    pub server: ServerStatus,
    pub memory: ServiceMemoryStatus,
    pub caches: CacheStatus,
    pub idle: IdleStatus,
    pub isolation: IsolationStatus,
    pub apps: Vec<AppRuntimeStatus>,
}

fn field_u64(value: Option<&Value>, key: &str) -> u64 {
    value
        .and_then(|value| value.get(key))
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn cache_status(health: &Value) -> CacheStatus {
    let caches = health.get("caches");
    let budgets = caches.and_then(|value| value.get("budgets"));
    CacheStatus {
        route: RouteCacheStatus {
            entries: field_u64(caches, "routeEntries"),
            bytes: field_u64(caches, "routeBytes"),
            budget_entries: field_u64(budgets, "routeEntries"),
            budget_app_bytes: field_u64(budgets, "routeAppBytes"),
            budget_total_bytes: field_u64(budgets, "routeTotalBytes"),
        },
        html: CacheBucketStatus {
            entries: field_u64(caches, "htmlEntries"),
            bytes: field_u64(caches, "htmlBytes"),
            budget_entries: field_u64(budgets, "htmlEntries"),
            budget_bytes: field_u64(budgets, "htmlBytes"),
        },
        remote_resource: CacheBucketStatus {
            entries: field_u64(caches, "remoteResourceEntries"),
            bytes: field_u64(caches, "remoteResourceBytes"),
            budget_entries: field_u64(budgets, "remoteResourceEntries"),
            budget_bytes: field_u64(budgets, "remoteResourceBytes"),
        },
    }
}

fn idle_status(health: &Value) -> IdleStatus {
    let idle = health.get("idle");
    IdleStatus {
        threshold_ms: field_u64(idle, "thresholdMs"),
        unloaded: field_u64(idle, "unloaded"),
        dbs_closed: field_u64(idle, "dbsClosed"),
        loaded_apps: string_list(idle.and_then(|value| value.get("loadedApps"))),
    }
}

fn isolation_status(health: &Value) -> IsolationStatus {
    let isolation = health.get("isolation");
    IsolationStatus {
        enabled: isolation
            .and_then(|value| value.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        idle_ms: field_u64(isolation, "idleMs"),
        max_workers: field_u64(isolation, "maxWorkers"),
        workers: string_list(isolation.and_then(|value| value.get("workers"))),
        spawns: field_u64(isolation, "spawns"),
        requests: field_u64(isolation, "requests"),
        crashes: field_u64(isolation, "crashes"),
        idle_exits: field_u64(isolation, "idleExits"),
        capacity_evictions: field_u64(isolation, "capacityEvictions"),
        fallbacks: field_u64(isolation, "fallbacks"),
    }
}

fn collect_usage(dir: &Path, bytes: &mut u64, files: &mut u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            collect_usage(&entry.path(), bytes, files);
        } else if kind.is_file() {
            if let Ok(metadata) = entry.metadata() {
                *bytes = bytes.saturating_add(metadata.len());
                *files += 1;
            }
        }
    }
}

fn data_usage(dir: &Path) -> DataUsage {
    let mut bytes = 0;
    let mut files = 0;
    collect_usage(dir, &mut bytes, &mut files);
    DataUsage {
        path: dir.display().to_string(),
        bytes,
        files,
    }
}

/// Join the host health payload with the catalogue snapshot and on-disk app
/// state. `ids` selects one or more apps in the given order; an empty slice
/// means every app. Unknown or malformed ids are errors.
pub(crate) fn build(
    health: &Value,
    snapshot: &AppsSnapshot,
    root: &Path,
    ids: &[String],
) -> Result<AppsStatus, String> {
    let selected: Vec<&AppSummary> = if ids.is_empty() {
        snapshot.apps.iter().collect()
    } else {
        let mut selected = Vec::with_capacity(ids.len());
        let mut seen = std::collections::HashSet::new();
        for id in ids {
            if !manifest::valid_id(id) {
                return Err(format!("invalid app id {id:?}"));
            }
            if !seen.insert(id.as_str()) {
                continue;
            }
            let app = snapshot
                .apps
                .iter()
                .find(|app| &app.id == id)
                .ok_or_else(|| format!("app {id} does not exist"))?;
            selected.push(app);
        }
        selected
    };

    let idle = idle_status(health);
    let isolation = isolation_status(health);
    let health_apps = health.get("apps").and_then(Value::as_array);
    let mut apps = Vec::with_capacity(selected.len());
    for app in selected {
        let entry = health_apps.and_then(|entries| {
            entries
                .iter()
                .find(|entry| entry.get("id").and_then(Value::as_str) == Some(app.id.as_str()))
        });
        let (health_ok, health_error, health_backend) = match entry {
            Some(entry) => (
                entry.get("ok").and_then(Value::as_bool).unwrap_or(true),
                entry
                    .get("error")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                entry.get("backend").and_then(Value::as_bool),
            ),
            None => (
                false,
                Some("app service did not report this app".to_string()),
                None,
            ),
        };
        let mut status = app.status;
        if !health_ok && status == AppStatus::Ok {
            status = AppStatus::BackendError;
        }
        let error = health_error.or_else(|| app.error.clone());
        let ok = status == AppStatus::Ok && health_ok && error.is_none();
        let isolated = manifest::load(root, &app.id)
            .map(|manifest| manifest.isolate)
            .unwrap_or(false);
        apps.push(AppRuntimeStatus {
            id: app.id.clone(),
            title: app.title.clone(),
            status,
            draft: app.draft,
            has_backend: health_backend.unwrap_or(app.has_backend),
            ok,
            error,
            isolated,
            loaded: idle.loaded_apps.iter().any(|id| id == &app.id),
            worker_running: isolation.workers.iter().any(|id| id == &app.id),
            data: data_usage(&manifest::app_dir(root, &app.id).join("data")),
        });
    }

    Ok(AppsStatus {
        server: ServerStatus {
            running: health.get("ok").and_then(Value::as_bool).unwrap_or(true),
            pid: health.get("pid").and_then(Value::as_u64),
            port: health
                .get("port")
                .and_then(Value::as_u64)
                .and_then(|port| u16::try_from(port).ok()),
            started_at: health.get("startedAt").and_then(Value::as_u64),
        },
        caches: cache_status(health),
        memory: ServiceMemoryStatus {
            rss_bytes: field_u64(health.get("memory"), "rssBytes"),
            heap_used_bytes: field_u64(health.get("memory"), "heapUsedBytes"),
            external_bytes: field_u64(health.get("memory"), "externalBytes"),
        },
        idle,
        isolation,
        apps,
    })
}

/// Live runtime status for the selected apps against the already-running app
/// service. Never starts or restarts the service.
pub fn status(ids: &[String]) -> Result<AppsStatus, String> {
    for id in ids {
        if !manifest::valid_id(id) {
            return Err(format!("invalid app id {id:?}"));
        }
    }
    let root = manifest::root();
    if !ids.is_empty() {
        // Report an unknown id before touching the service: whether an app
        // exists is a disk fact, not something that needs a live host.
        let apps = manifest::scan(&root).map_err(|error| error.to_string())?;
        for id in ids {
            if !apps.iter().any(|app| &app.id == id) {
                return Err(format!("app {id} does not exist"));
            }
        }
    }
    let health = match server::running_health() {
        None => return Err(SERVICE_NOT_RUNNING.to_string()),
        Some(Ok(value)) => value,
        Some(Err(error)) => return Err(format!("app service is not answering: {error}")),
    };
    let snapshot = super::list();
    if !snapshot.server_running {
        return Err(SERVICE_NOT_RUNNING.to_string());
    }
    build(&health, &snapshot, &root, ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    fn temp_root(name: &str) -> PathBuf {
        let stamp = NEXT_TEMP.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "futureos-app-status-{name}-{}-{stamp}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn write_valid_app(root: &Path, id: &str, isolate: bool) {
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = json!({
            "id": id,
            "title": format!("App {id}"),
            "backend": "server.ts",
            "isolate": isolate,
        });
        std::fs::write(
            dir.join("app.json"),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(dir.join("index.html"), "<h1>demo</h1>").unwrap();
        std::fs::write(dir.join("server.ts"), "export const routes = {};").unwrap();
    }

    fn write_invalid_app(root: &Path, id: &str) {
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("app.json"), r#"{"id": "bad"}"#).unwrap();
    }

    fn summary(id: &str, title: &str, status: AppStatus, draft: bool) -> AppSummary {
        AppSummary {
            id: id.to_string(),
            title: title.to_string(),
            description: None,
            icon: None,
            has_backend: true,
            has_widget: false,
            actions: Vec::new(),
            lite: None,
            pinned: false,
            status,
            error: (status == AppStatus::Invalid).then(|| "invalid app.json".to_string()),
            created_at: None,
            draft,
        }
    }

    fn sample_health() -> Value {
        json!({
            "ok": true,
            "pid": 4242,
            "port": 5555,
            "startedAt": 1700000000u64,
            "apps": [
                {"id": "demo", "title": "App demo", "backend": true, "ok": true, "error": null},
                {"id": "heavy", "title": "App heavy", "backend": true, "ok": true, "error": null},
                {"id": "bad", "title": "bad", "backend": false, "ok": false, "error": "invalid app.json"},
            ],
            "caches": {
                "routeEntries": 3,
                "routeBytes": 1024,
                "htmlEntries": 2,
                "htmlBytes": 2048,
                "remoteResourceEntries": 1,
                "remoteResourceBytes": 4096,
                "budgets": {
                    "routeEntries": 64,
                    "routeAppBytes": 4 * 1024 * 1024,
                    "routeTotalBytes": 32 * 1024 * 1024,
                    "htmlEntries": 32,
                    "htmlBytes": 8 * 1024 * 1024,
                    "remoteResourceEntries": 16,
                    "remoteResourceBytes": 16 * 1024 * 1024,
                },
            },
            "idle": {
                "thresholdMs": 900000,
                "unloaded": 2,
                "dbsClosed": 1,
                "loadedApps": ["demo", "heavy"],
            },
            "isolation": {
                "enabled": true,
                "idleMs": 60000,
                "workers": ["heavy"],
                "spawns": 3,
                "requests": 7,
                "crashes": 0,
                "idleExits": 1,
                "fallbacks": 0,
            },
        })
    }

    #[test]
    fn status_aggregates_health_snapshot_and_data_usage() {
        let root = temp_root("aggregate");
        write_valid_app(&root, "demo", false);
        write_valid_app(&root, "heavy", true);
        write_invalid_app(&root, "bad");
        std::fs::create_dir_all(root.join("demo/data/nested")).unwrap();
        std::fs::write(root.join("demo/data/a.bin"), vec![b'a'; 100]).unwrap();
        std::fs::write(root.join("demo/data/nested/b.bin"), vec![b'b'; 50]).unwrap();

        let snapshot = AppsSnapshot {
            apps: vec![
                summary("bad", "bad", AppStatus::Invalid, false),
                summary("demo", "App demo", AppStatus::Ok, true),
                summary("heavy", "App heavy", AppStatus::Ok, false),
            ],
            server_running: true,
            runtime: None,
            error: None,
        };
        let health = sample_health();

        let status = build(&health, &snapshot, &root, &[]).unwrap();
        assert_eq!(status.server.pid, Some(4242));
        assert_eq!(status.server.port, Some(5555));
        assert_eq!(status.server.started_at, Some(1_700_000_000));
        assert!(status.server.running);
        assert_eq!(status.caches.route.entries, 3);
        assert_eq!(status.caches.route.bytes, 1024);
        assert_eq!(status.caches.route.budget_entries, 64);
        assert_eq!(status.caches.route.budget_app_bytes, 4 * 1024 * 1024);
        assert_eq!(status.caches.route.budget_total_bytes, 32 * 1024 * 1024);
        assert_eq!(status.caches.html.budget_entries, 32);
        assert_eq!(status.caches.html.budget_bytes, 8 * 1024 * 1024);
        assert_eq!(status.caches.remote_resource.entries, 1);
        assert_eq!(status.caches.remote_resource.bytes, 4096);
        assert_eq!(status.caches.remote_resource.budget_entries, 16);
        assert_eq!(status.caches.remote_resource.budget_bytes, 16 * 1024 * 1024);
        assert_eq!(status.idle.threshold_ms, 900000);
        assert_eq!(status.idle.unloaded, 2);
        assert_eq!(status.idle.dbs_closed, 1);
        assert_eq!(status.idle.loaded_apps, vec!["demo", "heavy"]);
        assert!(status.isolation.enabled);
        assert_eq!(status.isolation.idle_ms, 60000);
        assert_eq!(status.isolation.workers, vec!["heavy"]);
        assert_eq!(status.isolation.spawns, 3);
        assert_eq!(status.isolation.requests, 7);
        assert_eq!(status.isolation.idle_exits, 1);

        assert_eq!(status.apps.len(), 3);
        let demo = &status.apps[1];
        assert_eq!(demo.id, "demo");
        assert_eq!(demo.title, "App demo");
        assert_eq!(demo.status, AppStatus::Ok);
        assert!(demo.draft);
        assert!(demo.has_backend);
        assert!(demo.ok);
        assert!(demo.error.is_none());
        assert!(!demo.isolated);
        assert!(demo.loaded);
        assert!(!demo.worker_running);
        assert_eq!(demo.data.bytes, 150);
        assert_eq!(demo.data.files, 2);
        assert!(
            Path::new(&demo.data.path).ends_with(Path::new("demo").join("data")),
            "{}",
            demo.data.path
        );

        let heavy = &status.apps[2];
        assert_eq!(heavy.id, "heavy");
        assert!(heavy.isolated);
        assert!(heavy.loaded);
        assert!(heavy.worker_running);
        assert_eq!(heavy.data.bytes, 0);
        assert_eq!(heavy.data.files, 0);

        let bad = &status.apps[0];
        assert_eq!(bad.status, AppStatus::Invalid);
        assert!(!bad.ok);
        assert!(!bad.isolated);
        assert!(!bad.loaded);
        assert_eq!(bad.error.as_deref(), Some("invalid app.json"));

        // The serialized contract is camelCase and keeps every documented key.
        let value = serde_json::to_value(&status).unwrap();
        assert_eq!(value["server"]["running"], true);
        assert_eq!(value["server"]["startedAt"], 1_700_000_000u64);
        assert_eq!(value["caches"]["route"]["budgetAppBytes"], 4 * 1024 * 1024);
        assert_eq!(value["caches"]["html"]["budgetBytes"], 8 * 1024 * 1024);
        assert_eq!(value["caches"]["remoteResource"]["budgetEntries"], 16);
        assert_eq!(value["idle"]["loadedApps"][0], "demo");
        assert_eq!(value["isolation"]["idleMs"], 60000);
        assert_eq!(value["apps"][1]["workerRunning"], false);
        assert_eq!(value["apps"][2]["workerRunning"], true);
        assert_eq!(value["apps"][2]["data"]["files"], 0);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn status_selects_requested_ids_and_rejects_unknown_ones() {
        let root = temp_root("select");
        write_valid_app(&root, "demo", false);
        write_valid_app(&root, "heavy", true);
        let snapshot = AppsSnapshot {
            apps: vec![
                summary("demo", "App demo", AppStatus::Ok, false),
                summary("heavy", "App heavy", AppStatus::Ok, false),
            ],
            server_running: true,
            runtime: None,
            error: None,
        };
        let health = sample_health();

        let selected = build(
            &health,
            &snapshot,
            &root,
            &["heavy".to_string(), "demo".to_string()],
        )
        .unwrap();
        let ids: Vec<&str> = selected.apps.iter().map(|app| app.id.as_str()).collect();
        assert_eq!(ids, vec!["heavy", "demo"]);

        let deduped = build(
            &health,
            &snapshot,
            &root,
            &["demo".to_string(), "demo".to_string()],
        )
        .unwrap();
        assert_eq!(deduped.apps.len(), 1);

        let unknown = build(&health, &snapshot, &root, &["ghost".to_string()]).unwrap_err();
        assert!(
            unknown.contains("ghost") && unknown.contains("does not exist"),
            "{unknown}"
        );

        let invalid = build(&health, &snapshot, &root, &["../x".to_string()]).unwrap_err();
        assert!(invalid.contains("invalid app id"), "{invalid}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn status_marks_apps_the_service_did_not_report_as_unhealthy() {
        let root = temp_root("missing-health");
        write_valid_app(&root, "late", false);
        let snapshot = AppsSnapshot {
            apps: vec![summary("late", "App late", AppStatus::Ok, false)],
            server_running: true,
            runtime: None,
            error: None,
        };
        let health = json!({
            "ok": true,
            "pid": 1,
            "port": 2,
            "startedAt": 3,
            "apps": [],
            "caches": {},
            "idle": {},
            "isolation": {},
        });
        let status = build(&health, &snapshot, &root, &[]).unwrap();
        assert_eq!(status.apps.len(), 1);
        let app = &status.apps[0];
        assert!(!app.ok);
        assert_eq!(app.status, AppStatus::BackendError);
        assert_eq!(
            app.error.as_deref(),
            Some("app service did not report this app")
        );
        assert_eq!(status.idle.threshold_ms, 0);
        assert!(!status.isolation.enabled);

        let _ = std::fs::remove_dir_all(&root);
    }
}
