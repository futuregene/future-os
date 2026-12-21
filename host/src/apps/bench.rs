//! `future app bench`: baseline latency measurements for one app.
//!
//! Each number comes from the same paths a user pays — the catalogue snapshot
//! the desktop polls (`apps::list`), opening the page (minting a session and
//! fetching the entry) and every `GET` route the backend advertises plus its
//! health endpoint. The HTTP work runs against a private app-host process on
//! its own ephemeral port, never the shared service, so a measurement cannot
//! disturb open apps or the desktop's sessions.
//!
//! Cold values are taken after unloading the app: the backend module, HTML and
//! route caches and its sessions are gone, so the first request pays the module
//! import again. Hot values repeat the request `iterations` times against the
//! warm service and report min/median/max with every sample.

use std::path::Path;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use super::manifest;
use super::server::{IsolatedService, RuntimeInfo};
use super::AppsSnapshot;

pub const DEFAULT_BENCH_ITERATIONS: usize = 5;
pub const MAX_BENCH_ITERATIONS: usize = 100;
pub const DEFAULT_BENCH_TIMEOUT_MS: u64 = 10_000;
pub const MAX_BENCH_TIMEOUT_MS: u64 = 120_000;

#[derive(Clone, Debug)]
pub struct BenchOptions {
    pub iterations: usize,
    pub timeout_ms: u64,
}

impl Default for BenchOptions {
    fn default() -> Self {
        Self {
            iterations: DEFAULT_BENCH_ITERATIONS,
            timeout_ms: DEFAULT_BENCH_TIMEOUT_MS,
        }
    }
}

impl BenchOptions {
    pub fn validate(&self) -> Result<(), String> {
        if self.iterations == 0 || self.iterations > MAX_BENCH_ITERATIONS {
            return Err(format!(
                "--iterations must be between 1 and {MAX_BENCH_ITERATIONS}"
            ));
        }
        if self.timeout_ms == 0 || self.timeout_ms > MAX_BENCH_TIMEOUT_MS {
            return Err(format!(
                "--timeout must be between 1 and {MAX_BENCH_TIMEOUT_MS} ms"
            ));
        }
        Ok(())
    }
}

/// One operation's cold measurement plus hot samples summarised as
/// min/median/max. All values are milliseconds rounded to three decimals.
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LatencyBench {
    pub cold_ms: f64,
    pub hot_median_ms: f64,
    pub hot_min_ms: f64,
    pub hot_max_ms: f64,
    pub samples_ms: Vec<f64>,
}

