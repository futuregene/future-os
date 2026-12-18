//! Browser tool — 1:1 port of `cli/src/commands/browser-tools.ts`.
//!
//! Full surface: `start` / `status` plus the session-based commands
//! (`tabs` / `open` / `snapshot` / `click` / `type` / `press` /
//! `screenshot` / `scroll` / `console`) over the browser subsystem in
//! `crate::browser` (P3).

use crate::browser::backend::{
    BrowserSession, BrowserSessionParams, CaptureScreenshotOptions, ClickOptions, EvaluateRequest,
    OpenPageOptions, PressOptions, ResolvedTarget, TabsAction, TypeOptions,
};
use crate::browser::browser_state::{
    load_browser_config, lock_browser_config, save_browser_config,
};
use crate::browser::chromium::chromium_endpoint::resolve_cdp_endpoint;
use crate::browser::chromium::chromium_manager::{
    endpoint_reachable, find_browser_launcher, resolve_port,
};
use crate::browser::safari::safari_manager::safari_start;
use crate::browser::screenshot_writer::{browser_dir, resolve_screenshot_path, write_screenshot};
use crate::browser::scripts::SNAPSHOT_FUNCTION_SOURCE;
use crate::browser::selector::resolve_target;
use crate::browser::target::{EndpointTarget, SocketSpec};
use crate::browser::types::{BrowserConfig, BrowserConnectionConfig, DEFAULT_TIMEOUTS};
use crate::output::Output;
use serde_json::{json, Map, Value};
use std::path::PathBuf;

const DEFAULT_ENDPOINT: &str = "http://127.0.0.1:9222";
const DEFAULT_PROFILE_DIR: &str = "profile";

/// `BrowserToolEntry` — description/args/example for the catalog.
pub struct BrowserToolEntry {
    pub description: &'static str,
    pub args: Vec<(&'static str, &'static str)>,
    pub example: &'static str,
}

/// `BROWSER_TOOL_CATALOG` — the single `browser` tool.
///
/// Every argument the tool actually reads belongs here: this catalog is what
/// `future tools describe browser` prints, so a flag missing from it is a flag
/// nobody can discover. `endpoint` in particular is the only way to reach a
/// browser that is not on the default TCP port (including a local socket).
pub fn browser_tool_catalog() -> Vec<(&'static str, BrowserToolEntry)> {
    vec![(
        "browser",
        BrowserToolEntry {
            description: "Control a local Chrome/Edge/Safari browser for web automation: navigate pages, take snapshots, click elements, fill forms, capture screenshots. Connects over HTTP (a remote debugging port) or a local socket (`unix:<path>` / `abstract:<name>`, e.g. Chrome on Android).",
            args: vec![
                (
                    "command",
                    "sub-command: start | status | open | snapshot | click | type | press | scroll | screenshot | console | tabs (required)",
                ),
                ("url", "URL to navigate to (for open / start)"),
                (
                    "ref",
                    "element reference from a previous snapshot (for click / type)",
                ),
                (
                    "selector",
                    "CSS selector, when no ref is available (for click / type / scroll)",
                ),
                ("target", "alias for selector"),
                ("text", "text to type into an element (for type)"),
                (
                    "key",
                    "key to press, e.g. \"Enter\" or \"Escape\" (for press)",
                ),
                (
                    "submit",
                    "press Enter after typing, e.g. to submit a form (for type, default: false)",
                ),
                (
                    "clear",
                    "clear the element before typing (for type, default: true)",
                ),
                (
                    "direction",
                    "scroll direction: \"up\" | \"down\" (for scroll, default: down)",
                ),
                (
                    "amount",
                    "scroll distance in pixels (for scroll, default: 300)",
                ),
                (
                    "action",
                    "tab action: list | new | select | close (for tabs, default: list)",
                ),
                (
                    "index",
                    "tab index, from the tab list (for tabs select / close)",
                ),
                (
                    "fullPage",
                    "capture the full scrollable page (for screenshot, default: false)",
                ),
                ("limit", "max snapshot lines to return (default: 80)"),
                (
                    "path",
                    "file path to save screenshot, e.g. ./page.png (for screenshot)",
                ),
                ("output", "alias for path (for screenshot)"),
                (
                    "level",
                    "console message level to filter: \"log\" | \"warn\" | \"error\" (for console)",
                ),
                (
                    "endpoint",
                    "CDP endpoint to use instead of the saved one, e.g. \"http://127.0.0.1:9222\", \"unix:/tmp/chrome.sock\", or \"abstract:chrome_devtools_remote\". Does not modify the saved endpoint.",
                ),
                (
                    "port",
                    "debugging port (for start, default: 9222). Ignored for a socket endpoint.",
                ),
                (
                    "browser",
                    "which browser to launch (for start): \"chrome\" | \"edge\" | \"safari\" (default: auto-detect)",
                ),
                (
                    "executablePath",
                    "browser binary to launch (for start), when auto-detection misses it",
                ),
                (
                    "profileDir",
                    "user-data directory for a launched browser (for start)",
                ),
            ],
            example: "{\"command\": \"open\", \"url\": \"https://example.com\"}",
        },
    )]
}

/// `isBrowserTool(name)`.
pub fn is_browser_tool(name: &str) -> bool {
    name == "browser"
}

/// The readiness window: how long `browser start` keeps asking a launched
/// browser for its debugging endpoint (10 s / 250 ms, matching the TS original).
const READINESS_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);
const READINESS_INTERVAL_MS: u64 = 250;

/// What ends the readiness loop: `None` is production (the wall-clock window
/// above), `Some(max)` is the test seam (stop after `max` probes).
///
/// The seam exists because the "endpoint answers during the window" test would
/// otherwise be a race between the product's 10 s budget and the host's
/// scheduler: the endpoint cannot be up before the launch (a live endpoint
/// takes `resolve_port`'s reuse arm and then `browser_start`'s
/// `already_running` arm), so the test's own mock always has to appear inside
/// the window. With a probe-count budget the outcome depends on the retry loop
/// noticing the answer, not on how long a saturated host takes to schedule the
/// test; the window itself stays covered by
/// `start_launch_never_reachable_reports_starting`.
fn readiness_budget() -> Option<u32> {
    #[cfg(test)]
    if let Some(max) = *READINESS_BUDGET_OVERRIDE.lock().unwrap() {
        return Some(max);
    }
    None
}

#[cfg(test)]
static READINESS_BUDGET_OVERRIDE: std::sync::Mutex<Option<u32>> = std::sync::Mutex::new(None);

/// Sets [`READINESS_BUDGET_OVERRIDE`] and restores the previous value on drop,
/// so a panicking test cannot leak a probe budget into the rest of the binary
/// and a nested guard gives its caller back what it found.
///
/// Note the **matching slot in `browser/safari/safari_manager.rs`**: that one is
/// a window the test owns (no probe count), because the Safari launch tests
/// depended on it; this one still counts probes for its own poll. Two names for
/// one concept — see `coverage/flaky/rust/f1-f3/round.md` for why the chromium
/// twin was not changed in the same round.
#[cfg(test)]
struct ReadinessBudgetGuard {
    previous: Option<u32>,
}

#[cfg(test)]
impl ReadinessBudgetGuard {
    fn set(max_probes: u32) -> Self {
        ReadinessBudgetGuard {
            previous: (*READINESS_BUDGET_OVERRIDE.lock().unwrap()).replace(max_probes),
        }
    }
}

#[cfg(test)]
impl Drop for ReadinessBudgetGuard {
    fn drop(&mut self) {
        *READINESS_BUDGET_OVERRIDE.lock().unwrap() = self.previous.take();
    }
}

/// Test-only override for the browser-launcher lookup (dev machines with a
/// real Chrome install can never reach the no-launcher error arm).
#[cfg(test)]
static BROWSER_LAUNCHER_OVERRIDE: std::sync::Mutex<Option<Option<(String, String)>>> =
    std::sync::Mutex::new(None);

/// Test-only record of browser child PIDs spawned by `browser_start`, so tests
/// can reap the `fake_chrome.py` processes they launch (those `serve_forever()`
/// fakes otherwise leak as orphans across repeated test runs).
#[cfg(test)]
// Recorded from the not-windows spawn path and drained by the unix-only
// test cleanup guard, so on Windows nothing references it.
#[cfg(all(test, not(windows)))]
static SPAWNED_BROWSER_PIDS: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

/// `findBrowserLauncher`, honoring the test override.
fn launcher_for(executable_path: Option<&str>) -> Option<(String, String)> {
    #[cfg(test)]
    if let Some(value) = BROWSER_LAUNCHER_OVERRIDE.lock().unwrap().clone() {
        return value;
    }
    find_browser_launcher(executable_path)
}

/// `LocalToolResult` — `{text?, structuredContent?}`.
#[derive(Debug)]
pub struct LocalToolResult {
    pub text: Option<String>,
    pub structured_content: Option<Value>,
}

/// `callBrowserTool(name, args)` — dispatch on the `command` argument.
pub async fn call_browser_tool(
    _name: &str,
    args: &Map<String, Value>,
    _out: &Output,
) -> Result<LocalToolResult, String> {
    let command = string_arg(args, "command")
        .ok_or_else(|| "browser tool requires \"command\" argument.".to_string())?;

    match command.as_str() {
        "start" => browser_start(args).await,
        "status" => browser_status(args).await,
        "tabs" => with_session(args, |ctx| Box::pin(browser_tabs(ctx))).await,
        "open" => with_session(args, |ctx| Box::pin(browser_open(ctx))).await,
        "snapshot" => with_session(args, |ctx| Box::pin(browser_snapshot(ctx))).await,
        "click" => with_session(args, |ctx| Box::pin(browser_click(ctx))).await,
        "type" => with_session(args, |ctx| Box::pin(browser_type(ctx))).await,
        "press" => with_session(args, |ctx| Box::pin(browser_press(ctx))).await,
        "screenshot" => with_session(args, |ctx| Box::pin(browser_screenshot(ctx))).await,
        "scroll" => with_session(args, |ctx| Box::pin(browser_scroll(ctx))).await,
        "console" => with_session(args, |ctx| Box::pin(browser_console(ctx))).await,
        other => Err(format!(
            "Unknown browser command: \"{other}\". Use: start, status, tabs, open, snapshot, click, type, press, scroll, screenshot, console."
        )),
    }
}

// ── start ───────────────────────────────────────────────────────────

async fn browser_start(args: &Map<String, Value>) -> Result<LocalToolResult, String> {
    let requested_port = number_arg(args, "port").unwrap_or(9222.0);
    if !requested_port.is_finite()
        || requested_port.fract() != 0.0
        || !(1.0..=65535.0).contains(&requested_port)
    {
        return Err("browser start: port must be an integer between 1 and 65535".into());
    }
    let requested_port = requested_port as i64;
    let browser_arg = string_arg(args, "browser");

    // Safari path — delegate to SafariManager.
    if browser_arg.as_deref() == Some("safari") {
        return browser_start_safari(args, requested_port).await;
    }

    // A socket endpoint is attach-only (see `browser_start_socket`). An
    // explicit `--endpoint` decides first; otherwise a socket saved in the
    // config still applies, unless the caller asked for a specific TCP port —
    // that is a request to move back to TCP.
    let socket_source = match (
        string_arg(args, "endpoint"),
        number_arg(args, "port").is_some(),
    ) {
        (Some(raw), _) => Some(raw),
        (None, false) => Some(config_endpoint_or_default(
            &load_browser_config().await.unwrap_or_default(),
        )),
        (None, true) => None,
    };
    if let Some(raw) = socket_source {
        if let Ok(EndpointTarget::Socket(spec)) = EndpointTarget::parse(&raw) {
            return browser_start_socket(&raw, &spec).await;
        }
    }

    // Chrome/Edge/Chromium path
    let port = resolve_port(requested_port).await?;
    let endpoint = format!("http://127.0.0.1:{port}");

    if endpoint_reachable(&endpoint).await {
        let _transaction = lock_browser_config().await?;
        let mut config = load_browser_config().await?;
        let existing_endpoint = config.connection.endpoint().to_string();
        config.connection = BrowserConnectionConfig::Cdp {
            browser_kind: "chromium".to_string(),
            endpoint: endpoint.clone(),
        };
        save_browser_config(&config).await?;
        let note = if !existing_endpoint.is_empty() && existing_endpoint != endpoint {
            format!(
                "Browser endpoint was updated (was {existing_endpoint}). Subsequent commands will use this browser."
            )
        } else {
            "Browser is already running at this endpoint.".to_string()
        };
        return Ok(LocalToolResult {
            text: None,
            structured_content: Some(json!({
                "endpoint": endpoint,
                "status": "already_running",
                "note": note,
            })),
        });
    }

    let executable_path = string_arg(args, "executablePath");
    let launcher = launcher_for(executable_path.as_deref());
    let Some((command, _kind)) = launcher else {
        return Err(
            "Could not find Chrome or Edge. Pass executablePath to browser with command=start."
                .to_string(),
        );
    };

    let profile_dir = match string_arg(args, "profileDir") {
        Some(dir) => PathBuf::from(dir),
        None if port == requested_port => browser_dir().join(DEFAULT_PROFILE_DIR),
        None => browser_dir().join(format!("profile-{port}")),
    };
    let url = string_arg(args, "url").unwrap_or_else(|| "about:blank".to_string());
    tokio::fs::create_dir_all(&profile_dir)
        .await
        .map_err(|e| e.to_string())?;
    tokio::fs::create_dir_all(browser_dir())
        .await
        .map_err(|e| e.to_string())?;

    let chrome_args = vec![
        format!("--remote-debugging-port={port}"),
        format!("--user-data-dir={}", profile_dir.display()),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        url.clone(),
    ];

    #[cfg(windows)]
    {
        // PowerShell Windows-shell launcher so Chrome does not inherit the
        // agent's stdout handle (launchWindowsDetached).
        crate::browser::windows_process::launch_windows_detached(&command, &chrome_args).await?;
    }
    #[cfg(not(windows))]
    {
        // `spawn(..., { detached: true, stdio: "ignore" })` + `child.unref()`.
        let child = tokio::process::Command::new(&command)
            .args(&chrome_args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        #[cfg(test)]
        if let Ok(child) = &child {
            if let Some(pid) = child.id() {
                SPAWNED_BROWSER_PIDS.lock().unwrap().push(pid);
            }
        }
        // Non-test builds intentionally detach + unref the child (matches the
        // TS `child.unref()` semantics); the handle is otherwise unused there.
        #[cfg(not(test))]
        drop(child);
    }

    let budget = readiness_budget();
    let deadline = std::time::Instant::now() + READINESS_WINDOW;
    let mut probes: u32 = 0;
    loop {
        match budget {
            None => {
                if std::time::Instant::now() >= deadline {
                    break;
                }
            }
            Some(max) => {
                if probes >= max {
                    break;
                }
            }
        }
        if endpoint_reachable(&endpoint).await {
            let _transaction = lock_browser_config().await?;
            let mut cfg = load_browser_config().await?;
            cfg.connection = BrowserConnectionConfig::Cdp {
                browser_kind: "chromium".to_string(),
                endpoint: endpoint.clone(),
            };
            cfg.active_url = Some(url);
            save_browser_config(&cfg).await?;
            return Ok(LocalToolResult {
                text: None,
                structured_content: Some(json!({
                    "endpoint": endpoint,
                    "launcher": { "command": command, "args": Vec::<String>::new() },
                    "profileDir": profile_dir.display().to_string(),
                    "port": port,
                    "requestedPort": requested_port,
                    "status": "started",
                })),
            });
        }
        probes += 1;
        crate::utils::time::sleep(READINESS_INTERVAL_MS).await;
    }

    let _transaction = lock_browser_config().await?;
    let mut cfg2 = load_browser_config().await?;
    cfg2.connection = BrowserConnectionConfig::Cdp {
        browser_kind: "chromium".to_string(),
        endpoint: endpoint.clone(),
    };
    cfg2.active_url = Some(url);
    save_browser_config(&cfg2).await?;
    Ok(LocalToolResult {
        text: None,
        structured_content: Some(json!({
            "endpoint": endpoint,
            "launcher": { "command": command, "args": Vec::<String>::new() },
            "profileDir": profile_dir.display().to_string(),
            "port": port,
            "requestedPort": requested_port,
            "status": "starting",
            "note": "Browser was launched, but the debugging endpoint did not answer within 10 seconds.",
        })),
    })
}

/// Why a socket endpoint did not answer, in the terms the user needs.
///
/// Two failures look identical in a bare "not reachable" but have different
/// fixes, so they are told apart:
///
/// - the socket refused the connection (or does not exist) → nothing is
///   listening: the browser is not running;
/// - the socket accepted the connection and then stayed silent → something is
///   there but not serving, which on Android means a backgrounded/frozen
///   browser that must be brought back to the foreground.
///
/// Costs one extra probe, and only on a path that has already failed.
#[cfg(unix)]
async fn unreachable_socket_reason(endpoint: &str, spec: &SocketSpec) -> String {
    if let Err(connect_error) = spec.connect().await {
        return format!(
            "nothing is listening on {spec} ({connect_error}). Start the browser in the \
             environment that owns that socket."
        );
    }
    match tokio::time::timeout(
        std::time::Duration::from_secs(2),
        crate::browser::chromium::socket_http::get(spec, "/json/version"),
    )
    .await
    {
        // Connected, but the probe that said "unreachable" had already timed
        // out; say so rather than blaming the browser's absence.
        Err(_) => format!(
            "{spec} accepted a connection but nothing answered. If the browser is running, \
             bring it to the foreground (it may be backgrounded or frozen), then retry."
        ),
        Ok(Err(error)) => format!("{spec} accepted a connection but the probe failed: {error}"),
        Ok(Ok(_)) => format!(
            "{endpoint} answered a fresh probe but not the one that failed; retry the command."
        ),
    }
}

/// Off Unix there is no socket to connect to, so the distinction cannot be
/// made: say what is true on this platform instead of guessing.
#[cfg(not(unix))]
async fn unreachable_socket_reason(_endpoint: &str, spec: &SocketSpec) -> String {
    format!(
        "{spec} is a socket endpoint, which this platform cannot connect to. \
         Use an http(s) endpoint on this host, or a host that supports Unix sockets."
    )
}

/// `start` for a socket endpoint: attach, never launch.
///
/// There is no port to open and nothing here could be launched — the browser
/// belongs to the environment that owns the socket (Chrome on an Android
/// device, say), and it is already listening. So `start` records the endpoint
/// for later commands, which is what the TCP path does when it finds a
/// browser already running.
async fn browser_start_socket(
    endpoint: &str,
    spec: &SocketSpec,
) -> Result<LocalToolResult, String> {
    if !endpoint_reachable(endpoint).await {
        return Err(format!(
            "browser start: {}\n\
             The browser is not something this tool can launch for you — it belongs to \
             the environment that owns that socket.",
            unreachable_socket_reason(endpoint, spec).await
        ));
    }
    let _transaction = lock_browser_config().await?;
    let mut config = load_browser_config().await?;
    let existing_endpoint = config.connection.endpoint().to_string();
    config.connection = BrowserConnectionConfig::Cdp {
        browser_kind: "chromium".to_string(),
        endpoint: endpoint.to_string(),
    };
    save_browser_config(&config).await?;
    let note = if !existing_endpoint.is_empty() && existing_endpoint != endpoint {
        format!(
            "Browser endpoint was updated (was {existing_endpoint}). Subsequent commands will use this browser."
        )
    } else {
        "Browser is already running at this endpoint.".to_string()
    };
    Ok(LocalToolResult {
        text: None,
        structured_content: Some(json!({
            "endpoint": endpoint,
            "socket": spec.to_string(),
            "status": "already_running",
            "note": note,
        })),
    })
}

/// Safari start path (browser-tools.ts `if (browserArg === "safari")`).
async fn browser_start_safari(
    args: &Map<String, Value>,
    requested_port: i64,
) -> Result<LocalToolResult, String> {
    let result = safari_start(requested_port, string_arg(args, "url").as_deref()).await;
    match result {
        Ok(result) => {
            // Persist connection config (safari_start always returns a
            // Webdriver connection on success).
            debug_assert_eq!(result.connection.protocol(), "webdriver");
            let _transaction = lock_browser_config().await?;
            let mut config = load_browser_config().await?;
            config.connection = result.connection.clone();
            config.active_url = string_arg(args, "url");
            save_browser_config(&config).await?;
            Ok(LocalToolResult {
                text: None,
                structured_content: Some(json!({
                    "endpoint": result.connection.endpoint(),
                    "launcher": result.launcher,
                    "port": result.port,
                    "status": result.status,
                    "browserKind": "safari",
                })),
            })
        }
        Err(e) => {
            if is_permission_error(&e) {
                Ok(LocalToolResult {
                    text: None,
                    structured_content: Some(json!({
                        "status": "permission_required",
                        "browserKind": "safari",
                        "actionRequired": {
                            "description": "Safari remote automation is not enabled. This is a one-time setup.",
                            "steps": [
                                "Open Terminal and run: safaridriver --enable",
                                "You may be prompted for your password or to confirm in System Settings.",
                            ],
                            "command": "safaridriver --enable",
                        },
                    })),
                })
            } else {
                Err(e)
            }
        }
    }
}

fn is_permission_error(e: &str) -> bool {
    // SafariManager.translateError → BrowserPermissionError. The message is
    // "Safari remote automation is disabled." with code browser_permission_error.
    // Detect via the marker we emit in safari_manager::permission_error().
    e == "Safari remote automation is disabled."
}

// ── status ──────────────────────────────────────────────────────────

async fn browser_status(args: &Map<String, Value>) -> Result<LocalToolResult, String> {
    let endpoint = endpoint_for(args).await;
    // A socket endpoint has no URL to GET: the transport *is* the socket, so it
    // goes through the shared resolver. Keeping the HTTP path below as it is
    // preserves the status-code field it reports on an HTTP error.
    if matches!(
        EndpointTarget::parse(&endpoint),
        Ok(EndpointTarget::Socket(_))
    ) {
        let spec = match EndpointTarget::parse(&endpoint) {
            Ok(EndpointTarget::Socket(spec)) => spec,
            // Unreachable: the guard above matched a socket.
            _ => return Err(format!("not a socket endpoint: {endpoint}")),
        };
        return Ok(match resolve_cdp_endpoint(&endpoint, 1_000).await {
            Ok(info) => LocalToolResult {
                text: None,
                structured_content: Some(json!({
                    "endpoint": endpoint,
                    "reachable": true,
                    "version": info.version,
                })),
            },
            Err(_) => LocalToolResult {
                text: None,
                structured_content: Some(json!({
                    "endpoint": endpoint,
                    "reachable": false,
                    "error": unreachable_socket_reason(&endpoint, &spec).await,
                })),
            },
        });
    }
    let client = future_agent::http::client();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        client
            .get(format!("{endpoint}/json/version"))
            .timeout(std::time::Duration::from_secs(1))
            .send(),
    )
    .await;
    match result {
        Ok(Ok(response)) if response.status().is_success() => {
            let version: Value = response.json().await.unwrap_or(Value::Null);
            Ok(LocalToolResult {
                text: None,
                structured_content: Some(json!({
                    "endpoint": endpoint,
                    "reachable": true,
                    "version": version,
                })),
            })
        }
        Ok(Ok(response)) => Ok(LocalToolResult {
            text: None,
            structured_content: Some(json!({
                "endpoint": endpoint,
                "reachable": false,
                "status": response.status().as_u16(),
            })),
        }),
        _ => Ok(LocalToolResult {
            text: None,
            structured_content: Some(json!({
                "endpoint": endpoint,
                "reachable": false,
                "error": "Local browser endpoint is not reachable.",
            })),
        }),
    }
}