impl LatencyBench {
    fn new(cold_ms: f64, samples_ms: Vec<f64>) -> Self {
        let mut sorted = samples_ms.clone();
        sorted.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
        let hot_min_ms = sorted.first().copied().unwrap_or(0.0);
        let hot_max_ms = sorted.last().copied().unwrap_or(0.0);
        let hot_median_ms = if sorted.is_empty() {
            0.0
        } else {
            let mid = sorted.len() / 2;
            let value = if sorted.len() % 2 == 1 {
                sorted[mid]
            } else {
                (sorted[mid - 1] + sorted[mid]) / 2.0
            };
            round_ms(value)
        };
        Self {
            cold_ms: round_ms(cold_ms),
            hot_median_ms,
            hot_min_ms,
            hot_max_ms,
            samples_ms,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListBench {
    pub apps: usize,
    #[serde(flatten)]
    pub timing: LatencyBench,
}

/// One GET route of the app backend. `ok` is false when the route failed or
/// timed out; the timing fields that could not be measured are `null`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteBench {
    pub route: String,
    pub method: String,
    pub path: String,
    pub ok: bool,
    pub status: Option<u16>,
    pub cold_ms: Option<f64>,
    pub hot_median_ms: Option<f64>,
    pub hot_min_ms: Option<f64>,
    pub hot_max_ms: Option<f64>,
    pub samples_ms: Vec<f64>,
    pub error: Option<String>,
}

impl RouteBench {
    fn new(
        route: &str,
        path: &str,
        ok: bool,
        status: Option<u16>,
        cold_ms: Option<f64>,
        samples_ms: Vec<f64>,
        error: Option<String>,
    ) -> Self {
        let stats = match (cold_ms, samples_ms.is_empty()) {
            (Some(cold), false) => Some(LatencyBench::new(cold, samples_ms)),
            _ => None,
        };
        Self {
            route: route.to_string(),
            method: "GET".to_string(),
            path: path.to_string(),
            ok,
            status,
            cold_ms: stats
                .as_ref()
                .map(|timing| timing.cold_ms)
                .or_else(|| cold_ms.map(round_ms)),
            hot_median_ms: stats.as_ref().map(|timing| timing.hot_median_ms),
            hot_min_ms: stats.as_ref().map(|timing| timing.hot_min_ms),
            hot_max_ms: stats.as_ref().map(|timing| timing.hot_max_ms),
            samples_ms: stats.map(|timing| timing.samples_ms).unwrap_or_default(),
            error,
        }
    }

    fn failed(route: &str, path: &str, error: String) -> Self {
        Self::new(route, path, false, None, None, Vec::new(), Some(error))
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiBench {
    pub health: LatencyBench,
    pub routes: Vec<RouteBench>,
    /// Route keys the backend advertises that the benchmark does not call:
    /// methods other than GET (they may mutate data) and unrecognised keys.
    pub skipped_routes: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchReport {
    pub id: String,
    pub iterations: usize,
    pub timeout_ms: u64,
    pub isolated: bool,
    pub runtime: RuntimeInfo,
    pub list: ListBench,
    pub open: LatencyBench,
    /// Absent for a page-only app (no `backend` in app.json).
    pub api: Option<ApiBench>,
    pub ok: bool,
}

/// Measure one app in the active FutureOS home. Invalid options, unknown apps,
/// a missing runtime or a backend whose health endpoint fails are errors;
/// per-route failures are recorded in the report with `ok: false`.
pub fn run(id: &str, options: &BenchOptions) -> Result<BenchReport, String> {
    let root = manifest::root();
    run_at(&root, id, options, &mut super::list)
}

fn run_at(
    root: &Path,
    id: &str,
    options: &BenchOptions,
    list_probe: &mut dyn FnMut() -> AppsSnapshot,
) -> Result<BenchReport, String> {
    options.validate()?;
    if !manifest::valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    if !manifest::app_dir(root, id).is_dir() {
        return Err(format!("app {id} does not exist"));
    }
    let app = manifest::load(root, id).map_err(|error| format!("{id}: {error}"))?;
    let timeout = Duration::from_millis(options.timeout_ms);

    // 1. The catalogue snapshot the desktop list polls.
    let list_started = Instant::now();
    let snapshot = list_probe();
    let list_cold = elapsed_ms(list_started);
    let apps = snapshot.apps.len();
    let mut list_samples = Vec::with_capacity(options.iterations);
    for _ in 0..options.iterations {
        let started = Instant::now();
        let _ = list_probe();
        list_samples.push(elapsed_ms(started));
    }
    let list = ListBench {
        apps,
        timing: LatencyBench::new(list_cold, list_samples),
    };

    // 2. A private service on an ephemeral port, so the shared service keeps
    //    its port, state file and sessions.
    let host = IsolatedService::start(root)?;

    // 3. Opening the app: mint a session and fetch the entry page.
    host.unload(id)?;
    let open_started = Instant::now();
    let _session = host.session(id)?;
    let entry = host.request(
        "GET",
        &format!("{}/a/{id}/", host.url()),
        &[],
        None,
        timeout,
    )?;
    let open_cold = elapsed_ms(open_started);
    if !(200..300).contains(&entry.status) {
        return Err(format!("entry for {id} returned HTTP {}", entry.status));
    }
    let mut open_samples = Vec::with_capacity(options.iterations);
    for _ in 0..options.iterations {
        let started = Instant::now();
        let response = host
            .request(
                "GET",
                &format!("{}/a/{id}/", host.url()),
                &[],
                None,
                timeout,
            )
            .map_err(|error| format!("entry request failed: {error}"))?;
        if !(200..300).contains(&response.status) {
            return Err(format!("entry for {id} returned HTTP {}", response.status));
        }
        open_samples.push(elapsed_ms(started));
    }
    let open = LatencyBench::new(open_cold, open_samples);

    // 4. Health and every GET route the backend exposes.
    let api = if app.backend.is_some() {
        Some(bench_api(&host, id, options, timeout)?)
    } else {
        None
    };

    let ok = api
        .as_ref()
        .map(|api| api.routes.iter().all(|route| route.ok))
        .unwrap_or(true);
    Ok(BenchReport {
        id: id.to_string(),
        iterations: options.iterations,
        timeout_ms: options.timeout_ms,
        isolated: true,
        runtime: host.runtime().clone(),
        list,
        open,
        api,
        ok,
    })
}

fn bench_api(
    host: &IsolatedService,
    id: &str,
    options: &BenchOptions,
    timeout: Duration,
) -> Result<ApiBench, String> {
    let health_url = format!("{}/a/{id}/api/__health", host.url());
    host.unload(id)?;
    let session = host.session(id)?;
    let auth = format!("Bearer {session}");
    let headers = [("authorization", auth.as_str())];
    let started = Instant::now();
    let response = host
        .request("GET", &health_url, &headers, None, timeout)
        .map_err(|error| format!("health request failed: {error}"))?;
    let health_cold = elapsed_ms(started);
    if response.status != 200 {
        return Err(format!(
            "backend health returned HTTP {}: {}",
            response.status,
            snippet(&response.text())
        ));
    }
    let value = response
        .json()
        .map_err(|error| format!("backend health was not JSON: {error}"))?;
    let route_keys: Vec<String> = value
        .get("routes")
        .and_then(Value::as_array)
        .map(|routes| {
            routes
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut health_samples = Vec::with_capacity(options.iterations);
    for _ in 0..options.iterations {
        let started = Instant::now();
        let response = host
            .request("GET", &health_url, &headers, None, timeout)
            .map_err(|error| format!("health request failed: {error}"))?;
        if response.status != 200 {
            return Err(format!("backend health returned HTTP {}", response.status));
        }
        health_samples.push(elapsed_ms(started));
    }
    let health = LatencyBench::new(health_cold, health_samples);

    let mut routes = Vec::new();
    let mut skipped_routes = Vec::new();
    for key in route_keys {
        let Some((method, path)) = parse_route(&key) else {
            skipped_routes.push(key);
            continue;
        };
        if method != "GET" {
            skipped_routes.push(key);
            continue;
        }
        routes.push(bench_route(host, id, &key, &path, options, timeout));
    }
    Ok(ApiBench {
        health,
        routes,
        skipped_routes,
    })
}

fn bench_route(
    host: &IsolatedService,
    id: &str,
    route: &str,
    path: &str,
    options: &BenchOptions,
    timeout: Duration,
) -> RouteBench {
    let url = format!("{}/a/{id}/api{path}", host.url());
    if let Err(error) = host.unload(id) {
        return RouteBench::failed(route, path, format!("unload failed: {error}"));
    }
    let session = match host.session(id) {
        Ok(session) => session,
        Err(error) => return RouteBench::failed(route, path, error),
    };
    let auth = format!("Bearer {session}");
    let headers = [("authorization", auth.as_str())];
    let started = Instant::now();
    let cold = match host.request("GET", &url, &headers, None, timeout) {
        Ok(response) => response,
        Err(error) => {
            return RouteBench::failed(route, path, format!("cold request failed: {error}"))
        }
    };
    let cold_ms = elapsed_ms(started);
    let mut status = Some(cold.status);
    let mut ok = (200..300).contains(&cold.status);
    let mut error = if ok {
        None
    } else {
        Some(format!(
            "route returned HTTP {}: {}",
            cold.status,
            snippet(&cold.text())
        ))
    };
    let mut samples = Vec::new();
    if ok {
        for _ in 0..options.iterations {
            let started = Instant::now();
            match host.request("GET", &url, &headers, None, timeout) {
                Ok(response) => {
                    if !(200..300).contains(&response.status) {
                        ok = false;
                        status = Some(response.status);
                        error = Some(format!(
                            "route returned HTTP {}: {}",
                            response.status,
                            snippet(&response.text())
                        ));
                        break;
                    }
                    samples.push(elapsed_ms(started));
                }
                Err(failure) => {
                    ok = false;
                    error = Some(format!("hot request failed: {failure}"));
                    break;
                }
            }
        }
    }
    RouteBench::new(route, path, ok, status, Some(cold_ms), samples, error)
}

/// Split a backend route key into `(METHOD, path)`. The runtime accepts
/// `"GET /path"` and a bare `"/path"` (GET); anything else is not callable.
fn parse_route(key: &str) -> Option<(String, String)> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('/') {
        return Some(("GET".to_string(), trimmed.to_string()));
    }
    let (method, rest) = trimmed.split_once(char::is_whitespace)?;
    let method = method.trim();
    let path = rest.trim();
    if method.is_empty() || !path.starts_with('/') {
        return None;
    }
    Some((method.to_ascii_uppercase(), path.to_string()))
}

fn elapsed_ms(started: Instant) -> f64 {
    round_ms(started.elapsed().as_secs_f64() * 1000.0)
}

fn round_ms(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

fn snippet(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= 200 {
        trimmed.to_string()
    } else {
        let mut short: String = trimmed.chars().take(200).collect();
        short.push('…');
        short
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::server;
    use crate::apps::state;
    use std::path::PathBuf;

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("futureos-bench-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write_app(root: &Path, id: &str, backend: &str) {
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = serde_json::json!({
            "id": id,
            "title": id,
            "entry": "index.html",
            "backend": "server.ts",
        });
        std::fs::write(
            dir.join("app.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(
            dir.join("index.html"),
            "<!doctype html><html><body>ok</body></html>",
        )
        .unwrap();
        std::fs::write(dir.join("server.ts"), backend).unwrap();
    }

    fn list_from_root(root: &Path) -> AppsSnapshot {
        let apps = manifest::scan(root).unwrap_or_default();
        let state = state::read(root);
        AppsSnapshot {
            apps: state::applied(apps, &state),
            server_running: false,
            runtime: None,
            error: None,
        }
    }

    fn options(iterations: usize, timeout_ms: u64) -> BenchOptions {
        BenchOptions {
            iterations,
            timeout_ms,
        }
    }

    #[test]
    fn benchmark_options_are_bounded() {
        assert!(options(1, 1).validate().is_ok());
        assert!(options(DEFAULT_BENCH_ITERATIONS, DEFAULT_BENCH_TIMEOUT_MS)
            .validate()
            .is_ok());
        assert!(options(0, 1000)
            .validate()
            .unwrap_err()
            .contains("--iterations"));
        assert!(options(MAX_BENCH_ITERATIONS + 1, 1000)
            .validate()
            .unwrap_err()
            .contains("--iterations"));
        assert!(options(1, 0).validate().unwrap_err().contains("--timeout"));
        assert!(options(1, MAX_BENCH_TIMEOUT_MS + 1)
            .validate()
            .unwrap_err()
            .contains("--timeout"));
    }

    #[test]
    fn route_keys_parse_into_method_and_path() {
        assert_eq!(
            parse_route("GET /snapshot"),
            Some(("GET".to_string(), "/snapshot".to_string()))
        );
        assert_eq!(
            parse_route("  post   /notes?x=1 "),
            Some(("POST".to_string(), "/notes?x=1".to_string()))
        );
        assert_eq!(
            parse_route("/bare"),
            Some(("GET".to_string(), "/bare".to_string()))
        );
        assert_eq!(parse_route("GET"), None);
        assert_eq!(parse_route("GET relative"), None);
        assert_eq!(parse_route(""), None);
    }

    #[test]
    fn latencies_summarise_samples_as_min_median_max() {
        let timing = LatencyBench::new(10.1234, vec![4.0, 1.5, 3.25, 2.0]);
        assert_eq!(timing.cold_ms, 10.123);
        assert_eq!(timing.hot_min_ms, 1.5);
        assert_eq!(timing.hot_max_ms, 4.0);
        assert_eq!(timing.hot_median_ms, 2.625);
        assert_eq!(timing.samples_ms, vec![4.0, 1.5, 3.25, 2.0]);
        let odd = LatencyBench::new(1.0, vec![3.0, 1.0, 2.0]);
        assert_eq!(odd.hot_median_ms, 2.0);
    }

    #[test]
    fn bench_rejects_unknown_and_invalid_apps_without_a_runtime() {
        let root = TempRoot::new("errors");
        let mut list = || list_from_root(root.path());
        let error = run_at(root.path(), "ghost", &options(1, 1000), &mut list).unwrap_err();
        assert!(error.contains("does not exist"), "{error}");
        let error = run_at(root.path(), "../x", &options(1, 1000), &mut list).unwrap_err();
        assert!(error.contains("invalid app id"), "{error}");
        write_app(root.path(), "broken", "export const routes = {};");
        std::fs::write(root.path().join("broken/app.json"), "{not json").unwrap();
        let error = run_at(root.path(), "broken", &options(1, 1000), &mut list).unwrap_err();
        assert!(error.contains("broken"), "{error}");
        let error = run_at(root.path(), "ghost", &options(0, 1000), &mut list).unwrap_err();
        assert!(error.contains("--iterations"), "{error}");
    }

    #[test]
    fn bench_measures_list_open_and_api_cold_and_hot() {
        if server::doctor().interpreter.is_none() {
            eprintln!("skipping: no Node.js 22.6+ or Bun found");
            return;
        }
        let root = TempRoot::new("measure");
        write_app(
            root.path(),
            "demo",
            r#"
export const routes = {
  "GET /ping": () => ({ ok: true }),
  "GET /slow": async () => {
    await new Promise((resolve) => setTimeout(resolve, 30));
    return { slow: true };
  },
  "POST /touch": () => ({ ok: true }),
};
export function health() {
  return { ok: true };
}
"#,
        );
        let mut list = || list_from_root(root.path());
        let report =
            run_at(root.path(), "demo", &options(2, 5000), &mut list).expect("benchmark demo");
        assert_eq!(report.id, "demo");
        assert_eq!(report.iterations, 2);
        assert_eq!(report.timeout_ms, 5000);
        assert!(report.isolated);
        assert!(report.ok, "{report:#?}");
        assert!(!report.runtime.kind.is_empty());
        assert!(!report.runtime.version.is_empty());
        assert_eq!(report.list.apps, 1);
        assert_eq!(report.list.timing.samples_ms.len(), 2);
        assert!(report.list.timing.cold_ms >= 0.0);
        assert!(report.list.timing.hot_min_ms <= report.list.timing.hot_median_ms);
        assert!(report.list.timing.hot_median_ms <= report.list.timing.hot_max_ms);
        assert_eq!(report.open.samples_ms.len(), 2);
        assert!(report.open.cold_ms >= 0.0);
        let api = report.api.expect("api report");
        assert_eq!(api.health.samples_ms.len(), 2);
        assert_eq!(api.routes.len(), 2, "{api:#?}");
        assert_eq!(api.skipped_routes, vec!["POST /touch".to_string()]);
        let ping = api
            .routes
            .iter()
            .find(|route| route.route == "GET /ping")
            .expect("GET /ping measured");
        assert!(ping.ok);
        assert_eq!(ping.path, "/ping");
        assert_eq!(ping.status, Some(200));
        assert_eq!(ping.samples_ms.len(), 2);
        assert!(ping.cold_ms.unwrap() >= 0.0);
        let slow = api
            .routes
            .iter()
            .find(|route| route.route == "GET /slow")
            .expect("GET /slow measured");
        assert!(slow.ok);
        assert!(slow.cold_ms.unwrap() >= 20.0, "{slow:#?}");
        assert!(slow.hot_median_ms.unwrap() >= 20.0, "{slow:#?}");
    }

    #[test]
    fn bench_omits_api_for_a_page_only_app() {
        if server::doctor().interpreter.is_none() {
            eprintln!("skipping: no Node.js 22.6+ or Bun found");
            return;
        }
        let root = TempRoot::new("page-only");
        write_app(root.path(), "plain", "export const routes = {};");
        let manifest_path = root.path().join("plain/app.json");
        let mut value: Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
        value.as_object_mut().unwrap().remove("backend");
        std::fs::write(&manifest_path, serde_json::to_vec(&value).unwrap()).unwrap();
        let mut list = || list_from_root(root.path());
        let report = run_at(root.path(), "plain", &options(1, 5000), &mut list)
            .expect("benchmark page-only app");
        assert!(report.ok);
        assert!(report.api.is_none());
    }

    #[test]
    fn bench_records_a_route_timeout_in_the_report() {
        if server::doctor().interpreter.is_none() {
            eprintln!("skipping: no Node.js 22.6+ or Bun found");
            return;
        }
        let root = TempRoot::new("timeout");
        write_app(
            root.path(),
            "slowapp",
            r#"
export const routes = {
  "GET /slow": async () => {
    await new Promise((resolve) => setTimeout(resolve, 800));
    return { ok: true };
  },
};
export function health() {
  return { ok: true };
}
"#,
        );
        let mut list = || list_from_root(root.path());
        let report =
            run_at(root.path(), "slowapp", &options(1, 80), &mut list).expect("benchmark slow app");
        assert!(!report.ok, "{report:#?}");
        let api = report.api.expect("api report");
        let slow = &api.routes[0];
        assert!(!slow.ok, "{slow:#?}");
        assert!(slow.samples_ms.is_empty());
        let error = slow.error.as_deref().unwrap_or("").to_string();
        assert!(error.contains("timed out"), "{error}");
    }
}