// ── BrowserSession context ──────────────────────────────────────────

struct SessionContext {
    session: Box<dyn BrowserSession>,
    config: BrowserConfig,
    /// Cloned copy of the tool args for the command body (avoids borrowing
    /// the caller's map across the HRTB closure boundary).
    args: Map<String, Value>,
}

/// `createSession(config, endpoint)`.
async fn create_session(
    config: &BrowserConfig,
    endpoint: &str,
) -> Result<Box<dyn BrowserSession>, String> {
    match &config.connection {
        BrowserConnectionConfig::Cdp { browser_kind, .. } => {
            // Refine browserKind from /json/version.
            let mut browser_kind = browser_kind.clone();
            if browser_kind == "chromium" {
                let refined = resolve_cdp_endpoint(endpoint, 5_000).await;
                if let Ok(info) = refined {
                    browser_kind = info.browser_kind;
                    // Atomically update config (only when the saved config is
                    // still the generic "chromium" CDP form).
                    let _transaction = lock_browser_config().await?;
                    let refinable = load_browser_config().await.ok().filter(|fresh| {
                        fresh.connection.protocol() == "cdp"
                            && fresh.connection.browser_kind() == "chromium"
                            && fresh.connection.endpoint() == endpoint
                    });
                    if let Some(mut updated) = refinable {
                        updated.connection = BrowserConnectionConfig::Cdp {
                            browser_kind: browser_kind.clone(),
                            endpoint: updated.connection.endpoint().to_string(),
                        };
                        let _ = save_browser_config(&updated).await;
                    }
                }
                // On error: keep "chromium".
            }
            crate::browser::create_default_session(BrowserSessionParams::Cdp {
                browser_kind,
                endpoint: endpoint.to_string(),
                timeouts: DEFAULT_TIMEOUTS,
                active_page_id: config.active_page_id.clone(),
                init_tab_order: config.tab_order.clone(),
            })
        }
        BrowserConnectionConfig::Webdriver { session_id, .. } => {
            if session_id.is_empty() {
                return Err("sessionId required for webdriver".to_string());
            }
            crate::browser::create_default_session(BrowserSessionParams::Webdriver {
                endpoint: endpoint.to_string(),
                session_id: session_id.clone(),
                timeouts: DEFAULT_TIMEOUTS,
                active_page_id: config.active_page_id.clone(),
            })
        }
    }
}

type SessionCommand<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<LocalToolResult, String>> + Send + 'a>,
>;

/// `withSession(args, fn)` — `fn(ctx, args)` runs with a live session.
async fn with_session<F>(args: &Map<String, Value>, f: F) -> Result<LocalToolResult, String>
where
    F: for<'a> FnOnce(&'a mut SessionContext) -> SessionCommand<'a>,
{
    let config = load_browser_config().await?;

    let endpoint = ensure_browser(args).await?;
    // create_session only fails for a webdriver config with an empty session
    // id, which the config-file loader rejects — so no retry arm is needed
    // here (the TS original kept one for a failure mode the port narrowed
    // away); ensure_browser above already handles the auto-start flow.
    let session: Box<dyn BrowserSession> = create_session(&config, &endpoint).await?;

    let mut ctx = SessionContext {
        session,
        config,
        args: args.clone(),
    };
    let result = f(&mut ctx).await;
    ctx.session.disconnect().await.ok();
    result
}

// ── Browser Tabs ────────────────────────────────────────────────────

async fn browser_tabs(ctx: &mut SessionContext) -> Result<LocalToolResult, String> {
    let action = string_arg(&ctx.args, "action").unwrap_or_else(|| "list".to_string());

    if action == "list" {
        let result = ctx.session.tabs(&TabsAction::List).await?;
        // Storing the order here is what makes a later `tabs select --index N`
        // address the tab this listing named.
        let order = ctx.session.tab_order();
        save_tab_order(&order).await?;
        let tabs = match result {
            crate::browser::backend::InternalTabsResult::List { tabs } => {
                tabs.iter().map(tab_json).collect::<Vec<_>>()
            }
            _ => Vec::new(),
        };
        return Ok(LocalToolResult {
            text: None,
            structured_content: Some(json!({
                "tabs": tabs,
                "tabCount": tabs.len(),
            })),
        });
    }

    if action == "new" {
        let url = string_arg(&ctx.args, "url");
        let result = ctx.session.tabs(&TabsAction::New { url }).await?;
        let (page, index) = match result {
            crate::browser::backend::InternalTabsResult::New { page, index } => (page, index),
            _ => return Err("Unexpected tabs result".to_string()),
        };
        save_active_page(&page.url, Some(&page.page_id)).await?;
        // Refresh full tab list so the response shape matches "list".
        let tabs = list_tabs(ctx).await?;
        return Ok(LocalToolResult {
            text: None,
            structured_content: Some(json!({
                "tabs": tabs.0,
                "tabCount": tabs.1,
                "created": { "index": index, "url": page.url },
            })),
        });
    }

    let index = number_arg(&ctx.args, "index");
    let Some(index) = index else {
        return Err(format!(
            "browser command tabs: action \"{action}\" requires a valid 0-based index."
        ));
    };
    if !index.is_finite() || index < 0.0 || index.fract() != 0.0 || index >= usize::MAX as f64 {
        return Err(format!(
            "browser command tabs: action \"{action}\" requires a valid 0-based index."
        ));
    }
    let index = index as usize;

    if action == "select" {
        let result = ctx.session.tabs(&TabsAction::Select { index }).await?;
        let page = match result {
            crate::browser::backend::InternalTabsResult::Select { page } => page,
            _ => return Err("Unexpected tabs result".to_string()),
        };
        save_active_page(&page.url, Some(&page.page_id)).await?;
        let tabs = list_tabs(ctx).await?;
        return Ok(LocalToolResult {
            text: None,
            structured_content: Some(json!({
                "tabs": tabs.0,
                "tabCount": tabs.1,
                "selected": { "index": index, "url": page.url },
            })),
        });
    }

    if action == "close" {
        let result = ctx.session.tabs(&TabsAction::Close { index }).await?;
        let url = match result {
            crate::browser::backend::InternalTabsResult::Close { url, .. } => url,
            _ => return Err("Unexpected tabs result".to_string()),
        };
        let tabs = list_tabs(ctx).await?;
        return Ok(LocalToolResult {
            text: None,
            structured_content: Some(json!({
                "tabs": tabs.0,
                "tabCount": tabs.1,
                "closed": { "index": index, "url": url },
            })),
        });
    }

    Err(
        "browser command tabs: action must be \"list\", \"new\", \"select\", or \"close\"."
            .to_string(),
    )
}

/// `(tabs, tabCount)` — the full tab list in the "list" shape.
/// One tab, as the tool reports it.
///
/// The single place this shape is built: `list` and the refresh after
/// `new`/`select`/`close` must agree, and when they did not (`visible` was
/// missing from the refresh) the same command reported different fields
/// depending on the action.
/// Remember the tab order the session just used.
///
/// Each invocation is a fresh process, so an order that is not stored is
/// re-derived from CDP discovery order next time — which is how `--index 1`
/// could address a different tab than it did a moment ago.
async fn save_tab_order(order: &[String]) -> Result<(), String> {
    if order.is_empty() {
        return Ok(());
    }
    let _transaction = lock_browser_config().await?;
    let mut config = load_browser_config().await?;
    config.tab_order = Some(order.to_vec());
    save_browser_config(&config).await.map_err(String::from)
}

fn tab_json(tab: &crate::browser::backend::InternalTabInfo) -> Value {
    json!({
        "index": tab.index,
        "title": tab.title,
        "url": tab.url,
        // `active` is what commands will act on; `visible` is what the page
        // says the user is looking at. Normally equal — they diverge exactly
        // when a command would touch something the user cannot see, which is
        // why both are reported.
        "active": tab.active,
        "visible": tab.visible,
    })
}

async fn list_tabs(ctx: &mut SessionContext) -> Result<(Vec<Value>, usize), String> {
    let result = ctx.session.tabs(&TabsAction::List).await?;
    let tabs = match result {
        crate::browser::backend::InternalTabsResult::List { tabs } => {
            tabs.iter().map(tab_json).collect::<Vec<_>>()
        }
        _ => Vec::new(),
    };
    let count = tabs.len();
    Ok((tabs, count))
}

// ── Browser Open ────────────────────────────────────────────────────

async fn browser_open(ctx: &mut SessionContext) -> Result<LocalToolResult, String> {
    let url = string_arg(&ctx.args, "url")
        .ok_or_else(|| "browser command open requires url.".to_string())?;
    let page = ctx.session.open(&url, OpenPageOptions::default()).await?;
    clear_refs().await?;
    save_active_page(&page.url, Some(&page.page_id)).await?;
    Ok(LocalToolResult {
        text: None,
        structured_content: Some(json!({
            "title": page.title,
            "url": page.url,
        })),
    })
}

// ── Browser Snapshot ────────────────────────────────────────────────

async fn browser_snapshot(ctx: &mut SessionContext) -> Result<LocalToolResult, String> {
    let limit = number_arg(&ctx.args, "limit").unwrap_or(80.0);
    let snapshot: Value = ctx
        .session
        .evaluate(&EvaluateRequest::Function {
            function_declaration: SNAPSHOT_FUNCTION_SOURCE.to_string(),
            // JS serializes integral numbers without ".0" — match JSON.stringify.
            arguments: vec![js_number(limit)],
        })
        .await?;

    let title = snapshot
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let url = snapshot
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let items = snapshot
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut refs: Map<String, Value> = Map::new();
    let mut lines: Vec<String> = Vec::new();
    let mut elements: Vec<Value> = Vec::new();
    for item in &items {
        let r#ref = item
            .get("ref")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let selector = item
            .get("selector")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let role = item
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let disabled = item
            .get("disabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let checked = item.get("checked").cloned();
        let href = item.get("href").and_then(Value::as_str).map(str::to_string);

        refs.insert(r#ref.clone(), Value::String(selector.clone()));

        // state = [disabled?, checked?, href?].filter(Boolean).join(" ")
        let mut state_parts: Vec<String> = Vec::new();
        if disabled {
            state_parts.push("disabled".to_string());
        }
        if let Some(c) = &checked {
            if !c.is_null() {
                state_parts.push(format!("checked={c}"));
            }
        }
        if let Some(h) = &href {
            if !h.is_empty() {
                state_parts.push(format!("href={h}"));
            }
        }
        let state = state_parts.join(" ");
        let line = if state.is_empty() {
            format!("- {role} \"{name}\" [ref={}]", r#ref)
        } else {
            format!("- {role} \"{name}\" [ref={}] {state}", r#ref)
        };
        lines.push(line);

        // elements: item without selector, in TS key order.
        let mut element = Map::new();
        element.insert("ref".to_string(), json!(r#ref));
        element.insert("role".to_string(), json!(role));
        element.insert("name".to_string(), json!(name));
        element.insert(
            "tag".to_string(),
            item.get("tag").cloned().unwrap_or(Value::Null),
        );
        element.insert("disabled".to_string(), json!(disabled));
        element.insert("checked".to_string(), checked.unwrap_or(Value::Null));
        element.insert(
            "href".to_string(),
            href.map(Value::String).unwrap_or(Value::Null),
        );
        elements.push(Value::Object(element));
    }

    save_refs_and_url(&refs, &url).await?;

    let mut text_lines = Vec::new();
    text_lines.push(format!("Page: {title}"));
    text_lines.push(format!("URL: {url}"));
    text_lines.push(String::new());
    text_lines.extend(lines);

    Ok(LocalToolResult {
        text: Some(text_lines.join("\n")),
        structured_content: Some(json!({
            "title": title,
            "url": url,
            "elements": elements,
        })),
    })
}

// ── Browser Click ──────────────────────────────────────────────────

async fn browser_click(ctx: &mut SessionContext) -> Result<LocalToolResult, String> {
    let target = resolve_target_from_args(&ctx.args, &ctx.config)?;
    let result = ctx.session.click(&target, ClickOptions::default()).await?;
    save_active_page(&result.url, Some(&result.page_id)).await?;
    Ok(LocalToolResult {
        text: None,
        structured_content: Some(json!({
            "clicked": target.original,
            "selector": target.selector,
            "title": result.title,
            "url": result.url,
        })),
    })
}

// ── Browser Type ───────────────────────────────────────────────────

async fn browser_type(ctx: &mut SessionContext) -> Result<LocalToolResult, String> {
    let text = string_arg(&ctx.args, "text")
        .ok_or_else(|| "browser command type requires text.".to_string())?;
    let target = resolve_target_from_args(&ctx.args, &ctx.config)?;
    let clear = boolean_arg(&ctx.args, "clear").unwrap_or(true);
    let submit = boolean_arg(&ctx.args, "submit").unwrap_or(false);
    let result = ctx
        .session
        .r#type(
            &target,
            &text,
            TypeOptions {
                clear: Some(clear),
                submit: Some(submit),
                timeout_ms: None,
            },
        )
        .await?;
    Ok(LocalToolResult {
        text: None,
        structured_content: Some(json!({
            "typed": target.original,
            "selector": target.selector,
            "submitted": result.submitted,
        })),
    })
}

// ── Browser Press ──────────────────────────────────────────────────

async fn browser_press(ctx: &mut SessionContext) -> Result<LocalToolResult, String> {
    let key = string_arg(&ctx.args, "key")
        .ok_or_else(|| "browser command press requires key.".to_string())?;
    let target = resolve_target_from_args_optional(&ctx.args, &ctx.config)?;
    let result = ctx
        .session
        .press(&key, target.as_ref(), PressOptions::default())
        .await?;
    save_active_page(&result.url, Some(&result.page_id)).await?;
    Ok(LocalToolResult {
        text: None,
        structured_content: Some(json!({
            "key": key,
            "title": result.title,
            "url": result.url,
        })),
    })
}

// ── Browser Screenshot ─────────────────────────────────────────────

async fn browser_screenshot(ctx: &mut SessionContext) -> Result<LocalToolResult, String> {
    let explicit_path = string_arg(&ctx.args, "path").or_else(|| string_arg(&ctx.args, "output"));
    let path = resolve_screenshot_path(explicit_path.as_deref());
    let bytes = ctx
        .session
        .capture_screenshot(&CaptureScreenshotOptions {
            full_page: boolean_arg(&ctx.args, "fullPage").unwrap_or(false),
            format: "png",
            quality: None,
        })
        .await?;
    let written = write_screenshot(&bytes, &path).await?;
    let title: String = ctx
        .session
        .evaluate(&EvaluateRequest::Expression {
            expression: "document.title".to_string(),
        })
        .await
        .map(|v| v.as_str().unwrap_or("").to_string())
        .unwrap_or_default();
    let url: String = ctx
        .session
        .evaluate(&EvaluateRequest::Expression {
            expression: "location.href".to_string(),
        })
        .await
        .map(|v| v.as_str().unwrap_or("").to_string())
        .unwrap_or_default();
    Ok(LocalToolResult {
        text: None,
        structured_content: Some(json!({
            "path": written.path,
            "filename": written.filename,
            "title": title,
            "url": url,
        })),
    })
}

// ── Browser Scroll ─────────────────────────────────────────────────

async fn browser_scroll(ctx: &mut SessionContext) -> Result<LocalToolResult, String> {
    let direction = string_arg(&ctx.args, "direction").unwrap_or_else(|| "down".to_string());
    let amount = number_arg(&ctx.args, "amount").unwrap_or(300.0);
    let target = string_arg(&ctx.args, "ref").or_else(|| string_arg(&ctx.args, "selector"));

    let px = if direction == "down" || direction == "up" {
        0.0
    } else {
        amount
    };
    let py = if direction == "down" {
        amount
    } else if direction == "up" {
        -amount
    } else {
        0.0
    };

    if let Some(target) = &target {
        // Scroll a specific element.
        let resolved = resolve_target_from_args_optional(&ctx.args, &ctx.config)?;
        let selector = resolved
            .as_ref()
            .map(|r| r.selector.clone())
            .unwrap_or_else(|| target.clone());
        ctx.session
            .evaluate(&EvaluateRequest::Function {
                function_declaration: "function(sel, x, y) { var el = document.querySelector(sel); if (el) el.scrollBy({ left: x, top: y, behavior: 'smooth' }); }".to_string(),
                arguments: vec![json!(selector), json!(px), json!(py)],
            })
            .await?;
    } else {
        // Scroll the page.
        ctx.session
            .evaluate(&EvaluateRequest::Function {
                function_declaration:
                    "function(x, y) { window.scrollBy({ left: x, top: y, behavior: 'smooth' }); }"
                        .to_string(),
                arguments: vec![json!(px), json!(py)],
            })
            .await?;
    }

    let amount_out = js_number(amount);
    Ok(LocalToolResult {
        text: None,
        structured_content: Some(json!({
            "scrolled": {
                "direction": direction,
                "amount": amount_out,
                "target": target.unwrap_or_else(|| "page".to_string()),
            }
        })),
    })
}

// ── Browser Console ────────────────────────────────────────────────

async fn browser_console(ctx: &mut SessionContext) -> Result<LocalToolResult, String> {
    let level = string_arg(&ctx.args, "level");
    let raw = ctx
        .session
        .evaluate(&EvaluateRequest::Expression {
            expression: "(globalThis.__futureConsoleLogs) || []".to_string(),
        })
        .await?;

    let logs: Vec<Value> = match raw {
        Value::Array(items) => items
            .into_iter()
            .filter(|e| e.is_object())
            .filter(|e| {
                level
                    .as_deref()
                    .map(|l| e.get("level").and_then(Value::as_str) == Some(l))
                    .unwrap_or(true)
            })
            .collect(),
        _ => Vec::new(),
    };

    let note = if logs.is_empty() {
        Some("No buffered console messages. The hook captures messages after a Future browser tool has touched the page.".to_string())
    } else {
        None
    };

    let mut sc = Map::new();
    sc.insert("logs".to_string(), Value::Array(logs));
    if let Some(note) = note {
        sc.insert("note".to_string(), Value::String(note));
    }
    Ok(LocalToolResult {
        text: None,
        structured_content: Some(Value::Object(sc)),
    })
}

// ── Helpers ─────────────────────────────────────────────────────────

fn resolve_target_from_args(
    args: &Map<String, Value>,
    config: &BrowserConfig,
) -> Result<ResolvedTarget, String> {
    let input = string_arg(args, "selector")
        .or_else(|| string_arg(args, "target"))
        .or_else(|| string_arg(args, "ref"));
    let Some(input) = input else {
        return Err("Expected ref, selector, or target.".to_string());
    };
    resolve_target(Some(&input), config).map_err(|e| e.to_string())
}

fn resolve_target_from_args_optional(
    args: &Map<String, Value>,
    config: &BrowserConfig,
) -> Result<Option<ResolvedTarget>, String> {
    let input = string_arg(args, "selector")
        .or_else(|| string_arg(args, "target"))
        .or_else(|| string_arg(args, "ref"));
    let Some(input) = input else {
        return Ok(None);
    };
    // If it's a ref but optional, just use as selector (for press on page body).
    match resolve_target(Some(&input), config) {
        Ok(t) => Ok(Some(t)),
        Err(_) => Ok(None),
    }
}

async fn save_active_page(url: &str, page_id: Option<&str>) -> Result<(), String> {
    let _transaction = lock_browser_config().await?;
    let mut config = load_browser_config().await?;
    config.active_url = Some(url.to_string());
    if let Some(pid) = page_id {
        config.active_page_id = Some(pid.to_string());
    }
    save_browser_config(&config).await.map_err(String::from)
}

async fn clear_refs() -> Result<(), String> {
    let _transaction = lock_browser_config().await?;
    let mut config = load_browser_config().await?;
    config.refs = Some(Map::new());
    save_browser_config(&config).await.map_err(String::from)
}

async fn save_refs_and_url(refs: &Map<String, Value>, url: &str) -> Result<(), String> {
    let _transaction = lock_browser_config().await?;
    let mut config = load_browser_config().await?;
    config.refs = Some(refs.clone());
    config.active_url = Some(url.to_string());
    save_browser_config(&config).await.map_err(String::from)
}

/// `config.connection.endpoint || DEFAULT_ENDPOINT` — extracted so the
/// empty-endpoint fallback is unit-testable (validated config files always
/// carry an endpoint, so only a hand-built config reaches it).
fn config_endpoint_or_default(config: &BrowserConfig) -> String {
    let endpoint = config.connection.endpoint();
    if endpoint.is_empty() {
        DEFAULT_ENDPOINT.to_string()
    } else {
        endpoint.to_string()
    }
}

async fn endpoint_for(args: &Map<String, Value>) -> String {
    let config = load_browser_config().await.unwrap_or_default();
    string_arg(args, "endpoint").unwrap_or_else(|| config_endpoint_or_default(&config))
}

async fn ensure_browser(args: &Map<String, Value>) -> Result<String, String> {
    let explicit_endpoint = string_arg(args, "endpoint");
    let endpoint = endpoint_for(args).await;
    if endpoint_reachable(&endpoint).await {
        return Ok(endpoint);
    }

    if let Some(explicit_endpoint) = explicit_endpoint {
        return Err(format!(
            "Local browser endpoint is not reachable: {explicit_endpoint}. Check the browser was started with a reachable remote debugging endpoint."
        ));
    }

    browser_start(args).await?;
    wait_for_saved_endpoint(DEFAULT_ENDPOINT, 10_000).await
}

/// The endpoint `browser_start` saved to the config, or the fallback when
/// the config carries none (defensive — validated configs always have one).
fn started_endpoint_or(config: &BrowserConfig, fallback_endpoint: &str) -> String {
    let ep = config.connection.endpoint();
    if ep.is_empty() {
        fallback_endpoint.to_string()
    } else {
        ep.to_string()
    }
}

async fn wait_for_saved_endpoint(
    fallback_endpoint: &str,
    timeout_ms: u64,
) -> Result<String, String> {
    let config = load_browser_config().await?;
    let started_endpoint = started_endpoint_or(&config, fallback_endpoint);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    while std::time::Instant::now() < deadline {
        if endpoint_reachable(&started_endpoint).await {
            return Ok(started_endpoint);
        }
        crate::utils::time::sleep(250).await;
    }

    Err(format!(
        "Local browser endpoint is not reachable after auto-start: {started_endpoint}."
    ))
}

/// JS-style number serialization: JSON.stringify(300) === "300" (not "300.0").
fn js_number(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9_007_199_254_740_992.0 {
        Value::Number(serde_json::Number::from(v as i64))
    } else {
        serde_json::Number::from_f64(v)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

// ── arg helpers ─────────────────────────────────────────────────────

fn string_arg(args: &Map<String, Value>, key: &str) -> Option<String> {
    match args.get(key) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn number_arg(args: &Map<String, Value>, key: &str) -> Option<f64> {
    match args.get(key) {
        Some(Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()),
        _ => None,
    }
}

fn boolean_arg(args: &Map<String, Value>, key: &str) -> Option<bool> {
    match args.get(key) {
        Some(Value::Bool(b)) => Some(*b),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::backend::{
        InternalActionResult, InternalPageInfo, InternalTabInfo, InternalTabsResult,
        InternalTypeResult,
    };
    use crate::browser::browser_state::load_browser_config;

    /// Kill every browser child PID recorded by `browser_start` on drop, so the
    /// `fake_chrome.py` fakes launched by tests don't leak as orphan processes.
    #[cfg(unix)]
    struct SpawnedBrowserCleanup;
    #[cfg(unix)]
    impl Drop for SpawnedBrowserCleanup {
        fn drop(&mut self) {
            let pids = std::mem::take(&mut *SPAWNED_BROWSER_PIDS.lock().unwrap());
            for pid in pids {
                let _ = std::process::Command::new("kill")
                    .arg(pid.to_string())
                    .status();
            }
        }
    }

    // ── MockSession ───────────────────────────────────────────────────

    /// Canned BrowserSession for command-body tests: each method returns the
    /// configured result (or a sane default) and records the call.
    struct MockSession {
        tabs_new: Option<Result<InternalTabsResult, String>>,
        tabs_list: Option<Result<InternalTabsResult, String>>,
        tabs_select: Option<Result<InternalTabsResult, String>>,
        tabs_close: Option<Result<InternalTabsResult, String>>,
        open_result: Option<Result<InternalPageInfo, String>>,
        click_result: Option<Result<InternalActionResult, String>>,
        type_result: Option<Result<InternalTypeResult, String>>,
        press_result: Option<Result<InternalActionResult, String>>,
        screenshot_result: Option<Result<Vec<u8>, String>>,
        /// Custom evaluate responder (checked before the defaults).
        #[allow(clippy::type_complexity)]
        on_eval: Option<Box<dyn Fn(&EvaluateRequest) -> Result<Value, String> + Send + Sync>>,
        /// Snapshot function result (items etc.).
        snapshot_value: Value,
        /// Console-logs expression result.
        console_logs: Value,
        /// Recorded evaluate expressions (function source markers).
        eval_log: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl Default for MockSession {
        fn default() -> Self {
            MockSession {
                tabs_new: None,
                tabs_list: None,
                tabs_select: None,
                tabs_close: None,
                open_result: None,
                click_result: None,
                type_result: None,
                press_result: None,
                screenshot_result: None,
                on_eval: None,
                snapshot_value: json!({"title": "Snap T", "url": "http://snap/", "items": []}),
                console_logs: json!([]),
                eval_log: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            }
        }
    }

    fn page_info(id: &str) -> InternalPageInfo {
        InternalPageInfo {
            page_id: id.to_string(),
            title: format!("Title {id}"),
            url: format!("http://{id}/"),
        }
    }

    fn action_result(id: &str) -> InternalActionResult {
        InternalActionResult {
            page_id: id.to_string(),
            title: format!("Title {id}"),
            url: format!("http://{id}/"),
            did_navigate: false,
        }
    }

    #[async_trait::async_trait]
    impl BrowserSession for MockSession {
        fn kind(&self) -> &'static str {
            "mock"
        }
        fn protocol(&self) -> &'static str {
            "cdp"
        }

        async fn open(
            &mut self,
            _url: &str,
            _options: OpenPageOptions,
        ) -> Result<InternalPageInfo, String> {
            match &self.open_result {
                Some(Ok(v)) => Ok(v.clone()),
                Some(Err(e)) => Err(e.clone()),
                None => Ok(page_info("p1")),
            }
        }

        async fn click(
            &mut self,
            _target: &ResolvedTarget,
            _options: ClickOptions,
        ) -> Result<InternalActionResult, String> {
            match &self.click_result {
                Some(Ok(v)) => Ok(v.clone()),
                Some(Err(e)) => Err(e.clone()),
                None => Ok(action_result("p1")),
            }
        }

        async fn r#type(
            &mut self,
            target: &ResolvedTarget,
            _text: &str,
            options: TypeOptions,
        ) -> Result<InternalTypeResult, String> {
            match &self.type_result {
                Some(Ok(v)) => Ok(v.clone()),
                Some(Err(e)) => Err(e.clone()),
                None => Ok(InternalTypeResult {
                    page_id: "p1".to_string(),
                    typed: target.selector.clone(),
                    submitted: options.submit.unwrap_or(false),
                }),
            }
        }

        async fn press(
            &mut self,
            _key: &str,
            _target: Option<&ResolvedTarget>,
            _options: PressOptions,
        ) -> Result<InternalActionResult, String> {
            match &self.press_result {
                Some(Ok(v)) => Ok(v.clone()),
                Some(Err(e)) => Err(e.clone()),
                None => Ok(action_result("p1")),
            }
        }

        async fn tabs(&mut self, action: &TabsAction) -> Result<InternalTabsResult, String> {
            let canned = match action {
                TabsAction::List => &self.tabs_list,
                TabsAction::New { .. } => &self.tabs_new,
                TabsAction::Select { .. } => &self.tabs_select,
                TabsAction::Close { .. } => &self.tabs_close,
            };
            match canned {
                Some(Ok(v)) => Ok(v.clone()),
                Some(Err(e)) => Err(e.clone()),
                None => Ok(match action {
                    TabsAction::List => InternalTabsResult::List { tabs: vec![] },
                    TabsAction::New { .. } => InternalTabsResult::New {
                        page: page_info("p-new"),
                        index: 0,
                    },
                    TabsAction::Select { .. } => InternalTabsResult::Select {
                        page: page_info("p-sel"),
                    },
                    TabsAction::Close { .. } => InternalTabsResult::Close {
                        url: "http://closed/".to_string(),
                        index: 0,
                    },
                }),
            }
        }

        async fn evaluate(&mut self, request: &EvaluateRequest) -> Result<Value, String> {
            let marker = match request {
                EvaluateRequest::Expression { expression } => expression.clone(),
                EvaluateRequest::Function {
                    function_declaration,
                    ..
                } => function_declaration.clone(),
            };
            self.eval_log.lock().unwrap().push(marker.clone());
            if let Some(f) = &self.on_eval {
                return f(request);
            }
            // Marker order matters: the snapshot source mentions
            // document.title/location.href in its body.
            if marker.contains("escapeCss") {
                return Ok(self.snapshot_value.clone());
            }
            if marker.contains("__futureConsoleLogs") {
                return Ok(self.console_logs.clone());
            }
            if marker.contains("document.title") {
                return Ok(json!("Eval Title"));
            }
            if marker.contains("location.href") {
                return Ok(json!("http://eval/"));
            }
            Ok(Value::Null)
        }

        async fn capture_screenshot(
            &mut self,
            _options: &CaptureScreenshotOptions,
        ) -> Result<Vec<u8>, String> {
            match &self.screenshot_result {
                Some(Ok(v)) => Ok(v.clone()),
                Some(Err(e)) => Err(e.clone()),
                None => Ok(b"png".to_vec()),
            }
        }

        async fn disconnect(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    // ── Test scaffolding ──────────────────────────────────────────────

    /// Isolated FUTURE_HOME (browser config) + the shared env lock.
    #[allow(clippy::type_complexity)]
    async fn isolated_home() -> (
        crate::test_env::EnvironmentGuard,
        crate::test_env::EnvGuard,
        tempfile::TempDir,
    ) {
        let guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let env = crate::test_env::EnvGuard::set(&[(
            "FUTURE_HOME",
            dir.path().as_os_str().to_os_string(),
        )]);
        (guard, env, dir)
    }

    fn args(pairs: &[(&str, Value)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    fn ctx_with(
        session: MockSession,
        config: BrowserConfig,
        a: Map<String, Value>,
    ) -> SessionContext {
        SessionContext {
            session: Box::new(session),
            config,
            args: a,
        }
    }

    fn structured(result: &LocalToolResult) -> Value {
        result.structured_content.clone().unwrap_or(Value::Null)
    }

    // ── Catalog / dispatch ────────────────────────────────────────────

    #[test]
    fn catalog_and_predicate() {
        let catalog = browser_tool_catalog();
        assert_eq!(catalog.len(), 1);
        let (name, entry) = &catalog[0];
        assert_eq!(*name, "browser");
        assert!(entry.description.contains("browser"));
        assert!(entry.args.iter().any(|(k, _)| *k == "command"));
        assert!(entry.example.contains("open"));
        assert!(is_browser_tool("browser"));
        assert!(!is_browser_tool("web_search"));
    }

    /// Every argument the handlers read is documented, and vice versa.
    ///
    /// The catalog is what `future tools describe browser` prints, so an
    /// argument missing from it cannot be discovered — which is exactly how
    /// `endpoint` (and `port`, `selector`, …) stayed invisible while this tool
    /// supported them. Scanning the source keeps the two in step without a
    /// second hand-maintained list.
    #[test]
    fn the_catalog_documents_every_argument_the_handlers_read() {
        use std::collections::BTreeSet;

        let source = include_str!("browser_tools.rs");
        let mut read: BTreeSet<String> = BTreeSet::new();
        for helper in ["string_arg", "number_arg", "boolean_arg"] {
            for rest in source.split(helper).skip(1) {
                // The call is `<helper>(<args>, "name")`.
                let Some(after) = rest.split_once("args, \"").map(|(_, tail)| tail) else {
                    continue;
                };
                if let Some((name, _)) = after.split_once('"') {
                    read.insert(name.to_string());
                }
            }
        }

        let documented: BTreeSet<String> = browser_tool_catalog()
            .remove(0)
            .1
            .args
            .iter()
            .map(|(key, _)| (*key).to_string())
            .collect();

        let undocumented: Vec<&String> = read.difference(&documented).collect();
        assert!(
            undocumented.is_empty(),
            "these arguments are read but not documented, so `future tools describe browser` hides them: {undocumented:?}"
        );
        let unused: Vec<&String> = documented.difference(&read).collect();
        assert!(
            unused.is_empty(),
            "the catalog documents arguments nothing reads: {unused:?}"
        );
    }

    #[tokio::test]
    async fn dispatch_requires_command_and_rejects_unknown() {
        let (out, _cap) = Output::memory();
        let err = call_browser_tool("browser", &Map::new(), &out)
            .await
            .unwrap_err();
        assert_eq!(err, "browser tool requires \"command\" argument.");

        let err = call_browser_tool("browser", &args(&[("command", json!("bogus"))]), &out)
            .await
            .unwrap_err();
        assert!(err.contains("Unknown browser command: \"bogus\""), "{err}");
        assert!(err.contains("start, status, tabs, open"), "{err}");
    }

    // ── tabs ──────────────────────────────────────────────────────────

    #[tokio::test]
    async fn tabs_list_and_default_action() {
        let (_g, _e, _d) = isolated_home().await;
        let session = MockSession {
            tabs_list: Some(Ok(InternalTabsResult::List {
                tabs: vec![
                    InternalTabInfo {
                        page_id: "a".to_string(),
                        index: 0,
                        title: "TA".to_string(),
                        url: "http://a/".to_string(),
                        active: true,
                        visible: true,
                    },
                    InternalTabInfo {
                        page_id: "b".to_string(),
                        index: 1,
                        title: "TB".to_string(),
                        url: "http://b/".to_string(),
                        active: false,
                        visible: false,
                    },
                ],
            })),
            ..MockSession::default()
        };
        // No "action" arg → defaults to list.
        let mut ctx = ctx_with(session, BrowserConfig::default(), Map::new());
        let result = browser_tabs(&mut ctx).await.unwrap();
        let sc = structured(&result);
        assert_eq!(sc["tabCount"], json!(2));
        assert_eq!(sc["tabs"][0]["title"], json!("TA"));
        assert_eq!(sc["tabs"][0]["active"], json!(true));
        assert_eq!(sc["tabs"][1]["active"], json!(false));
    }

    #[tokio::test]
    async fn tabs_list_unexpected_variant_yields_empty() {
        let (_g, _e, _d) = isolated_home().await;
        // List answered with a non-List variant → empty tabs vec.
        let session = MockSession {
            tabs_list: Some(Ok(InternalTabsResult::Close {
                url: "u".to_string(),
                index: 0,
            })),
            ..MockSession::default()
        };
        let mut ctx = ctx_with(session, BrowserConfig::default(), Map::new());
        let result = browser_tabs(&mut ctx).await.unwrap();
        assert_eq!(structured(&result)["tabCount"], json!(0));
    }

    #[tokio::test]
    async fn tabs_new_select_close_happy_paths() {
        let (_g, _e, _d) = isolated_home().await;
        let mut ctx = ctx_with(
            MockSession {
                tabs_new: Some(Ok(InternalTabsResult::New {
                    page: page_info("p9"),
                    index: 2,
                })),
                ..MockSession::default()
            },
            BrowserConfig::default(),
            args(&[("action", json!("new"))]),
        );
        let result = browser_tabs(&mut ctx).await.unwrap();
        let sc = structured(&result);
        assert_eq!(sc["created"]["index"], json!(2));
        assert_eq!(sc["created"]["url"], json!("http://p9/"));
        // Active page persisted to config.
        let saved = load_browser_config().await.unwrap();
        assert_eq!(saved.active_page_id.as_deref(), Some("p9"));
        assert_eq!(saved.active_url.as_deref(), Some("http://p9/"));

        let mut ctx = ctx_with(
            MockSession {
                tabs_select: Some(Ok(InternalTabsResult::Select {
                    page: page_info("p7"),
                })),
                ..MockSession::default()
            },
            BrowserConfig::default(),
            args(&[("action", json!("select")), ("index", json!(1))]),
        );
        let result = browser_tabs(&mut ctx).await.unwrap();
        let sc = structured(&result);
        assert_eq!(sc["selected"]["index"], json!(1));
        assert_eq!(sc["selected"]["url"], json!("http://p7/"));

        let mut ctx = ctx_with(
            MockSession {
                tabs_close: Some(Ok(InternalTabsResult::Close {
                    url: "http://gone/".to_string(),
                    index: 1,
                })),
                ..MockSession::default()
            },
            BrowserConfig::default(),
            args(&[("action", json!("close")), ("index", json!(1))]),
        );
        let result = browser_tabs(&mut ctx).await.unwrap();
        let sc = structured(&result);
        assert_eq!(sc["closed"]["index"], json!(1));
        assert_eq!(sc["closed"]["url"], json!("http://gone/"));
    }

    #[tokio::test]
    async fn tabs_error_paths() {
        let (_g, _e, _d) = isolated_home().await;
        // Unknown action WITHOUT an index hits the index validation first.
        let mut ctx = ctx_with(
            MockSession::default(),
            BrowserConfig::default(),
            args(&[("action", json!("sideways"))]),
        );
        let err = browser_tabs(&mut ctx).await.unwrap_err();
        assert!(err.contains("requires a valid 0-based index"), "{err}");
        // Unknown action WITH an index reaches the action validation.
        let mut ctx = ctx_with(
            MockSession::default(),
            BrowserConfig::default(),
            args(&[("action", json!("sideways")), ("index", json!(0))]),
        );
        let err = browser_tabs(&mut ctx).await.unwrap_err();
        assert!(
            err.contains("action must be \"list\", \"new\", \"select\", or \"close\""),
            "{err}"
        );

        for port in [0.0, -1.0, 70000.0, 9222.5] {
            assert!(browser_start(&args(&[("port", json!(port))]))
                .await
                .unwrap_err()
                .contains("port must be an integer"));
        }
        let mut fractional = ctx_with(
            MockSession::default(),
            BrowserConfig::default(),
            args(&[("action", json!("select")), ("index", json!(0.5))]),
        );
        assert!(browser_tabs(&mut fractional)
            .await
            .unwrap_err()
            .contains("valid 0-based index"));
        // select/close without index.
        for action in ["select", "close"] {
            let mut ctx = ctx_with(
                MockSession::default(),
                BrowserConfig::default(),
                args(&[("action", json!(action))]),
            );
            let err = browser_tabs(&mut ctx).await.unwrap_err();
            assert!(err.contains("requires a valid 0-based index"), "{err}");
            // Negative index.
            let mut ctx = ctx_with(
                MockSession::default(),
                BrowserConfig::default(),
                args(&[("action", json!(action)), ("index", json!(-1))]),
            );
            let err = browser_tabs(&mut ctx).await.unwrap_err();
            assert!(err.contains("requires a valid 0-based index"), "{err}");
        }

        // Mismatched result variants → "Unexpected tabs result".
        let mut ctx = ctx_with(
            MockSession {
                tabs_new: Some(Ok(InternalTabsResult::List { tabs: vec![] })),
                ..MockSession::default()
            },
            BrowserConfig::default(),
            args(&[("action", json!("new"))]),
        );
        assert_eq!(
            browser_tabs(&mut ctx).await.unwrap_err(),
            "Unexpected tabs result"
        );

        let mut ctx = ctx_with(
            MockSession {
                tabs_select: Some(Ok(InternalTabsResult::List { tabs: vec![] })),
                ..MockSession::default()
            },
            BrowserConfig::default(),
            args(&[("action", json!("select")), ("index", json!(0))]),
        );
        assert_eq!(
            browser_tabs(&mut ctx).await.unwrap_err(),
            "Unexpected tabs result"
        );

        let mut ctx = ctx_with(
            MockSession {
                tabs_close: Some(Ok(InternalTabsResult::List { tabs: vec![] })),
                ..MockSession::default()
            },
            BrowserConfig::default(),
            args(&[("action", json!("close")), ("index", json!(0))]),
        );
        assert_eq!(
            browser_tabs(&mut ctx).await.unwrap_err(),
            "Unexpected tabs result"
        );
    }

    // ── open ──────────────────────────────────────────────────────────

    #[tokio::test]
    async fn open_requires_url_and_saves_active_page() {
        let (_g, _e, _d) = isolated_home().await;
        let mut ctx = ctx_with(MockSession::default(), BrowserConfig::default(), Map::new());
        let err = browser_open(&mut ctx).await.unwrap_err();
        assert_eq!(err, "browser command open requires url.");

        // Seed refs so we can verify open() clears them.
        let mut seeded = BrowserConfig {
            version: 2,
            ..Default::default()
        };
        seeded.refs = Some(args(&[("a1", json!("#x"))]));
        save_browser_config(&seeded).await.unwrap();

        let mut ctx = ctx_with(
            MockSession::default(),
            BrowserConfig::default(),
            args(&[("url", json!("http://dest/"))]),
        );
        let result = browser_open(&mut ctx).await.unwrap();
        let sc = structured(&result);
        assert_eq!(sc["title"], json!("Title p1"));
        assert_eq!(sc["url"], json!("http://p1/"));
        let saved = load_browser_config().await.unwrap();
        assert_eq!(saved.refs.unwrap().len(), 0);
        assert_eq!(saved.active_page_id.as_deref(), Some("p1"));
    }

    // ── snapshot ──────────────────────────────────────────────────────

    #[tokio::test]
    async fn snapshot_formats_lines_refs_and_states() {
        let (_g, _e, _d) = isolated_home().await;
        let session = MockSession {
            snapshot_value: json!({
            "title": "Snap T", "url": "http://snap/",
            "items": [
                {"ref": "b1", "selector": "#go", "role": "button", "name": "Go",
                 "tag": "button", "disabled": true, "checked": null, "href": null},
                {"ref": "c1", "selector": "#chk", "role": "checkbox", "name": "Agree",
                 "tag": "input", "disabled": false, "checked": true, "href": null},
                {"ref": "a1", "selector": "a.docs", "role": "link", "name": "Docs",
                 "tag": "a", "disabled": false, "checked": null, "href": "https://d/"},
                {"ref": "t4", "selector": "p", "role": "text", "name": "hello"},
            ],
            }),
            ..MockSession::default()
        };
        let mut ctx = ctx_with(session, BrowserConfig::default(), Map::new());
        let result = browser_snapshot(&mut ctx).await.unwrap();
        let text = result.text.as_ref().expect("text");
        assert!(
            text.starts_with("Page: Snap T\nURL: http://snap/\n\n"),
            "{text}"
        );
        assert!(text.contains("- button \"Go\" [ref=b1] disabled"), "{text}");
        assert!(
            text.contains("- checkbox \"Agree\" [ref=c1] checked=true"),
            "{text}"
        );
        assert!(
            text.contains("- link \"Docs\" [ref=a1] href=https://d/"),
            "{text}"
        );
        assert!(text.contains("- text \"hello\" [ref=t4]"), "{text}");
        let sc = structured(&result);
        let elements = sc["elements"].as_array().unwrap();
        assert_eq!(elements.len(), 4);
        assert_eq!(elements[1]["checked"], json!(true));
        assert_eq!(elements[2]["href"], json!("https://d/"));
        assert_eq!(elements[3]["tag"], Value::Null);
        // Refs persisted for later click-by-ref.
        let saved = load_browser_config().await.unwrap();
        let refs = saved.refs.unwrap();
        assert_eq!(refs.get("b1").and_then(Value::as_str), Some("#go"));
        assert_eq!(saved.active_url.as_deref(), Some("http://snap/"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn snapshot_empty_href_state_and_evaluate_failure() {
        // href present but EMPTY is skipped in the state line.
        let (_g, _e, _d) = isolated_home().await;
        let session = MockSession {
            snapshot_value: json!({
                "title": "T", "url": "http://x/",
                "items": [{"ref": "a1", "selector": "a", "role": "link",
                           "name": "N", "disabled": false, "href": "", "tag": "a"}],
            }),
            ..Default::default()
        };
        let mut ctx = ctx_with(session, BrowserConfig::default(), args(&[]));
        let result = browser_snapshot(&mut ctx).await.unwrap();
        let text = result.text.unwrap();
        assert!(text.contains("[ref=a1]"), "{text}");
        assert!(!text.contains("href="), "{text}");

        // Evaluate failure propagates.
        let session = MockSession {
            on_eval: Some(Box::new(|_| Err("eval exploded".to_string()))),
            ..Default::default()
        };
        let mut ctx = ctx_with(session, BrowserConfig::default(), args(&[]));
        let err = browser_snapshot(&mut ctx).await.unwrap_err();
        assert_eq!(err, "eval exploded");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn type_and_press_session_failures_propagate() {
        let (_g, _e, _d) = isolated_home().await;
        let config = BrowserConfig::default();

        let session = MockSession {
            type_result: Some(Err("type failed".to_string())),
            ..Default::default()
        };
        let mut ctx = ctx_with(
            session,
            config.clone(),
            args(&[("selector", json!("#in")), ("text", json!("x"))]),
        );
        let err = browser_type(&mut ctx).await.unwrap_err();
        assert_eq!(err, "type failed");

        let session = MockSession {
            press_result: Some(Err("press failed".to_string())),
            ..Default::default()
        };
        let mut ctx = ctx_with(session, config, args(&[("key", json!("Enter"))]));
        let err = browser_press(&mut ctx).await.unwrap_err();
        assert_eq!(err, "press failed");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn snapshot_limit_arg_is_serialized_js_style() {
        let (_g, _e, _d) = isolated_home().await;
        let session = MockSession::default();
        let log = session.eval_log.clone();
        let mut ctx = ctx_with(
            session,
            BrowserConfig::default(),
            args(&[("limit", json!(5))]),
        );
        browser_snapshot(&mut ctx).await.unwrap();
        // The snapshot function ran (limit serialized as an integer).
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    // ── click ─────────────────────────────────────────────────────────

    #[tokio::test]
    async fn click_requires_a_target_and_reports_result() {
        let (_g, _e, _d) = isolated_home().await;
        let mut ctx = ctx_with(MockSession::default(), BrowserConfig::default(), Map::new());
        let err = browser_click(&mut ctx).await.unwrap_err();
        assert_eq!(err, "Expected ref, selector, or target.");

        let mut ctx = ctx_with(
            MockSession::default(),
            BrowserConfig::default(),
            args(&[("selector", json!("#go"))]),
        );
        let result = browser_click(&mut ctx).await.unwrap();
        let sc = structured(&result);
        assert_eq!(sc["clicked"], json!("#go"));
        assert_eq!(sc["selector"], json!("#go"));
        assert_eq!(sc["title"], json!("Title p1"));
        let saved = load_browser_config().await.unwrap();
        assert_eq!(saved.active_page_id.as_deref(), Some("p1"));
    }

    #[tokio::test]
    async fn click_by_ref_uses_saved_refs() {
        let (_g, _e, _d) = isolated_home().await;
        let config = BrowserConfig {
            refs: Some(args(&[("b1", json!("#saved-sel"))])),
            ..Default::default()
        };
        let mut ctx = ctx_with(
            MockSession::default(),
            config,
            args(&[("ref", json!("b1"))]),
        );
        let result = browser_click(&mut ctx).await.unwrap();
        assert_eq!(structured(&result)["selector"], json!("#saved-sel"));
    }

    // ── type ──────────────────────────────────────────────────────────

    #[tokio::test]
    async fn type_requires_text_and_reports_submitted() {
        let (_g, _e, _d) = isolated_home().await;
        let mut ctx = ctx_with(
            MockSession::default(),
            BrowserConfig::default(),
            args(&[("selector", json!("#in"))]),
        );
        let err = browser_type(&mut ctx).await.unwrap_err();
        assert_eq!(err, "browser command type requires text.");

        let mut ctx = ctx_with(
            MockSession::default(),
            BrowserConfig::default(),
            args(&[
                ("selector", json!("#in")),
                ("text", json!("hello")),
                ("submit", json!(true)),
                ("clear", json!(false)),
            ]),
        );
        let result = browser_type(&mut ctx).await.unwrap();
        let sc = structured(&result);
        assert_eq!(sc["typed"], json!("#in"));
        assert_eq!(sc["submitted"], json!(true));
    }

    // ── press ─────────────────────────────────────────────────────────

    #[tokio::test]
    async fn press_requires_key_and_allows_page_level() {
        let (_g, _e, _d) = isolated_home().await;
        let mut ctx = ctx_with(MockSession::default(), BrowserConfig::default(), Map::new());
        let err = browser_press(&mut ctx).await.unwrap_err();
        assert_eq!(err, "browser command press requires key.");

        // No target → page-level press.
        let mut ctx = ctx_with(
            MockSession::default(),
            BrowserConfig::default(),
            args(&[("key", json!("Enter"))]),
        );
        let result = browser_press(&mut ctx).await.unwrap();
        let sc = structured(&result);
        assert_eq!(sc["key"], json!("Enter"));
        assert_eq!(sc["url"], json!("http://p1/"));

        // With a target selector.
        let mut ctx = ctx_with(
            MockSession::default(),
            BrowserConfig::default(),
            args(&[("key", json!("Tab")), ("selector", json!("#f"))]),
        );
        browser_press(&mut ctx).await.unwrap();
    }

    // ── screenshot ────────────────────────────────────────────────────

    #[tokio::test]
    async fn screenshot_writes_file_and_reports_metadata() {
        let (_g, _e, dir) = isolated_home().await;
        let explicit = dir.path().join("shot.png");
        let mut ctx = ctx_with(
            MockSession::default(),
            BrowserConfig::default(),
            args(&[("path", json!(explicit.to_string_lossy()))]),
        );
        let result = browser_screenshot(&mut ctx).await.unwrap();
        let sc = structured(&result);
        assert_eq!(sc["title"], json!("Eval Title"));
        assert_eq!(sc["url"], json!("http://eval/"));
        assert_eq!(sc["filename"], json!("shot.png"));
        assert!(explicit.exists());

        // "output" alias + default path under FUTURE_HOME artifacts.
        let mut ctx = ctx_with(
            MockSession::default(),
            BrowserConfig::default(),
            args(&[("output", json!(explicit.to_string_lossy()))]),
        );
        browser_screenshot(&mut ctx).await.unwrap();
        let mut ctx = ctx_with(MockSession::default(), BrowserConfig::default(), Map::new());
        let result = browser_screenshot(&mut ctx).await.unwrap();
        let path = structured(&result)["path"].as_str().unwrap().to_string();
        assert!(path.contains("artifacts"), "{path}");
    }

    // ── scroll ────────────────────────────────────────────────────────

    #[tokio::test]
    async fn scroll_directions_and_targets() {
        let (_g, _e, _d) = isolated_home().await;
        // Page-level scroll: down/up/left/right.
        for direction in ["down", "up", "left", "right"] {
            let session = MockSession::default();
            let log = session.eval_log.clone();
            let mut ctx = ctx_with(
                session,
                BrowserConfig::default(),
                args(&[("direction", json!(direction))]),
            );
            let result = browser_scroll(&mut ctx).await.unwrap();
            let sc = structured(&result);
            assert_eq!(sc["scrolled"]["direction"], json!(direction));
            assert_eq!(sc["scrolled"]["amount"], json!(300));
            assert_eq!(sc["scrolled"]["target"], json!("page"));
            // The page-scroll function (window.scrollBy) ran.
            let calls = log.lock().unwrap().clone();
            assert_eq!(calls.len(), 1);
            assert!(calls[0].contains("window.scrollBy"), "{:?}", calls[0]);
        }

        // Element scroll with explicit amount.
        let session = MockSession::default();
        let log = session.eval_log.clone();
        let mut ctx = ctx_with(
            session,
            BrowserConfig::default(),
            args(&[
                ("direction", json!("up")),
                ("amount", json!(50)),
                ("selector", json!("#pane")),
            ]),
        );
        let result = browser_scroll(&mut ctx).await.unwrap();
        let sc = structured(&result);
        assert_eq!(sc["scrolled"]["target"], json!("#pane"));
        assert_eq!(sc["scrolled"]["amount"], json!(50));
        let calls = log.lock().unwrap().clone();
        assert!(
            calls[0].contains("document.querySelector"),
            "{:?}",
            calls[0]
        );
    }

    // ── console ───────────────────────────────────────────────────────

    #[tokio::test]
    async fn console_filters_by_level_and_notes_empty() {
        let (_g, _e, _d) = isolated_home().await;
        let session = MockSession {
            console_logs: json!([
                {"level": "log", "text": "hi", "time": "t1"},
                {"level": "error", "text": "boom", "time": "t2"},
                "not-an-object",
            ]),
            ..MockSession::default()
        };
        let mut ctx = ctx_with(session, BrowserConfig::default(), Map::new());
        let result = browser_console(&mut ctx).await.unwrap();
        let sc = structured(&result);
        assert_eq!(sc["logs"].as_array().unwrap().len(), 2);
        assert!(sc.get("note").is_none());

        // Level filter.
        let session = MockSession {
            console_logs: json!([
                {"level": "log", "text": "hi", "time": "t1"},
                {"level": "error", "text": "boom", "time": "t2"},
            ]),
            ..MockSession::default()
        };
        let mut ctx = ctx_with(
            session,
            BrowserConfig::default(),
            args(&[("level", json!("error"))]),
        );
        let result = browser_console(&mut ctx).await.unwrap();
        let logs = structured(&result)["logs"].as_array().unwrap().clone();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0]["text"], json!("boom"));

        // Empty → explanatory note.
        let mut ctx = ctx_with(MockSession::default(), BrowserConfig::default(), Map::new());
        let result = browser_console(&mut ctx).await.unwrap();
        let sc = structured(&result);
        assert_eq!(sc["logs"].as_array().unwrap().len(), 0);
        assert!(sc["note"]
            .as_str()
            .unwrap()
            .contains("No buffered console messages"));

        // Non-array value → empty + note.
        let session = MockSession {
            console_logs: json!("junk"),
            ..MockSession::default()
        };
        let mut ctx = ctx_with(session, BrowserConfig::default(), Map::new());
        let result = browser_console(&mut ctx).await.unwrap();
        assert!(structured(&result).get("note").is_some());
    }

    // ── helpers ───────────────────────────────────────────────────────

    #[test]
    fn arg_helper_edge_shapes() {
        let a = args(&[
            ("empty", json!("")),
            ("s", json!("v")),
            ("n", json!(2.5)),
            ("ns", json!("3")),
            ("b", json!(true)),
            ("bn", json!(1)),
        ]);
        assert_eq!(string_arg(&a, "empty"), None);
        assert_eq!(string_arg(&a, "s"), Some("v".to_string()));
        assert_eq!(string_arg(&a, "missing"), None);
        assert_eq!(number_arg(&a, "n"), Some(2.5));
        assert_eq!(number_arg(&a, "ns"), None);
        assert_eq!(boolean_arg(&a, "b"), Some(true));
        assert_eq!(boolean_arg(&a, "bn"), None);
    }

    #[test]
    fn js_number_serialization() {
        assert_eq!(js_number(300.0), json!(300));
        assert_eq!(js_number(0.5), json!(0.5));
        assert_eq!(js_number(-4.0), json!(-4));
        // Beyond the safe-integer range → float fallback.
        let big = js_number(9_007_199_254_740_993.0);
        assert!(big.is_f64() || big.is_i64() || big.is_u64());
        // Non-finite → from_f64 fails → Null.
        assert_eq!(js_number(f64::NAN), Value::Null);
    }

    #[tokio::test]
    async fn endpoint_for_resolution_order() {
        let (_g, _e, _d) = isolated_home().await;
        // Args win.
        let a = args(&[("endpoint", json!("http://arg/"))]);
        assert_eq!(endpoint_for(&a).await, "http://arg/");
        // Config endpoint next.
        let config = BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Cdp {
                browser_kind: "chromium".to_string(),
                endpoint: "http://cfg/".to_string(),
            },
            ..Default::default()
        };
        save_browser_config(&config).await.unwrap();
        assert_eq!(endpoint_for(&Map::new()).await, "http://cfg/");
    }

    #[tokio::test]
    async fn endpoint_for_default_when_config_absent() {
        let (_g, _e, _d) = isolated_home().await;
        assert_eq!(endpoint_for(&Map::new()).await, DEFAULT_ENDPOINT);
    }

    #[tokio::test]
    async fn wait_for_saved_endpoint_timeout_and_reachable() {
        let (_g, _e, _d) = isolated_home().await;
        // Bound but never answering stands in for "nothing reachable": the
        // probe's connect succeeds and the request times out, so the endpoint
        // is unreachable on every host. (Probing the default 127.0.0.1:9222
        // is not hermetic — a Chrome with DevTools open answers it — and a
        // closed port can take seconds to refuse on Windows.)
        let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead_endpoint = format!("http://127.0.0.1:{}", dead.local_addr().unwrap().port());
        save_browser_config(&BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Cdp {
                browser_kind: "chromium".to_string(),
                endpoint: dead_endpoint.clone(),
            },
            ..Default::default()
        })
        .await
        .unwrap();
        let err = wait_for_saved_endpoint("http://unused/", 50)
            .await
            .unwrap_err();
        assert!(err.contains("not reachable after auto-start"), "{err}");
        assert!(err.contains(&dead_endpoint), "{err}");
        drop(dead);

        // Saved endpoint reachable → returned immediately.
        let base = crate::test_server::spawn_http(vec![crate::test_server::HttpRoute::json(
            "/json/version",
            200,
            "{}",
        )])
        .await;
        save_browser_config(&BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Cdp {
                browser_kind: "chromium".to_string(),
                endpoint: base.clone(),
            },
            ..Default::default()
        })
        .await
        .unwrap();
        let ep = wait_for_saved_endpoint("http://unused/", 2_000)
            .await
            .unwrap();
        assert_eq!(ep, base);
    }

    #[test]
    fn started_endpoint_or_fallback_for_empty_config_endpoint() {
        // Validated configs always carry an endpoint, but a hand-built one
        // can be empty → the fallback kicks in.
        let config = BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Cdp {
                browser_kind: "chromium".to_string(),
                endpoint: String::new(),
            },
            ..Default::default()
        };
        assert_eq!(started_endpoint_or(&config, "http://fb/"), "http://fb/");
        let config = BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Cdp {
                browser_kind: "chromium".to_string(),
                endpoint: "http://real/".to_string(),
            },
            ..Default::default()
        };
        assert_eq!(started_endpoint_or(&config, "http://fb/"), "http://real/");
    }

    #[tokio::test]
    async fn ensure_browser_rejects_unreachable_explicit_endpoint() {
        let (_g, _e, _d) = isolated_home().await;
        let a = args(&[("endpoint", json!("http://127.0.0.1:1"))]);
        let err = ensure_browser(&a).await.unwrap_err();
        assert!(
            err.contains("Local browser endpoint is not reachable"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn resolve_target_optional_falls_back_on_bad_ref() {
        let config = BrowserConfig::default();
        // A ref-shaped input with no saved refs → None (not an error).
        let a = args(&[("ref", json!("a1"))]);
        assert!(resolve_target_from_args_optional(&a, &config)
            .unwrap()
            .is_none());
        // Direct selector resolves.
        let a = args(&[("selector", json!("#x"))]);
        let t = resolve_target_from_args_optional(&a, &config)
            .unwrap()
            .unwrap();
        assert_eq!(t.selector, "#x");
        // Nothing at all → None.
        assert!(resolve_target_from_args_optional(&Map::new(), &config)
            .unwrap()
            .is_none());
    }

    // ── status ────────────────────────────────────────────────────────

    #[tokio::test]
    async fn status_reachable_http_error_and_unreachable() {
        let (_g, _e, _d) = isolated_home().await;
        // Reachable with a version payload.
        let base = crate::test_server::spawn_http(vec![crate::test_server::HttpRoute::json(
            "/json/version",
            200,
            r#"{"Browser":"Chrome/126"}"#,
        )])
        .await;
        let a = args(&[("endpoint", json!(base))]);
        let result = browser_status(&a).await.unwrap();
        let sc = structured(&result);
        assert_eq!(sc["reachable"], json!(true));
        assert_eq!(sc["version"]["Browser"], json!("Chrome/126"));
        assert_eq!(sc["endpoint"], json!(base));

        // HTTP error status.
        let base = crate::test_server::spawn_http(vec![crate::test_server::HttpRoute::json(
            "/json/version",
            500,
            "{}",
        )])
        .await;
        let a = args(&[("endpoint", json!(base))]);
        let result = browser_status(&a).await.unwrap();
        let sc = structured(&result);
        assert_eq!(sc["reachable"], json!(false));
        assert_eq!(sc["status"], json!(500));

        // Connection refused.
        let a = args(&[("endpoint", json!("http://127.0.0.1:1"))]);
        let result = browser_status(&a).await.unwrap();
        let sc = structured(&result);
        assert_eq!(sc["reachable"], json!(false));
        assert_eq!(
            sc["error"],
            json!("Local browser endpoint is not reachable.")
        );
    }

    /// The chosen order survives into the stored config.
    ///
    /// Without this, every CLI run re-derives the order from CDP discovery, and
    /// `tabs select --index N` can address a tab other than the one a listing
    /// just named — the reason the workaround for "wrong tab" was unreliable
    /// too.
    #[tokio::test(flavor = "multi_thread")]
    async fn listing_tabs_stores_the_order_for_the_next_command() {
        let (_g, _e, _d) = isolated_home().await;
        let mock = crate::test_cdp::MockCdp::start_with(
            vec![
                crate::test_cdp::target("T-1", "http://one/", "One"),
                crate::test_cdp::target("T-2", "http://two/", "Two"),
            ],
            "Chrome/126",
        )
        .await;
        save_cdp_config(&mock.http_url, "chromium").await;

        let (out, _cap) = Output::memory();
        call_browser_tool(
            "browser",
            &args(&[("command", json!("tabs")), ("action", json!("list"))]),
            &out,
        )
        .await
        .unwrap();

        let stored = load_browser_config().await.unwrap();
        assert_eq!(
            stored.tab_order.as_deref(),
            Some(["T-1".to_string(), "T-2".to_string()].as_slice()),
            "the listing's order is persisted for the next invocation"
        );
    }

    #[tokio::test]
    async fn saving_an_empty_order_leaves_the_stored_one_alone() {
        let (_g, _e, _d) = isolated_home().await;
        save_tab_order(&["T-9".to_string()]).await.unwrap();
        // The default trait impl returns empty for a session with no order to
        // keep — that must not erase what is stored.
        save_tab_order(&[]).await.unwrap();
        let stored = load_browser_config().await.unwrap();
        assert_eq!(
            stored.tab_order.as_deref(),
            Some(["T-9".to_string()].as_slice())
        );
    }

    // ── is_permission_error ───────────────────────────────────────────

    /// Two failures that look alike are told apart: nothing listening means
    /// start the browser, while a silent socket means bring it to the
    /// foreground.
    ///
    /// Collapsing them into one "not reachable" sent a reader looking for a
    /// browser that was already running.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_socket_with_nothing_listening_says_to_start_the_browser() {
        let spec = SocketSpec::Path("/tmp/future-no-listener-here.sock".to_string());
        let reason =
            unreachable_socket_reason("unix:/tmp/future-no-listener-here.sock", &spec).await;
        assert!(reason.contains("nothing is listening"), "{reason}");
        assert!(reason.contains("Start the browser"), "{reason}");
        assert!(
            !reason.contains("foreground"),
            "a missing browser is not a foregrounding problem: {reason}"
        );
    }

    /// A socket that accepts and then says nothing is the opposite diagnosis.
    ///
    /// What the mock stands in for is the *reachability* connection: it accepts
    /// one and holds it open, unanswered, until the test releases it, which is
    /// what makes the `/json/version` probe that follows time out. The release
    /// (not an `abort()`) ends the task, so the mock's own body runs to its last
    /// line and the recorded request says which call was the one left hanging.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_socket_that_never_answers_points_at_the_foreground() {
        use tokio::io::AsyncReadExt as _;

        let path = std::env::temp_dir().join(format!("future-silent-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).expect("bind");
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = std::sync::Arc::clone(&requests);
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        // Accept and hold: connected, never answered.
        let held = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut buf = [0u8; 2048];
            let read = stream.read(&mut buf).await.unwrap_or(0);
            recorded
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&buf[..read]).into_owned());
            let _ = released.await;
            drop(stream);
        });

        let spec = SocketSpec::Path(path.display().to_string());
        let reason = unreachable_socket_reason(&format!("unix:{}", path.display()), &spec).await;
        assert!(reason.contains("nothing answered"), "{reason}");
        assert!(reason.contains("foreground"), "{reason}");
        assert!(
            !reason.contains("nothing is listening"),
            "something *is* listening: {reason}"
        );

        release.send(()).expect("the holder is still listening");
        held.await.expect("the holder must run to its own end");
        let seen = requests.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "exactly one connection was held: {seen:?}");
        assert!(
            seen[0].is_empty(),
            "the held connection is the bare reachability probe, which sends no request: {seen:?}"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// `status` reports that reason rather than a bare "not reachable".
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn status_over_a_dead_socket_explains_why() {
        let (_g, _e, _d) = isolated_home().await;
        let a = args(&[("endpoint", json!("unix:/tmp/future-status-dead.sock"))]);
        let sc = structured(&browser_status(&a).await.unwrap());
        assert_eq!(sc["reachable"], json!(false));
        let error = sc["error"].as_str().unwrap_or_default();
        assert!(error.contains("nothing is listening"), "{error}");
    }

    // ── is_permission_error ───────────────────────────────────────────

    #[test]
    fn permission_error_marker_match() {
        assert!(is_permission_error("Safari remote automation is disabled."));
        assert!(!is_permission_error("something else"));
    }

    // ── with_session integration (mock CDP) ───────────────────────────

    /// Save a v2 CDP config pointing at the mock browser.
    async fn save_cdp_config(endpoint: &str, browser_kind: &str) {
        save_browser_config(&BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Cdp {
                browser_kind: browser_kind.to_string(),
                endpoint: endpoint.to_string(),
            },
            ..Default::default()
        })
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn with_session_full_cdp_roundtrip_and_kind_refinement() {
        let (_g, _e, _d) = isolated_home().await;
        let mock = crate::test_cdp::MockCdp::start().await;
        save_cdp_config(&mock.http_url, "chromium").await;

        let (out, _cap) = Output::memory();
        let result = call_browser_tool(
            "browser",
            &args(&[("command", json!("tabs")), ("action", json!("list"))]),
            &out,
        )
        .await
        .unwrap();
        let sc = structured(&result);
        // The mock browser has one initial page target.
        assert_eq!(sc["tabCount"], json!(1));
        // browserKind "chromium" was refined to "chrome" and persisted.
        let saved = load_browser_config().await.unwrap();
        assert_eq!(saved.connection.browser_kind(), "chrome");
    }

    /// The refinement update is skipped when the saved config is no longer
    /// the generic "chromium" CDP form (the `refinable` filter's false
    /// path): a webdriver config on disk must be left untouched.
    #[tokio::test(flavor = "multi_thread")]
    async fn create_session_refinement_skips_non_chromium_saved_config() {
        let (_g, _e, _d) = isolated_home().await;
        let mock = crate::test_cdp::MockCdp::start().await;
        save_browser_config(&BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Webdriver {
                browser_kind: "safari".to_string(),
                endpoint: "http://127.0.0.1:1".to_string(),
                session_id: "s1".to_string(),
                driver_pid: None,
            },
            ..Default::default()
        })
        .await
        .unwrap();
        let config = BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Cdp {
                browser_kind: "chromium".to_string(),
                endpoint: mock.http_url.clone(),
            },
            ..Default::default()
        };
        let session = create_session(&config, &mock.http_url).await.unwrap();
        drop(session);
        // The saved webdriver config was NOT overwritten by the refinement.
        let saved = load_browser_config().await.unwrap();
        assert_eq!(saved.connection.protocol(), "webdriver");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn with_session_webdriver_config_creates_safari_session() {
        let (_g, _e, _d) = isolated_home().await;
        // WebDriver config + a mock that answers /json/version (for
        // endpoint_reachable) and the webdriver calls (for tabs list).
        let base = crate::test_server::spawn_http(vec![
            crate::test_server::HttpRoute::json("/json/version", 200, "{}"),
            crate::test_server::HttpRoute::json(
                "/session/s1/window/handles",
                200,
                r#"{"value":["h1"]}"#,
            ),
            crate::test_server::HttpRoute::json("/session/s1/window", 200, r#"{"value":"h1"}"#),
            crate::test_server::HttpRoute::json("/session/s1/title", 200, r#"{"value":"T"}"#),
            crate::test_server::HttpRoute::json("/session/s1/url", 200, r#"{"value":"u"}"#),
        ])
        .await;
        save_browser_config(&BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Webdriver {
                browser_kind: "safari".to_string(),
                endpoint: base,
                session_id: "s1".to_string(),
                driver_pid: None,
            },
            ..Default::default()
        })
        .await
        .unwrap();

        let (out, _cap) = Output::memory();
        let result = call_browser_tool("browser", &args(&[("command", json!("tabs"))]), &out)
            .await
            .unwrap();
        assert_eq!(structured(&result)["tabCount"], json!(1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn with_session_explicit_endpoint_error_surfaces() {
        let (_g, _e, _d) = isolated_home().await;
        // Explicit endpoint arg + unreachable → ensure_browser error
        // propagates without any auto-start attempt.
        let (out, _cap) = Output::memory();
        let err = call_browser_tool(
            "browser",
            &args(&[
                ("command", json!("tabs")),
                ("endpoint", json!("http://127.0.0.1:1")),
            ]),
            &out,
        )
        .await
        .unwrap_err();
        assert!(err.contains("not reachable"), "{err}");
    }

    // ── browser_start ─────────────────────────────────────────────────

    /// Serve `GET /json/version` on a FIXED port with a hand-rolled HTTP
    /// responder (spawn_http binds its own listener, not a caller-chosen
    /// port), until the test stops
    /// it, recording the request line of every connection it answered.
    ///
    /// Two things are deliberate. It records the request line of every connection
    /// it answers, so a caller asserts the calls that were actually made — and
    /// how many — instead of passing a connection count the code may not honour;
    /// and the test stops it with a signal rather than `abort()`ing it, because a
    /// task killed mid-accept leaves its own closing lines without a coverage
    /// counter (`docs/testing/module-cli.md` §4b). [`stop`] awaits the task, so
    /// the mock also has to run to its own end.
    ///
    /// [`stop`]: JsonVersionMock::stop
    async fn serve_json_version(port: i64, ws_url: &str) -> JsonVersionMock {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port as u16))
            .await
            .expect("bind fixed port");
        let body = std::sync::Arc::new(format!(
            r#"{{"Browser":"Chrome/126.0.0.0","webSocketDebuggerUrl":"{ws_url}"}}"#
        ));
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = std::sync::Arc::clone(&requests);
        let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut served = Vec::new();
            loop {
                tokio::select! {
                    _ = &mut stopped => break,
                    accepted = listener.accept() => {
                        // Invariant: accept on a listener this task owns (bound
                        // microseconds above) only fails on OS-level resource
                        // exhaustion — the same invariant `test_server.rs`'s mock
                        // accept documents.
                        let (mut socket, _) = accepted.expect("mock listener accept");
                        let recorded = std::sync::Arc::clone(&recorded);
                        let body = std::sync::Arc::clone(&body);
                        served.push(tokio::spawn(async move {
                            let mut buf = [0u8; 2048];
                            let read = socket.read(&mut buf).await.unwrap_or(0);
                            let request = String::from_utf8_lossy(&buf[..read]).into_owned();
                            recorded.lock().unwrap().push(request);
                            let response = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = socket.write_all(response.as_bytes()).await;
                            let _ = socket.shutdown().await;
                        }));
                    }
                }
            }
            for connection in served {
                connection.await.expect("the connection's answer completed");
            }
        });
        JsonVersionMock {
            requests,
            stop: Some(stop),
            task,
        }
    }

    /// Handle for [`serve_json_version`]: stop the mock and read back what it
    /// answered.
    struct JsonVersionMock {
        requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        stop: Option<tokio::sync::oneshot::Sender<()>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl JsonVersionMock {
        /// Stop accepting, wait for the task, and report what it answered.
        async fn stop(mut self) -> Vec<String> {
            self.stop
                .take()
                .expect("stop once")
                .send(())
                .expect("the mock is still accepting");
            tokio::time::timeout(std::time::Duration::from_secs(10), self.task)
                .await
                .expect("the in-flight answer completed")
                .expect("the mock must run to its own end");
            let answered = self.requests.lock().unwrap().clone();
            answered
        }
    }

    /// Find a currently-free port.
    fn free_port() -> i64 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port() as i64;
        drop(listener);
        port
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn start_already_running_notes_and_config_update() {
        let (_g, _e, _d) = isolated_home().await;
        let port = free_port();
        // Two browser_start calls × two probes each.
        let server = serve_json_version(port, "ws://127.0.0.1:1/ws").await;
        let endpoint = format!("http://127.0.0.1:{port}");

        // First call: existing endpoint (default 9222) differs → update note.
        let result = browser_start(&args(&[("port", json!(port))]))
            .await
            .unwrap();
        let sc = structured(&result);
        assert_eq!(sc["status"], json!("already_running"));
        assert_eq!(sc["endpoint"], json!(endpoint));
        assert!(sc["note"].as_str().unwrap().contains("was updated"), "{sc}");

        // Second call: config now points at the same endpoint → plain note.
        let result = browser_start(&args(&[("port", json!(port))]))
            .await
            .unwrap();
        let sc = structured(&result);
        assert_eq!(
            sc["note"],
            json!("Browser is already running at this endpoint.")
        );
        let asked = server.stop().await;
        assert_eq!(asked.len(), 4, "two probes per call: {asked:?}");
        assert!(
            asked
                .iter()
                .all(|r| r.starts_with("GET /json/version HTTP/1.1")),
            "an already-running check asks for the version, not for the page list: {asked:?}"
        );
    }

    /// A listener on a socket path that answers `/json/version` with `body`
    /// until the test stops it, recording the request line of every connection
    /// it answered.
    ///
    /// Two things are deliberate. It records the request line of every connection
    /// it answers, so the callers can assert that every probe asked for
    /// `/json/version` rather than assuming it; and the test stops it with a
    /// signal rather than `abort()`ing it, because a task killed mid-accept
    /// leaves its own closing lines without a coverage counter
    /// (`docs/testing/module-cli.md` §4b); waiting for the task in [`stop`] is
    /// also the assertion that the mock finished the calls it was there for.
    ///
    /// [`stop`]: UnixJsonVersionMock::stop
    #[cfg(unix)]
    struct UnixJsonVersionMock {
        requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        stop: Option<tokio::sync::oneshot::Sender<()>>,
        task: tokio::task::JoinHandle<()>,
    }

    #[cfg(unix)]
    impl UnixJsonVersionMock {
        async fn start(path: std::path::PathBuf, body: String) -> Self {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};

            let listener = tokio::net::UnixListener::bind(&path).expect("bind socket");
            let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let recorded = std::sync::Arc::clone(&requests);
            let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
            let task = tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = &mut stopped => break,
                        accepted = listener.accept() => {
                            // Invariant: accept on a listener this task owns (bound
                            // microseconds above) only fails on OS-level resource
                            // exhaustion — the same invariant `test_server.rs`'s
                            // mock accept documents.
                            let (mut socket, _) = accepted.expect("mock listener accept");
                            let mut buf = [0u8; 2048];
                            let read = socket.read(&mut buf).await.unwrap_or(0);
                            let request = String::from_utf8_lossy(&buf[..read]).into_owned();
                            recorded.lock().unwrap().push(request.clone());
                            let response = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = socket.write_all(response.as_bytes()).await;
                            let _ = socket.shutdown().await;
                        }
                    }
                }
            });
            UnixJsonVersionMock {
                requests,
                stop: Some(stop),
                task,
            }
        }

        /// Stop accepting, wait for the task, and report what it answered.
        async fn stop(mut self) -> Vec<String> {
            self.stop
                .take()
                .expect("stop once")
                .send(())
                .expect("the mock is still accepting");
            self.task.await.expect("the mock must run to its own end");
            let answered = self.requests.lock().unwrap().clone();
            answered
        }
    }

    // ── socket endpoints (attach-only) ────────────────────────────────

    /// A socket path unique to this test run (the process id and the clock keep
    /// two tests in the same process from colliding).
    #[cfg(unix)]
    fn socket_path(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        std::env::temp_dir().join(format!("future-{tag}-{}-{nanos}.sock", std::process::id()))
    }

    /// `start` over a socket endpoint is an attach, never a launch: it records
    /// the endpoint for later commands and says which of the two things
    /// happened — nothing changed, or an endpoint was replaced.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn start_over_a_socket_endpoint_attaches_and_records_it() {
        let (_g, _e, _d) = isolated_home().await;
        let path = socket_path("start-socket");
        let endpoint = format!("unix:{}", path.display());
        let server = UnixJsonVersionMock::start(
            path.clone(),
            r#"{"Browser":"Chrome/126.0.0.0","webSocketDebuggerUrl":"ws://unix:/ws"}"#.to_string(),
        )
        .await;

        // The first call replaces whatever endpoint was in effect (the default
        // here), and says so — a caller pointing at a stale browser has to learn
        // it was replaced.
        let result = browser_start(&args(&[("endpoint", json!(endpoint))]))
            .await
            .expect("a reachable socket is an attach, not a launch");
        let sc = structured(&result);
        assert_eq!(sc["status"], json!("already_running"), "{sc}");
        assert_eq!(sc["endpoint"], json!(endpoint));
        assert!(sc["socket"].is_string(), "{sc}");
        let note = sc["note"].as_str().unwrap_or_default();
        assert!(
            note.starts_with("Browser endpoint was updated (was "),
            "{sc}"
        );
        assert!(
            note.ends_with("). Subsequent commands will use this browser."),
            "{sc}"
        );
        assert_eq!(
            load_browser_config()
                .await
                .expect("config")
                .connection
                .endpoint(),
            endpoint
        );

        // Same endpoint again: nothing changed, and the note says so rather than
        // implying a switch.
        let result = browser_start(&args(&[("endpoint", json!(endpoint))]))
            .await
            .expect("attach");
        let sc = structured(&result);
        assert_eq!(
            sc["note"],
            json!("Browser is already running at this endpoint."),
            "{sc}"
        );
        let answered = server.stop().await;
        assert!(
            !answered.is_empty()
                && answered
                    .iter()
                    .all(|r| r.starts_with("GET /json/version HTTP/1.1")),
            "every probe asked for /json/version: {answered:?}"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// `status` over a reachable socket endpoint reports the endpoint as
    /// reachable with the version the browser announced — the same fields the
    /// TCP path reports, from the other transport.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn status_over_a_live_socket_reports_the_reachable_version() {
        let (_g, _e, _d) = isolated_home().await;
        let path = socket_path("status-socket");
        let endpoint = format!("unix:{}", path.display());
        let server = UnixJsonVersionMock::start(
            path.clone(),
            r#"{"Browser":"Chrome/126.0.0.0","webSocketDebuggerUrl":"ws://unix:/ws"}"#.to_string(),
        )
        .await;

        let result = browser_status(&args(&[("endpoint", json!(endpoint))]))
            .await
            .expect("status over a live socket");
        let sc = structured(&result);
        assert_eq!(sc["reachable"], json!(true), "{sc}");
        assert_eq!(sc["endpoint"], json!(endpoint));
        // The projection carries the `/json/version` payload as the browser
        // sent it, which is where a reader gets the identity from.
        assert_eq!(sc["version"]["Browser"], json!("Chrome/126.0.0.0"), "{sc}");

        let answered = server.stop().await;
        assert_eq!(answered.len(), 1, "one status probe: {answered:?}");
        assert!(
            answered[0].starts_with("GET /json/version HTTP/1.1"),
            "the probe asks for /json/version, not for the page list: {answered:?}"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// A socket endpoint has nothing this tool could launch, so an unreachable
    /// one is a refusal that says where the browser actually belongs — not a
    /// launch attempt against a socket path.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn start_over_a_dead_socket_refuses_to_invent_a_launch() {
        let (_g, _e, _d) = isolated_home().await;
        let endpoint = format!("unix:{}", socket_path("start-dead").display());
        let error = browser_start(&args(&[("endpoint", json!(endpoint))]))
            .await
            .unwrap_err();
        assert!(
            error.contains("browser start: nothing is listening"),
            "{error}"
        );
        assert!(
            error.contains("not something this tool can launch for you"),
            "{error}"
        );
    }

    /// With neither `--endpoint` nor `--port` the endpoint comes from the saved
    /// config — that is what makes a plain `browser start` resume the browser
    /// the previous command was talking to instead of falling back to TCP.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn start_without_endpoint_or_port_uses_the_configured_endpoint() {
        let (_g, _e, _d) = isolated_home().await;
        save_cdp_config("unix:/tmp/future-config-dead.sock", "chromium").await;
        let error = browser_start(&Map::new()).await.unwrap_err();
        assert!(
            error.contains("nothing is listening on unix:/tmp/future-config-dead.sock"),
            "the saved socket is the endpoint, not a TCP port: {error}"
        );
    }

    /// Accepts, answers with something that is not HTTP, and closes: that is a
    /// third diagnosis — something *is* there and the probe failed.
    ///
    /// The two connections are the two calls the diagnosis makes, in order:
    /// the bare `spec.connect()` reachability probe (no request on it), then the
    /// `/json/version` probe that is handed the non-HTTP answer. Each connection
    /// takes its slot in the recording when it is **accepted** — the bytes of a
    /// connection only exist once its `read` returns, and read-completion order
    /// is not accept order (the bare probe's read returns 0 only when the peer
    /// closes, which can be after the other connection's read), so a
    /// completion-ordered list would not say which was which. The count-bounded
    /// loop ends on its own — awaited, not aborted — so the mock has no
    /// unexecuted tail, and every slot is filled before it is read.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_socket_answering_garbage_reports_a_failed_probe() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let path = socket_path("garbage");
        let listener = tokio::net::UnixListener::bind(&path).expect("bind socket");
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = std::sync::Arc::clone(&requests);
        let server = tokio::spawn(async move {
            let mut answered = Vec::new();
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().await.expect("mock listener accept");
                let slot = {
                    let mut seen = recorded.lock().unwrap();
                    seen.push(String::new());
                    seen.len() - 1
                };
                let recorded = std::sync::Arc::clone(&recorded);
                answered.push(tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let read = socket.read(&mut buf).await.unwrap_or(0);
                    recorded.lock().unwrap()[slot] =
                        String::from_utf8_lossy(&buf[..read]).into_owned();
                    let _ = socket.write_all(b"this is not http\r\n\r\n").await;
                    let _ = socket.shutdown().await;
                }));
            }
            for connection in answered {
                connection.await.expect("the connection's answer completed");
            }
        });
        let spec = SocketSpec::Path(path.display().to_string());
        let reason = unreachable_socket_reason(&format!("unix:{}", path.display()), &spec).await;
        assert!(reason.contains("the probe failed"), "{reason}");
        assert!(
            !reason.contains("nothing is listening"),
            "the connect succeeded: {reason}"
        );
        tokio::time::timeout(std::time::Duration::from_secs(10), server)
            .await
            .expect("both probes reached the mock")
            .expect("the mock must run to its own end");
        let seen = requests.lock().unwrap().clone();
        assert_eq!(seen.len(), 2, "two probes, in order: {seen:?}");
        assert!(
            seen[0].is_empty(),
            "the first is the bare reachability probe: {seen:?}"
        );
        assert!(
            seen[1].starts_with("GET /json/version HTTP/1.1"),
            "the second is the probe whose answer was not HTTP: {seen:?}"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// The last diagnosis: the socket answers the 2 s probe but not the 1 s one,
    /// which means the probe timed out a moment too early. The fix is to retry —
    /// neither a dead browser nor a frozen one.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_socket_that_answers_only_the_slower_probe_points_at_a_retry() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let path = socket_path("slow");
        let listener = tokio::net::UnixListener::bind(&path).expect("bind socket");
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = std::sync::Arc::clone(&requests);
        // The two connections are the two calls the diagnosis makes: the bare
        // `spec.connect()` reachability probe (no request), then the
        // `/json/version` probe that is answered after the delay below. Each
        // connection takes its slot in the recording when it is **accepted**:
        // the pair's bytes exist when their reads return, and read-completion
        // order is not accept order (the bare probe's read returns 0 only when
        // the peer closes), so the accepted slot is what says which probe was
        // which. Each connection is its own task — the diagnostic probe arrives
        // while the first is still sleeping, which is the whole point — and the
        // accept loop joins them before it returns, so every connection's own
        // lines execute too.
        let server = tokio::spawn(async move {
            let mut answered = Vec::new();
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().await.expect("mock listener accept");
                let slot = {
                    let mut seen = recorded.lock().unwrap();
                    seen.push(String::new());
                    seen.len() - 1
                };
                let seen = std::sync::Arc::clone(&recorded);
                answered.push(tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let read = socket.read(&mut buf).await.unwrap_or(0);
                    seen.lock().unwrap()[slot] = String::from_utf8_lossy(&buf[..read]).into_owned();
                    // Slower than `endpoint_reachable`'s 1 s probe, faster than
                    // the 2 s diagnostic probe below it.
                    tokio::time::sleep(std::time::Duration::from_millis(1_300)).await;
                    let body = br#"{"webSocketDebuggerUrl":"ws://unix:/ws"}"#;
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(body).await;
                    let _ = socket.shutdown().await;
                }));
            }
            for connection in answered {
                connection.await.expect("the connection's answer completed");
            }
        });
        let spec = SocketSpec::Path(path.display().to_string());
        let reason = unreachable_socket_reason(&format!("unix:{}", path.display()), &spec).await;
        assert!(
            reason.contains("answered a fresh probe but not the one that failed"),
            "{reason}"
        );
        assert!(reason.contains("retry the command"), "{reason}");
        tokio::time::timeout(std::time::Duration::from_secs(10), server)
            .await
            .expect("both probes reached the mock")
            .expect("the mock must run to its own end");
        let seen = requests.lock().unwrap().clone();
        assert_eq!(seen.len(), 2, "two probes, in order: {seen:?}");
        assert!(
            seen[0].is_empty(),
            "the first is the bare reachability probe: {seen:?}"
        );
        assert!(
            seen[1].starts_with("GET /json/version HTTP/1.1"),
            "the answer that arrives late is for /json/version: {seen:?}"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn start_without_any_browser_binary_errors() {
        let (_g, _e, _d) = isolated_home().await;
        // Force the no-launcher outcome (this dev machine has a real Chrome,
        // so platform discovery would otherwise always succeed).
        *BROWSER_LAUNCHER_OVERRIDE.lock().unwrap() = Some(None);
        let port = free_port();
        let err = browser_start(&args(&[("port", json!(port))]))
            .await
            .unwrap_err();
        *BROWSER_LAUNCHER_OVERRIDE.lock().unwrap() = None;
        assert!(err.contains("Could not find Chrome or Edge"), "{err}");
    }

    /// `launcher_for` is the discovery boundary the `executablePath` argument
    /// goes through: an explicit path is taken as-is (launching it is the
    /// caller's risk), no path means platform discovery, and the test override
    /// short-circuits both so no test has to depend on a browser being
    /// installed on the host.
    #[tokio::test]
    async fn launcher_for_resolves_an_explicit_path_then_the_host_then_the_override() {
        let _guard = crate::test_env::lock_env().await;
        *BROWSER_LAUNCHER_OVERRIDE.lock().unwrap() = None;

        // An explicit path is used verbatim, with the kind inferred from it. The
        // `infer_kind` order is edge → chrome → chromium, so a path that
        // contains both (`/opt/chromium/chrome`) is reported as `chrome`.
        let (command, kind) = launcher_for(Some("/opt/chromium/chrome"))
            .expect("an explicit path is always a launcher");
        assert_eq!(command, "/opt/chromium/chrome");
        assert_eq!(kind, "chrome");
        let (_, kind) = launcher_for(Some("/usr/bin/chromium-browser")).expect("explicit chromium");
        assert_eq!(kind, "chromium");
        let (_, kind) = launcher_for(Some("C:\\tools\\msedge.exe")).expect("explicit edge");
        assert_eq!(kind, "edge");

        // The override wins over both discovery and the explicit path — which
        // is what lets the tests below pin a launcher without a browser.
        *BROWSER_LAUNCHER_OVERRIDE.lock().unwrap() =
            Some(Some(("pinned-browser".to_string(), "chrome".to_string())));
        assert_eq!(
            launcher_for(Some("/opt/chromium/chrome")),
            Some(("pinned-browser".to_string(), "chrome".to_string()))
        );
        // …and an override that says "no launcher" is honoured too.
        *BROWSER_LAUNCHER_OVERRIDE.lock().unwrap() = Some(None);
        assert_eq!(launcher_for(Some("/opt/chromium/chrome")), None);
        *BROWSER_LAUNCHER_OVERRIDE.lock().unwrap() = None;
    }

    /// `browser= safari` is a dispatch, not a launcher lookup: it hands the
    /// whole call to the Safari manager, which answers for this platform.
    #[tokio::test]
    async fn start_with_browser_safari_dispatches_to_the_safari_manager() {
        let (_g, _e, _d) = isolated_home().await;
        // The dispatch is the claim; how long the manager's own readiness poll
        // runs is not. The window arm of that poll keeps its own tests
        // (`safari_manager::start_launch_never_ready_times_out`,
        // `…_when_the_test_closes_its_window`), so this one closes the Safari
        // manager's window up front instead of spending it here.
        let _window = crate::browser::safari::safari_manager::ReadinessWindowGuard::closed();
        let err = browser_start(&args(&[
            ("browser", json!("safari")),
            ("port", json!(free_port())),
        ]))
        .await
        .map(|_| ())
        .unwrap_err();
        // Off macOS the manager refuses before any probe; on macOS it probes a
        // real safaridriver. Either way the *dispatch* is what is asserted, so
        // the platform-specific text is not pinned.
        assert!(!err.is_empty(), "the safari path reported nothing");
    }

    /// The profile directory is derived from `profileDir` / the port, created
    /// before the browser starts, and a directory that cannot be created is
    /// reported rather than launched past.
    ///
    /// Two placements, because the two `create_dir_all` calls guard different
    /// things: an explicit `profileDir` under a regular file fails the profile
    /// creation (leaving `browser_dir` untouched), and a writable profile with
    /// `FUTURE_HOME` pointing at a regular file fails the *browser* directory
    /// creation instead. Neither reaches the launcher, so no browser is
    /// started — neither test needs a Chrome on the host.
    #[tokio::test]
    async fn a_profile_directory_that_cannot_be_created_is_reported() {
        // One env lock for the whole test: `EnvGuard` restores the *value it
        // saved*, so releasing the lock while a guard is still alive would let
        // another test's guard write this one's directory back over its own.
        let (guard, env, dir) = isolated_home().await;
        // The launcher override is irrelevant here (the failure precedes it),
        // but pinning it keeps a host browser out of the picture entirely.
        *BROWSER_LAUNCHER_OVERRIDE.lock().unwrap() =
            Some(Some(("pinned-browser".to_string(), "chrome".to_string())));

        // 1. profileDir under a regular file → the profile creation fails.
        let blocker = dir.path().join("blocker");
        tokio::fs::write(&blocker, "x")
            .await
            .expect("write blocker");
        let err = browser_start(&args(&[
            ("port", json!(free_port())),
            (
                "profileDir",
                json!(blocker.join("profile").to_string_lossy()),
            ),
        ]))
        .await
        .map(|_| ())
        .unwrap_err();
        assert!(!err.is_empty(), "the profile failure is reported");

        // 2. A writable explicit profileDir, but a HOME that is a regular file
        //    → the *browser* directory creation fails.
        drop(env);
        let dir2 = tempfile::tempdir().expect("tempdir");
        let home_file = dir2.path().join("home-file");
        tokio::fs::write(&home_file, "x").await.expect("write home");
        let profile = dir2.path().join("profile");
        let _env = crate::test_env::EnvGuard::set(&[(
            "FUTURE_HOME",
            home_file.as_os_str().to_os_string(),
        )]);
        let err = browser_start(&args(&[
            ("port", json!(free_port())),
            ("profileDir", json!(profile.to_string_lossy())),
        ]))
        .await
        .map(|_| ())
        .unwrap_err();
        assert!(!err.is_empty(), "the browser-dir failure is reported");
        assert!(profile.is_dir(), "the explicit profile was created first");

        *BROWSER_LAUNCHER_OVERRIDE.lock().unwrap() = None;
        drop(guard);
    }

    /// A launcher that cannot be started is an error, and the read-only
    /// launcher discovery has already produced the argv by then.
    ///
    /// The pinned launcher does not exist, so nothing is ever started: the
    /// PowerShell `Start-Process` fails on the missing file, and the launch is
    /// reported as an error. The wrapper is bounded because a launcher that never
    /// answers would otherwise be the suite's problem, not this test's; the
    /// bound is `crate::browser::windows_process::POWERSHELL_TEST_BUDGET`, the
    /// same hang guard the launcher's own tests use (a real cold
    /// `powershell.exe` measured 201 s on a loaded Windows runner on 2026-11-25,
    /// so it is not a latency assertion).
    ///
    /// WINDOWS-ONLY, because the premise does not hold on unix: there the spawn is
    /// detached and a missing launcher is reported as `starting` rather than as an
    /// error, so CI (Linux) saw `unwrap_err()` on an `Ok` value. Recorded as a
    /// platform difference for the owners instead of asserting an outcome this test
    /// cannot justify on unix.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_launcher_that_cannot_be_started_is_reported() {
        let (_g, _e, _d) = isolated_home().await;
        *BROWSER_LAUNCHER_OVERRIDE.lock().unwrap() = Some(Some((
            "C:\\future-clitui-no-such-browser.exe".to_string(),
            "chrome".to_string(),
        )));
        let result = tokio::time::timeout(
            crate::browser::windows_process::POWERSHELL_TEST_BUDGET,
            browser_start(&args(&[("port", json!(free_port()))])),
        )
        .await
        .expect("the launch must answer within its budget");
        *BROWSER_LAUNCHER_OVERRIDE.lock().unwrap() = None;
        let err = result.map(|_| ()).unwrap_err();
        assert!(!err.is_empty(), "the launch failure is reported");
    }

    /// A launcher that starts but never serves is still reported after the
    /// bounded readiness window, with the port and profile it used — the
    /// browser is detached, so the tool succeeds with `status: starting` and
    /// the caller learns the endpoint it should retry against (the unix tests
    /// cover the other side, where it becomes reachable and reports `started`).
    ///
    /// The pinned launcher is a real Windows executable that exits at once
    /// (`where` on an unknown option): `Start-Process` itself succeeds, which
    /// is all this arm needs, and no browser is opened.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_launcher_that_never_serves_is_reported_as_starting() {
        let (_g, _e, _d) = isolated_home().await;
        *BROWSER_LAUNCHER_OVERRIDE.lock().unwrap() =
            Some(Some(("where".to_string(), "chrome".to_string())));
        let port = free_port();
        let result = tokio::time::timeout(
            crate::browser::windows_process::POWERSHELL_TEST_BUDGET,
            browser_start(&args(&[("port", json!(port))])),
        )
        .await
        .expect("the readiness window must close within its budget");
        *BROWSER_LAUNCHER_OVERRIDE.lock().unwrap() = None;
        let result = result.expect("a detached launch is a success");
        let structured = result.structured_content.expect("structured content");
        assert_eq!(structured["status"], "starting");
        assert_eq!(structured["port"], json!(port));
        assert_eq!(structured["requestedPort"], json!(port));
        assert_eq!(
            structured["endpoint"],
            json!(format!("http://127.0.0.1:{port}"))
        );
        // The default profile directory is the port-independent one, because
        // the requested port was free and was therefore the one used.
        assert!(
            structured["profileDir"]
                .as_str()
                .expect("profileDir")
                .contains("browser"),
            "{structured}"
        );
        assert_eq!(structured["launcher"]["command"], "where");
        assert!(structured["launcher"]["args"]
            .as_array()
            .unwrap()
            .is_empty());
    }

    /// The readiness window is the CLI's own retry loop: a browser that
    /// answers *during* the poll must be reported as `started`, with the port
    /// and active URL it launched with and the connection persisted for the
    /// commands that follow.
    ///
    /// The endpoint cannot be up beforehand: `browser_start` probes it first and
    /// would take the `already_running` arm instead. The launch path commits
    /// *before* the browser is spawned — it creates the profile directory — and
    /// the mock is brought up as soon as that directory appears, so the endpoint
    /// answers from the poll's first probe on. Waiting for the launcher itself
    /// (its marker file) would put the launcher's own start-up inside the poll's
    /// budget: a `#!` script is an external process the host can starve, which is
    /// what the recorded failures of this test showed (they need a delay larger
    /// than the whole 10 s window).
    ///
    /// The budget this test runs under is a probe count rather than 10 s of wall
    /// clock, so that even then the outcome is decided by the retry loop
    /// noticing the answer and not by the host's scheduler. The wall-clock
    /// window keeps its own test (`start_launch_never_reachable_reports_starting`,
    /// which asserts the full wait and the note).
    #[tokio::test(flavor = "multi_thread")]
    async fn start_reports_started_when_the_endpoint_answers_in_the_readiness_window() {
        let (_g, _e, dir) = isolated_home().await;
        // Enough probes for the launch-committed → bind → answer sequence, none
        // of them charged against the product's 10 s.
        let _budget = ReadinessBudgetGuard::set(40);
        let port = free_port();

        #[cfg(windows)]
        let launcher = {
            // `Start-Process` runs a `.cmd` (probed on this host).
            let script = dir.path().join("launcher.cmd");
            std::fs::write(&script, "@echo off\r\nexit /b 0\r\n").expect("write launcher script");
            script
        };
        #[cfg(unix)]
        let launcher = {
            use std::os::unix::fs::PermissionsExt;
            let script = dir.path().join("launcher.sh");
            std::fs::write(&script, "#!/bin/sh\nexit 0\n").expect("write launcher script");
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
                .expect("chmod launcher script");
            script
        };
        let command = launcher.display().to_string();
        *BROWSER_LAUNCHER_OVERRIDE.lock().unwrap() =
            Some(Some((command.clone(), "chrome".to_string())));

        let started = tokio::spawn(async move {
            browser_start(&args(&[
                ("port", json!(port)),
                ("url", json!("http://home/")),
            ]))
            .await
        });

        // The launch has committed once the profile directory exists; that step
        // is the CLI's own (it precedes the spawn and the poll), so no external
        // process has to start for the endpoint to be up in time.
        let profile = browser_dir().join(DEFAULT_PROFILE_DIR);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !profile.is_dir() {
            assert!(
                std::time::Instant::now() < deadline,
                "the flow never reached the launch step (no profile directory)"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port as u16))
            .await
            .expect("the requested port is still free: nothing was listening on it");
        // The readiness poll's own calls, recorded so the test can show what the
        // browser that appeared late was actually asked for; the loop is stopped
        // by the test (not aborted) and its per-connection answers are joined
        // before it returns, so the mock has no unexecuted tail.
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = std::sync::Arc::clone(&requests);
        let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let mut served = Vec::new();
            loop {
                tokio::select! {
                    _ = &mut stopped => break,
                    accepted = listener.accept() => {
                        // Invariant: accept on a listener this task owns only
                        // fails on OS-level resource exhaustion (the invariant
                        // `test_server.rs`'s mock accept documents).
                        let (mut socket, _) = accepted.expect("mock listener accept");
                        let recorded = std::sync::Arc::clone(&recorded);
                        served.push(tokio::spawn(async move {
                            use tokio::io::{AsyncReadExt, AsyncWriteExt};
                            let mut request = [0u8; 2048];
                            let read = socket.read(&mut request).await.unwrap_or(0);
                            let request =
                                String::from_utf8_lossy(&request[..read]).into_owned();
                            recorded.lock().unwrap().push(request);
                            let body = br#"{"Browser":"Chrome/1","webSocketDebuggerUrl":"ws://127.0.0.1:1/ws"}"#;
                            let mut response = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            )
                            .into_bytes();
                            response.extend_from_slice(body);
                            let _ = socket.write_all(&response).await;
                            let _ = socket.shutdown().await;
                        }));
                    }
                }
            }
            for connection in served {
                connection.await.expect("the connection's answer completed");
            }
        });

        let result = tokio::time::timeout(std::time::Duration::from_secs(30), started)
            .await
            .expect("browser_start is bounded by its own 10 s window")
            .expect("the task does not panic")
            .expect("a browser that answers inside the window is a success");
        *BROWSER_LAUNCHER_OVERRIDE.lock().unwrap() = None;

        let sc = structured(&result);
        assert_eq!(sc["status"], json!("started"), "{sc}");
        assert_eq!(sc["endpoint"], json!(format!("http://127.0.0.1:{port}")));
        assert_eq!(sc["port"], json!(port));
        assert_eq!(sc["requestedPort"], json!(port));
        assert_eq!(sc["launcher"]["command"], json!(command));
        // The requested port was free, so the port-independent profile dir is
        // the right one (the scanned-port arm has its own test).
        assert!(
            sc["profileDir"]
                .as_str()
                .expect("profileDir")
                .contains("browser"),
            "{sc}"
        );
        // Persisted, so the next browser command in this session finds it.
        let saved = load_browser_config().await.expect("config load");
        assert_eq!(
            saved.connection.endpoint(),
            format!("http://127.0.0.1:{port}")
        );
        assert_eq!(saved.active_url.as_deref(), Some("http://home/"));

        stop.send(()).expect("the mock is still accepting");
        tokio::time::timeout(std::time::Duration::from_secs(10), server)
            .await
            .expect("the readiness poll stopped asking")
            .expect("the mock must run to its own end");
        let asked = requests.lock().unwrap().clone();
        assert!(
            !asked.is_empty(),
            "the readiness poll asked the browser something"
        );
        assert!(
            asked
                .iter()
                .all(|r| r.starts_with("GET /json/version HTTP/1.1")),
            "and it was the version probe, not another call: {asked:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn start_launch_becomes_reachable_reports_started() {
        // Reap the fake-chrome child this test spawns on exit (even on panic).
        let _cleanup = SpawnedBrowserCleanup;
        SPAWNED_BROWSER_PIDS.lock().unwrap().clear();
        let (_g, _e, dir) = isolated_home().await;
        // Enough probes for the launch-committed → bind → answer sequence, none
        // of them charged against the product's 10 s.
        let _budget = ReadinessBudgetGuard::set(40);
        // The launcher stays a real external `#!` process (this is the
        // `executablePath` route, which the override-based test above does not
        // cover), but its own start-up is no longer what puts the endpoint
        // inside the poll's window: the script's *only* job is to be spawned,
        // and the endpoint is the test's own listener, bound once the launch has
        // committed. A launcher that takes 12 s to get to its job used to make
        // this test report `"starting"` after the product's 10 s window had
        // expired (5/5 red: it needed a delay larger than the whole window).
        let sh = dir.path().join("chrome");
        std::fs::write(&sh, "#!/bin/sh\nsleep 12\nexit 0\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let port = free_port();
        let exe = sh.to_string_lossy().to_string();
        let started = tokio::spawn(async move {
            browser_start(&args(&[
                ("port", json!(port)),
                ("executablePath", json!(exe)),
                ("url", json!("http://home/")),
            ]))
            .await
        });

        // The launch has committed once the profile directory exists; that step
        // is the CLI's own (it precedes the spawn and the poll), so nothing the
        // launcher does can decide whether the endpoint is up in time.
        let profile = browser_dir().join(DEFAULT_PROFILE_DIR);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !profile.is_dir() {
            assert!(
                std::time::Instant::now() < deadline,
                "the flow never reached the launch step (no profile directory)"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port as u16))
            .await
            .expect("the requested port is still free: nothing was listening on it");
        let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let mut served = Vec::new();
            loop {
                tokio::select! {
                    _ = &mut stopped => break,
                    accepted = listener.accept() => {
                        let Ok((mut socket, _)) = accepted else { break };
                        served.push(tokio::spawn(async move {
                            use tokio::io::{AsyncReadExt, AsyncWriteExt};
                            let mut request = [0u8; 2048];
                            let _ = socket.read(&mut request).await;
                            let body = br#"{"Browser":"FakeChrome/1","webSocketDebuggerUrl":"ws://127.0.0.1:1/ws"}"#;
                            let mut response = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            )
                            .into_bytes();
                            response.extend_from_slice(body);
                            let _ = socket.write_all(&response).await;
                            let _ = socket.shutdown().await;
                        }));
                    }
                }
            }
            for connection in served {
                connection.await.expect("the connection's answer completed");
            }
        });

        let result = tokio::time::timeout(std::time::Duration::from_secs(30), started)
            .await
            .expect("browser_start is bounded by its own 10 s window")
            .expect("the task does not panic")
            .expect("a browser that answers inside the window is a success");

        let sc = structured(&result);
        assert_eq!(sc["status"], json!("started"));
        assert_eq!(sc["port"], json!(port));
        assert_eq!(sc["requestedPort"], json!(port));
        assert!(
            sc["profileDir"].as_str().unwrap().contains("profile"),
            "{sc}"
        );
        // Config saved with the active url.
        let saved = load_browser_config().await.unwrap();
        assert_eq!(saved.active_url.as_deref(), Some("http://home/"));
        assert_eq!(
            saved.connection.endpoint(),
            format!("http://127.0.0.1:{port}")
        );

        stop.send(()).expect("the mock is still accepting");
        tokio::time::timeout(std::time::Duration::from_secs(10), server)
            .await
            .expect("the readiness poll stopped asking")
            .expect("the mock must run to its own end");
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn start_launch_never_reachable_reports_starting() {
        let (_g, _e, dir) = isolated_home().await;
        // Occupy the requested port with a NON-HTTP listener → resolve_port
        // scans to a free port; /bin/true exits immediately → the endpoint
        // never comes up → 10 s wait → "starting".
        let holder = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let taken = holder.local_addr().unwrap().port() as i64;
        let profile = dir.path().join("custom-profile");
        let result = browser_start(&args(&[
            ("port", json!(taken)),
            ("executablePath", json!("/bin/true")),
            ("profileDir", json!(profile.to_string_lossy())),
        ]))
        .await
        .unwrap();
        drop(holder);
        let sc = structured(&result);
        assert_eq!(sc["status"], json!("starting"));
        assert!(
            sc["note"].as_str().unwrap().contains("did not answer"),
            "{sc}"
        );
        // The scanned port differs from the occupied requested one.
        assert_ne!(sc["port"], json!(taken));
        assert_eq!(sc["requestedPort"], json!(taken));
        // Explicit profileDir is honored.
        assert_eq!(
            sc["profileDir"],
            json!(profile.to_string_lossy().to_string())
        );
    }

    /// The other way out of the same poll: a probe budget instead of the 10 s
    /// window. The test above proves the wall-clock arm; this proves the seam
    /// the fast launch tests run under really does end the wait (a launcher that
    /// exits immediately, an endpoint nothing serves), so setting the budget can
    /// never leave the retry loop unbounded.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn start_reports_starting_when_the_probe_budget_runs_out() {
        let (_g, _e, _dir) = isolated_home().await;
        let _budget = ReadinessBudgetGuard::set(2);
        let started = std::time::Instant::now();
        let result = browser_start(&args(&[
            ("port", json!(free_port())),
            ("executablePath", json!("/bin/true")),
        ]))
        .await
        .unwrap();
        let sc = structured(&result);
        assert_eq!(sc["status"], json!("starting"), "{sc}");
        assert!(
            started.elapsed() < READINESS_WINDOW,
            "the probe budget ended the poll, not the window: {:?}",
            started.elapsed()
        );
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn start_default_profile_dir_uses_scanned_port() {
        let (_g, _e, _d) = isolated_home().await;
        // The launch below can never become reachable (`/bin/true` exits), and
        // the claim here is the resolved port and profile directory, not the
        // length of the poll: the 10 s wall-clock window keeps its own test
        // (`start_launch_never_reachable_reports_starting`). This one runs under
        // the probe budget so it cannot add ten seconds to the crate's gate.
        let _budget = ReadinessBudgetGuard::set(2);
        // Occupied requested port + no explicit profileDir → profile-N dir.
        let holder = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let taken = holder.local_addr().unwrap().port() as i64;
        let result = browser_start(&args(&[
            ("port", json!(taken)),
            ("executablePath", json!("/bin/true")),
        ]))
        .await
        .unwrap();
        drop(holder);
        let sc = structured(&result);
        let resolved = sc["port"].as_i64().unwrap();
        assert_ne!(resolved, taken);
        assert!(
            sc["profileDir"]
                .as_str()
                .unwrap()
                .ends_with(&format!("profile-{resolved}")),
            "{sc}"
        );
    }

    // ── Safari start path ─────────────────────────────────────────────

    // The macOS gate is a runtime seam here (`safari_manager::force_macos_gate`),
    // not a compile-time one, so this path is exercised on every platform
    // instead of silently skipping off macOS.
    #[tokio::test(flavor = "multi_thread")]
    async fn start_safari_already_running_persists_config() {
        let (_g, _e, _d) = isolated_home().await;
        let _macos = crate::browser::safari::safari_manager::force_macos_gate();
        // Mock safaridriver: /status + session creation.
        let base = crate::test_server::spawn_http(vec![
            crate::test_server::HttpRoute::json("/status", 200, r#"{"ready":true}"#),
            crate::test_server::HttpRoute::json(
                "/session",
                200,
                r#"{"sessionId":"sid-9","value":{}}"#,
            ),
        ])
        .await;
        let port: i64 = base.rsplit(':').next().unwrap().parse().unwrap();
        let result = browser_start(&args(&[
            ("browser", json!("safari")),
            ("port", json!(port)),
            ("url", json!("http://safari/")),
        ]))
        .await
        .unwrap();
        let sc = structured(&result);
        assert_eq!(sc["status"], json!("already_running"));
        assert_eq!(sc["browserKind"], json!("safari"));
        assert_eq!(sc["port"], json!(port));
        // The webdriver connection config was persisted.
        let saved = load_browser_config().await.unwrap();
        assert_eq!(saved.connection.protocol(), "webdriver");
        assert_eq!(saved.connection.session_id(), Some("sid-9"));
        assert_eq!(saved.active_url.as_deref(), Some("http://safari/"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn start_safari_permission_error_is_actionable() {
        let (_g, _e, _d) = isolated_home().await;
        let _macos = crate::browser::safari::safari_manager::force_macos_gate();
        let base = crate::test_server::spawn_http(vec![
            crate::test_server::HttpRoute::json("/status", 200, r#"{"ready":true}"#),
            crate::test_server::HttpRoute::json(
                "/session",
                500,
                r#"{"value":{"error":"session not created","message":"Allow Remote Automation"}}"#,
            ),
        ])
        .await;
        let port: i64 = base.rsplit(':').next().unwrap().parse().unwrap();
        let result = browser_start(&args(&[
            ("browser", json!("safari")),
            ("port", json!(port)),
        ]))
        .await
        .unwrap();
        let sc = structured(&result);
        assert_eq!(sc["status"], json!("permission_required"));
        assert_eq!(
            sc["actionRequired"]["command"],
            json!("safaridriver --enable")
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn start_safari_other_error_propagates() {
        let (_g, _e, _d) = isolated_home().await;
        let _macos = crate::browser::safari::safari_manager::force_macos_gate();
        let base = crate::test_server::spawn_http(vec![
            crate::test_server::HttpRoute::json("/status", 200, r#"{"ready":true}"#),
            crate::test_server::HttpRoute::json(
                "/session",
                500,
                r#"{"value":{"error":"unknown error","message":"weird failure"}}"#,
            ),
        ])
        .await;
        let port: i64 = base.rsplit(':').next().unwrap().parse().unwrap();
        let err = browser_start(&args(&[
            ("browser", json!("safari")),
            ("port", json!(port)),
        ]))
        .await
        .unwrap_err();
        assert!(err.contains("weird failure"), "{err}");
    }

    // ── with_session retry + ensure_browser auto-start ────────────────

    #[tokio::test(flavor = "multi_thread")]
    async fn create_session_webdriver_requires_session_id() {
        // Hand-built config: the empty session id fails before any network.
        // (File-backed configs can never reach this: a blank sessionId fails
        // validation, a missing one recovers to the default CDP config.)
        let config = BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Webdriver {
                browser_kind: "safari".to_string(),
                endpoint: "http://x".to_string(),
                session_id: String::new(),
                driver_pid: None,
            },
            ..Default::default()
        };
        let err = create_session(&config, "http://x").await.err().unwrap();
        assert_eq!(err, "sessionId required for webdriver");

        // A valid webdriver config builds a Safari session.
        let config = BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Webdriver {
                browser_kind: "safari".to_string(),
                endpoint: "http://x".to_string(),
                session_id: "s1".to_string(),
                driver_pid: None,
            },
            ..Default::default()
        };
        let session = create_session(&config, "http://x").await.unwrap();
        assert_eq!(session.kind(), "safari");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ensure_browser_auto_start_success() {
        let (_g, _e, _d) = isolated_home().await;
        // Config endpoint is dead; the args carry a reachable mock port, so
        // the auto-start path short-circuits through "already running" and
        // re-points the saved config. Three probe connections in total.
        let port = free_port();
        let server = serve_json_version(port, "ws://127.0.0.1:1/ws").await;
        let config = BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Cdp {
                browser_kind: "chromium".to_string(),
                endpoint: "http://127.0.0.1:1".to_string(),
            },
            ..Default::default()
        };
        save_browser_config(&config).await.unwrap();
        let endpoint = ensure_browser(&args(&[("port", json!(port))]))
            .await
            .unwrap();
        assert_eq!(endpoint, format!("http://127.0.0.1:{port}"));
        let asked = server.stop().await;
        assert_eq!(asked.len(), 3, "three probes: {asked:?}");
        assert!(
            asked
                .iter()
                .all(|r| r.starts_with("GET /json/version HTTP/1.1")),
            "the auto-start path probes the version endpoint only: {asked:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ensure_browser_auto_start_failure_propagates() {
        let (_g, _e, _d) = isolated_home().await;
        // Dead config endpoint + free arg port + no browser binary (the
        // launcher override) → browser_start fails and the error surfaces.
        *BROWSER_LAUNCHER_OVERRIDE.lock().unwrap() = Some(None);
        let config = BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Cdp {
                browser_kind: "chromium".to_string(),
                endpoint: "http://127.0.0.1:1".to_string(),
            },
            ..Default::default()
        };
        save_browser_config(&config).await.unwrap();
        let err = ensure_browser(&args(&[("port", json!(free_port()))]))
            .await
            .unwrap_err();
        *BROWSER_LAUNCHER_OVERRIDE.lock().unwrap() = None;
        assert!(err.contains("Could not find Chrome or Edge"), "{err}");
    }

    // ── create_session refinement arms ────────────────────────────────

    #[tokio::test(flavor = "multi_thread")]
    async fn create_session_refine_failure_keeps_chromium() {
        let (_g, _e, _d) = isolated_home().await;
        // /json/version answers ONCE (for ensure_browser), then fails (the
        // refinement probe) → browserKind stays "chromium".
        let mock = crate::test_cdp::MockCdp::start().await;
        let version_ok = format!(
            r#"{{"Browser":"Chrome/126","webSocketDebuggerUrl":"{}"}}"#,
            mock.ws_url
        );
        let base = crate::test_server::spawn_http(vec![crate::test_server::HttpRoute::sequence(
            "/json/version",
            vec![
                // 1: ensure_browser reachability probe.
                (200, &version_ok),
                // 2: create_session's refinement probe → fails → keep
                //    "chromium".
                (500, "{}"),
                // 3: the session's own init resolve (must succeed).
                (200, &version_ok),
            ],
        )])
        .await;
        save_cdp_config(&base, "chromium").await;
        let (out, _cap) = Output::memory();
        let result = call_browser_tool(
            "browser",
            &args(&[("command", json!("tabs")), ("action", json!("list"))]),
            &out,
        )
        .await
        .unwrap();
        assert_eq!(structured(&result)["tabCount"], json!(1));
        // Not refined.
        let saved = load_browser_config().await.unwrap();
        assert_eq!(saved.connection.browser_kind(), "chromium");
    }

    // ── list_tabs / misc arms ─────────────────────────────────────────

    #[tokio::test]
    async fn list_tabs_unexpected_variant_yields_empty() {
        let (_g, _e, _d) = isolated_home().await;
        // tabs(new) succeeds, but the follow-up list returns a non-List
        // variant → empty tabs in the response.
        let mut ctx = ctx_with(
            MockSession {
                tabs_new: Some(Ok(InternalTabsResult::New {
                    page: page_info("p9"),
                    index: 0,
                })),
                tabs_list: Some(Ok(InternalTabsResult::Close {
                    url: "u".to_string(),
                    index: 0,
                })),
                ..MockSession::default()
            },
            BrowserConfig::default(),
            args(&[("action", json!("new"))]),
        );
        let result = browser_tabs(&mut ctx).await.unwrap();
        assert_eq!(structured(&result)["tabCount"], json!(0));
    }

    #[tokio::test]
    async fn mock_session_kind_protocol_and_screenshot_error() {
        let (_g, _e, dir) = isolated_home().await;
        let session = MockSession {
            screenshot_result: Some(Err("snap boom".to_string())),
            ..MockSession::default()
        };
        assert_eq!(session.kind(), "mock");
        assert_eq!(session.protocol(), "cdp");
        let mut ctx = ctx_with(session, BrowserConfig::default(), Map::new());
        let err = browser_screenshot(&mut ctx).await.unwrap_err();
        assert_eq!(err, "snap boom");
        // Screenshot failure leaves no file behind in the temp dir.
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
    }

    #[test]
    fn config_endpoint_or_default_arms() {
        let config = BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Cdp {
                browser_kind: "chromium".to_string(),
                endpoint: String::new(),
            },
            ..Default::default()
        };
        assert_eq!(config_endpoint_or_default(&config), DEFAULT_ENDPOINT);
        let config = BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Cdp {
                browser_kind: "chromium".to_string(),
                endpoint: "http://x/".to_string(),
            },
            ..Default::default()
        };
        assert_eq!(config_endpoint_or_default(&config), "http://x/");
    }

    // ── call_browser_tool dispatch over a webdriver mock ──────────────

    /// End-to-end dispatch coverage: every command arm goes through
    /// call_browser_tool → with_session → a real SafariSession bound to the
    /// HTTP mock.
    #[tokio::test(flavor = "multi_thread")]
    async fn dispatch_all_session_commands_over_webdriver_mock() {
        let (_g, _e, dir) = isolated_home().await;

        let snapshot = json!({
            "title": "Snap", "url": "http://snap/",
            "items": [{"ref": "b1", "selector": "#go", "role": "button",
                       "name": "Go", "disabled": false, "tag": "button"}],
        });
        let png64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b"\x89PNG");
        let base = crate::test_server::spawn_http(vec![
            crate::test_server::HttpRoute::json(
                "/json/version",
                200,
                r#"{"Browser":"Chrome/126"}"#,
            ),
            crate::test_server::HttpRoute::json(
                "/session/s1/window/handles",
                200,
                r#"{"value":["h1"]}"#,
            ),
            crate::test_server::HttpRoute::json("/session/s1/window", 200, r#"{"value":"h1"}"#),
            crate::test_server::HttpRoute::json(
                "/session/s1/window/new",
                200,
                r#"{"value":{"handle":"h2"}}"#,
            ),
            crate::test_server::HttpRoute::json(
                "/session/s1/url",
                200,
                r#"{"value":"http://cur/"}"#,
            ),
            crate::test_server::HttpRoute::json("/session/s1/title", 200, r#"{"value":"T"}"#),
            crate::test_server::HttpRoute::json(
                "/session/s1/execute/sync",
                200,
                &json!({"value": snapshot}).to_string(),
            ),
            crate::test_server::HttpRoute::json(
                "/session/s1/element",
                200,
                r#"{"value":{"element-6066-11e4-a52e-4f735466cecf":"e1"}}"#,
            ),
            crate::test_server::HttpRoute::json(
                "/session/s1/element/e1/click",
                200,
                r#"{"value":null}"#,
            ),
            crate::test_server::HttpRoute::json(
                "/session/s1/element/e1/clear",
                200,
                r#"{"value":null}"#,
            ),
            crate::test_server::HttpRoute::json(
                "/session/s1/element/e1/value",
                200,
                r#"{"value":null}"#,
            ),
            crate::test_server::HttpRoute::json(
                "/session/s1/screenshot",
                200,
                &json!({"value": png64}).to_string(),
            ),
        ])
        .await;

        let config = BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Webdriver {
                browser_kind: "safari".to_string(),
                endpoint: base.clone(),
                session_id: "s1".to_string(),
                driver_pid: None,
            },
            ..Default::default()
        };
        save_browser_config(&config).await.unwrap();
        let out = Output::memory().0;

        // status (explicit endpoint → no config lookup needed).
        let r = call_browser_tool(
            "browser",
            &args(&[("command", json!("status")), ("endpoint", json!(base))]),
            &out,
        )
        .await
        .unwrap();
        assert_eq!(structured(&r)["reachable"], true);

        // tabs list.
        let r = call_browser_tool("browser", &args(&[("command", json!("tabs"))]), &out)
            .await
            .unwrap();
        assert_eq!(structured(&r)["tabCount"], 1);

        // open.
        let r = call_browser_tool(
            "browser",
            &args(&[("command", json!("open")), ("url", json!("http://x/"))]),
            &out,
        )
        .await
        .unwrap();
        assert_eq!(structured(&r)["title"], "T");

        // snapshot (text + refs persisted).
        let r = call_browser_tool("browser", &args(&[("command", json!("snapshot"))]), &out)
            .await
            .unwrap();
        assert!(r.text.unwrap().contains("button \"Go\" [ref=b1]"));

        // click via the saved ref.
        let r = call_browser_tool(
            "browser",
            &args(&[("command", json!("click")), ("ref", json!("b1"))]),
            &out,
        )
        .await
        .unwrap();
        assert_eq!(structured(&r)["selector"], "#go");

        // type.
        let r = call_browser_tool(
            "browser",
            &args(&[
                ("command", json!("type")),
                ("selector", json!("#in")),
                ("text", json!("hello")),
            ]),
            &out,
        )
        .await
        .unwrap();
        assert_eq!(structured(&r)["typed"], "#in");

        // press (no target → page level).
        let r = call_browser_tool(
            "browser",
            &args(&[("command", json!("press")), ("key", json!("Enter"))]),
            &out,
        )
        .await
        .unwrap();
        assert_eq!(structured(&r)["key"], "Enter");

        // screenshot (explicit path inside the temp home).
        let shot = dir.path().join("shot.png");
        let r = call_browser_tool(
            "browser",
            &args(&[
                ("command", json!("screenshot")),
                ("path", json!(shot.display().to_string())),
            ]),
            &out,
        )
        .await
        .unwrap();
        assert_eq!(structured(&r)["filename"], "shot.png");

        // scroll.
        let r = call_browser_tool("browser", &args(&[("command", json!("scroll"))]), &out)
            .await
            .unwrap();
        assert_eq!(structured(&r)["scrolled"]["direction"], "down");

        // console (the mock returns the snapshot payload; non-array → note).
        let r = call_browser_tool("browser", &args(&[("command", json!("console"))]), &out)
            .await
            .unwrap();
        assert!(structured(&r)["note"]
            .as_str()
            .unwrap()
            .contains("No buffered console"));

        // start with an already-running endpoint.
        let port: i64 = base.rsplit(':').next().unwrap().parse().unwrap();
        let r = call_browser_tool(
            "browser",
            &args(&[("command", json!("start")), ("port", json!(port))]),
            &out,
        )
        .await
        .unwrap();
        assert_eq!(structured(&r)["status"], "already_running");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mock_session_disconnect_is_called() {
        let mut session = MockSession::default();
        session.disconnect().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dispatch_tabs_mutations_refresh_the_full_list() {
        let (_g, _e, _dir) = isolated_home().await;
        let base = crate::test_server::spawn_http(vec![
            crate::test_server::HttpRoute::json(
                "/json/version",
                200,
                r#"{"Browser":"Chrome/126"}"#,
            ),
            crate::test_server::HttpRoute::json(
                "/session/s1/window/handles",
                200,
                r#"{"value":["h1","h2"]}"#,
            ),
            crate::test_server::HttpRoute::json("/session/s1/window", 200, r#"{"value":"h1"}"#),
            crate::test_server::HttpRoute::json(
                "/session/s1/window/new",
                200,
                r#"{"value":{"handle":"h2"}}"#,
            ),
            crate::test_server::HttpRoute::json(
                "/session/s1/url",
                200,
                r#"{"value":"http://cur/"}"#,
            ),
            crate::test_server::HttpRoute::json("/session/s1/title", 200, r#"{"value":"T"}"#),
            crate::test_server::HttpRoute::json(
                "/session/s1/execute/sync",
                200,
                r#"{"value":null}"#,
            ),
        ])
        .await;
        let config = BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Webdriver {
                browser_kind: "safari".to_string(),
                endpoint: base,
                session_id: "s1".to_string(),
                driver_pid: None,
            },
            ..Default::default()
        };
        save_browser_config(&config).await.unwrap();
        let out = Output::memory().0;

        // new → created + refreshed list (list_tabs helper).
        let r = call_browser_tool(
            "browser",
            &args(&[("command", json!("tabs")), ("action", json!("new"))]),
            &out,
        )
        .await
        .unwrap();
        assert_eq!(structured(&r)["created"]["index"], 1);

        // select.
        let r = call_browser_tool(
            "browser",
            &args(&[
                ("command", json!("tabs")),
                ("action", json!("select")),
                ("index", json!(1)),
            ]),
            &out,
        )
        .await
        .unwrap();
        assert_eq!(structured(&r)["selected"]["index"], 1);

        // close.
        let r = call_browser_tool(
            "browser",
            &args(&[
                ("command", json!("tabs")),
                ("action", json!("close")),
                ("index", json!(0)),
            ]),
            &out,
        )
        .await
        .unwrap();
        assert_eq!(structured(&r)["closed"]["index"], 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn webdriver_config_with_empty_session_id_fails_at_load() {
        let (_g, _e, _dir) = isolated_home().await;
        // An empty webdriver session id is the ONLY way create_session
        // errors — and the config loader rejects it, so with_session's
        // auto-start retry arm is unreachable through the public surface.
        // Document the invariant at the load boundary.
        let config = BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Webdriver {
                browser_kind: "safari".to_string(),
                endpoint: "http://x".to_string(),
                session_id: String::new(),
                driver_pid: None,
            },
            ..Default::default()
        };
        save_browser_config(&config).await.unwrap();
        let err = load_browser_config().await.unwrap_err();
        assert!(err.to_string().contains("sessionId"), "{err}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn create_session_skips_refined_save_for_non_chromium_saved_config() {
        let (_g, _e, _dir) = isolated_home().await;
        // Saved config already refined (browserKind "chrome") → the refine
        // result does not trigger a config rewrite.
        let port = free_port();
        let server = serve_json_version(port, "ws://127.0.0.1:1/ws").await;
        let endpoint = format!("http://127.0.0.1:{port}");
        let config = BrowserConfig {
            version: 2,
            connection: BrowserConnectionConfig::Cdp {
                browser_kind: "chrome".to_string(),
                endpoint: endpoint.clone(),
            },
            ..Default::default()
        };
        save_browser_config(&config).await.unwrap();
        let session = create_session(&config, &endpoint).await.unwrap();
        assert_eq!(session.kind(), "chromium");
        // The saved kind was left alone.
        assert_eq!(
            load_browser_config()
                .await
                .unwrap()
                .connection
                .browser_kind(),
            "chrome"
        );
        // The saved kind is already refined, so this path makes no probe at all:
        // the mock was listening for the whole call and heard nothing. (An
        // earlier version of this test passed it a connection count of one and
        // never checked it — the mock's ``accept`` was simply never reached.)
        let asked = server.stop().await;
        assert!(
            asked.is_empty(),
            "an already-refined kind is not probed again: {asked:?}"
        );
    }
}
