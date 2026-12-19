//! `future doctor` — 1:1 port of cli/src/commands/doctor.ts.
//!
//! Environment diagnostic: login, components, agent connectivity, config
//! files, providers/models, sessions, skills. Output uses the same ANSI
//! color codes as the TS version.

use crate::commands::auth::{get_future_auth_entry, load_auth_file, strip_api_suffix};
use crate::commands::skills::{
    fetch_skills, get_installed_skill_ids, read_skill_md_version, skills_dir,
};
use crate::output::Output;
use crate::rpc::{grpc_addr, RunClient};
use crate::utils::files::{which, PathLookup};
use crate::utils::platform::get_platform_url;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Duration;

// ── Types ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Ok,
    Warn,
    Issue,
}

struct CheckResult {
    name: String,
    status: Status,
    lines: Vec<String>,
}

// ── Colors ─────────────────────────────────────────────────────────────────

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const GREEN: &str = "\x1b[32m";
const YELLOW: &str = "\x1b[33m";
const RED: &str = "\x1b[31m";

/// `icon(status)`.
fn icon(status: Status) -> String {
    match status {
        Status::Ok => format!("{GREEN}[ok]{RESET}"),
        Status::Warn => format!("{YELLOW}[--]{RESET}"),
        Status::Issue => format!("{RED}[!!]{RESET}"),
    }
}

/// `colorName(status, text)`.
fn color_name(status: Status, text: &str) -> String {
    match status {
        Status::Ok => format!("{GREEN}{text}{RESET}"),
        Status::Warn => format!("{YELLOW}{text}{RESET}"),
        Status::Issue => format!("{RED}{text}{RESET}"),
    }
}

// ── Constants ──────────────────────────────────────────────────────────────

fn agent_dir() -> PathBuf {
    // Same resolution as the agent: `dirs::home_dir()` reads the Windows token
    // profile and ignores a redirected `HOME`, which both splits the CLI from
    // the agent's `~/.future/agent` and leaks test writes into the real profile.
    future_agent::utils::default_config_dir()
}
fn auth_file_path() -> PathBuf {
    agent_dir().join("auth.json")
}
fn models_file_path() -> PathBuf {
    agent_dir().join("models.json")
}
fn settings_file_path() -> PathBuf {
    agent_dir().join("settings.json")
}
fn sessions_dir_path() -> PathBuf {
    agent_dir().join("sessions")
}

// ── Entry ──────────────────────────────────────────────────────────────────

/// `doctor()`.
pub async fn doctor(args: &[String], out: &Output) -> Result<(), String> {
    // Flags: `--json` for a parseable report, `--strict` to make a warning a
    // failure. The default exit code stays 0 when only warnings were found — the
    // release packaging probe and the CLI harness both depend on that.
    let json = args.iter().any(|argument| argument == "--json");
    let strict = args.iter().any(|argument| argument == "--strict");
    if !json {
        // `console.log(\`${C.bold}Future Doctor${C.reset} — checking environment...\n\`)`
        out.log(&format!(
            "{BOLD}Future Doctor{RESET} — checking environment...\n"
        ));
    }

    let mut results: Vec<CheckResult> = Vec::new();

    // 1. Login.
    results.push(check_login().await);
    // 2. Components.
    results.push(check_agent().await);
    results.push(check_sandbox());
    results.push(check_component("future", "CLI").await);
    results.push(check_component("future-tui", "TUI").await);
    results.push(check_component("future-desktop", "Desktop").await);
    results.push(check_component("future-channel", "Channel bridge").await);
    // 3. Configuration.
    results.push(check_auth_config().await);
    results.push(check_models_config().await);
    results.push(check_settings_config().await);
    // 4. Providers & models.
    results.push(check_providers().await);
    // 5. Sessions.
    results.push(check_sessions().await);
    // 6. Skills.
    results.push(check_skills().await);

    let issues = results.iter().filter(|r| r.status == Status::Issue).count();
    let warns = results.iter().filter(|r| r.status == Status::Warn).count();
    let oks = results.iter().filter(|r| r.status == Status::Ok).count();

    if json {
        // The same facts as an object, ANSI-free: a caller that wants the verdict
        // should not have to strip colour codes out of prose.
        let checks: Vec<serde_json::Value> = results
            .iter()
            .map(|result| {
                serde_json::json!({
                    "name": result.name,
                    "status": match result.status {
                        Status::Ok => "ok",
                        Status::Warn => "warn",
                        Status::Issue => "issue",
                    },
                    "detail": result.lines.join("\n"),
                })
            })
            .collect();
        out.log(
            &serde_json::to_string_pretty(&serde_json::json!({
                "ok": issues == 0 && (!strict || warns == 0),
                "counts": { "ok": oks, "warn": warns, "issue": issues },
                "checks": checks,
            }))
            .unwrap_or_default(),
        );
    } else {
        print_results(&results, out);
        if issues + warns == 0 {
            // `console.log(\`${GREEN}All checks passed.${C.reset}\n\`)`
            out.log(&format!("{GREEN}All checks passed.{RESET}\n"));
        }
    }

    // A warning is not a failure ... unless the caller asked for strict. A
    // reported issue has never been a failure either — `doctor` diagnoses; it
    // does not judge — so only `--strict` turns either into a non-zero exit.
    if strict && issues + warns > 0 {
        return Err(format!(
            "{issues} issue(s), {warns} warning(s) — --strict treats both as failures"
        ));
    }
    Ok(())
}

// ── 1. Login ───────────────────────────────────────────────────────────────

async fn check_login() -> CheckResult {
    let result = async {
        let auth = load_auth_file().await?;
        let entry = get_future_auth_entry(&auth);
        let Some(entry) = entry else {
            return Err(String::new());
        };
        let Some(key) = entry.key else {
            return Err(String::new());
        };
        if key.is_empty() {
            return Err(String::new());
        }
        // `entry.base_url ? entry.base_url.replace(/\/api\/?$/, "")
        //              : await getPlatformUrl().catch(() => "unknown")`
        let platform_url = match &entry.base_url {
            Some(base_url) => strip_api_suffix(base_url),
            None => get_platform_url(None).await,
        };
        Ok::<String, String>(platform_url)
    }
    .await;
    match result {
        Ok(platform_url) => CheckResult {
            name: "Login".to_string(),
            status: Status::Ok,
            lines: vec![format!("Logged in to {platform_url}")],
        },
        Err(_) => CheckResult {
            name: "Login".to_string(),
            status: Status::Warn,
            lines: vec!["Not logged in — run `future auth login`".to_string()],
        },
    }
}

// ── 2. Components ──────────────────────────────────────────────────────────

fn check_sandbox() -> CheckResult {
    match future_agent::sandbox::platform_sandbox_probe_product() {
        Ok(probe) => {
            let status = if probe.available && probe.code != "available_write_only" {
                Status::Ok
            } else {
                Status::Warn
            };
            let mut lines = vec![format!(
                "backend={} code={} available={}",
                probe.backend, probe.code, probe.available
            )];
            if let Some(path) = probe.path {
                lines.push(format!("binary={}", path.display()));
            }
            if let Some(version) = probe.version {
                lines.push(format!("version={version}"));
            }
            if probe.code == "available_write_only" {
                lines.push("Upgrade system Bubblewrap and restart FutureOS to enable full sandbox protection.".to_string());
            }
            if cfg!(target_os = "linux") && !probe.available {
                lines.push(sandbox_remedy(&probe.code));
            }
            CheckResult {
                name: "OS sandbox".to_string(),
                status,
                lines,
            }
        }
        Err(error) => CheckResult {
            name: "OS sandbox".to_string(),
            status: Status::Warn,
            lines: vec![format!("backend=unknown code=probe_failed error={error}")],
        },
    }
}

/// The one line `future doctor` prints after an unavailable Linux sandbox.
///
/// The probe already carries *why* it failed (`code`), and the remedies are not
/// interchangeable: telling a machine whose Bubblewrap is merely old to "install
/// the apt package" is advice it cannot act on, because on the releases that
/// ship 0.4.x–0.8.0 that package is exactly what is too old. Each code therefore
/// gets its own next step, and the version floor is read from the probe's own
/// constant instead of being restated here.
fn sandbox_remedy(code: &str) -> String {
    match code {
        "binary_missing" => {
            "Install system Bubblewrap (apt/dnf package: bubblewrap); WSL is unsupported"
                .to_string()
        }
        "version_too_old" => {
            "This Bubblewrap package cannot provide the required protection — upgrade it, \
             then restart the agent"
                .to_string()
        }
        "path_rejected" => {
            "No trusted system Bubblewrap was found — check PATH and confirm bwrap is \
             root-owned, then restart the agent"
                .to_string()
        }
        "binary_invalid" => {
            "System Bubblewrap is not a valid executable — reinstall it or repair its \
             permissions, then restart the agent"
                .to_string()
        }
        "version_unreadable" => {
            "The Bubblewrap version could not be read — reinstall or upgrade it, then restart \
             the agent"
                .to_string()
        }
        "required_feature_missing" => {
            "This Bubblewrap lacks options the sandbox requires — upgrade or replace the system \
             package, then restart the agent"
                .to_string()
        }
        "user_namespace_disabled" => {
            "Unprivileged user namespaces are restricted — enable them (Ubuntu 24.04: install \
             an AppArmor profile at /etc/apparmor.d/bwrap, or set \
             kernel.apparmor_restrict_unprivileged_userns=0), then restart the agent"
                .to_string()
        }
        "proc_mount_restricted" => {
            "The system does not allow the sandbox to mount a private /proc — adjust the system \
             or container policy, then restart the agent"
                .to_string()
        }
        "probe_timeout" => {
            "Bubblewrap detection timed out — rerun `future doctor`, then restart the agent"
                .to_string()
        }
        "binary_identity_changed" => {
            "The Bubblewrap file changed after detection — verify the system package, then \
             restart the agent"
                .to_string()
        }
        _ => "The sandbox check failed — commands run without OS isolation until it is fixed"
            .to_string(),
    }
}

async fn check_component(bin: &str, label: &str) -> CheckResult {
    let bin_path = match which(bin).await {
        PathLookup::Found(bin_path) => bin_path,
        PathLookup::NotFound => {
            return CheckResult {
                name: label.to_string(),
                status: Status::Warn,
                lines: vec![format!("{bin} not found on PATH — run `make install`")],
            };
        }
        // Not "not installed": the lookup itself failed, so this report cannot
        // say whether the component is there (and says so).
        PathLookup::NotLookedUp(error) => {
            return CheckResult {
                name: label.to_string(),
                status: Status::Warn,
                lines: vec![format!(
                    "{bin} could not be looked up on PATH ({error}) — run `make install` if it is missing"
                )],
            };
        }
    };
    let version = get_binary_version(&bin_path).await;
    let lines = vec![render_version_line(&bin_path, version)];
    CheckResult {
        name: label.to_string(),
        status: Status::Ok,
        lines,
    }
}

/// What the `--version` probe produced.
///
/// Three outcomes, kept apart because the reader of the report needs to tell
/// them apart: a version was captured, the probe ran and found none, or the
/// probe could not be started at all. The first two render as a version suffix
/// and a bare path; the third is a probe failure and says so.
#[derive(Debug, Clone, PartialEq, Eq)]
enum VersionProbe {
    Captured(String),
    NoVersion,
    NotStarted(String),
}

/// The doctor's line for a probe outcome.
fn render_version_line(bin_path: &str, probe: VersionProbe) -> String {
    match probe {
        VersionProbe::Captured(version) => format!("{bin_path}  {DIM}({version}){RESET}"),
        VersionProbe::NoVersion => bin_path.to_string(),
        VersionProbe::NotStarted(error) => {
            format!("{bin_path}  {YELLOW}(version probe could not be started: {error}){RESET}")
        }
    }
}

/// How long the `--version` probe may run before the child is killed.
///
/// `Some(budget)` is the production rule (Node's `execFile(..., { timeout:
/// 5000 })`): SIGKILL `budget` after the spawn, keeping whatever was written.
/// `None` is a test-only seam: no deadline, wait for the child to exit. It
/// exists so the tests that assert *capture* are decided by the child's own end
/// rather than by a race between a saturated host's scheduler and this clock;
/// the kill arm keeps the production 5 s (`binary_version_kills_a_probe_that_
/// never_exits`).
fn probe_budget() -> Option<Duration> {
    #[cfg(test)]
    if let Some(override_budget) = *PROBE_BUDGET_OVERRIDE.lock().unwrap() {
        return override_budget;
    }
    Some(Duration::from_secs(5))
}

/// Test-only override for [`probe_budget`]: `None` = not overridden (production
/// 5 s), `Some(None)` = no deadline, `Some(Some(d))` = a `d` deadline. Read per
/// loop iteration, so a test can arm the deadline itself (see the partial-output
/// test) once its fixture has provably written.
#[cfg(test)]
static PROBE_BUDGET_OVERRIDE: std::sync::Mutex<Option<Option<Duration>>> =
    std::sync::Mutex::new(None);

/// Sets [`PROBE_BUDGET_OVERRIDE`] and restores it on drop, so a panicking test
/// cannot leak "no deadline" into the rest of the binary.
#[cfg(all(test, unix))]
struct ProbeBudgetGuard;

#[cfg(all(test, unix))]
impl ProbeBudgetGuard {
    fn set(budget: Option<Duration>) -> Self {
        *PROBE_BUDGET_OVERRIDE.lock().unwrap() = Some(budget);
        ProbeBudgetGuard
    }
}

#[cfg(all(test, unix))]
impl Drop for ProbeBudgetGuard {
    fn drop(&mut self) {
        *PROBE_BUDGET_OVERRIDE.lock().unwrap() = None;
    }
}

/// `getBinaryVersion(binPath)` — run `<bin> --version` with a 5s timeout and
/// pick the first plausible version line from stdout+stderr.
async fn get_binary_version(bin_path: &str) -> VersionProbe {
    // Node's `execFile(..., { timeout: 5000 })` kills the child at the
    // deadline (SIGTERM) but still resolves with the output accumulated so
    // far — some binaries, like the GUI sidecar, print one line and never
    // exit. So: spawn with piped stdio, drain the pipes on background tasks
    // (preserving partial output), and on timeout kill + reap the child.
    let mut child = match tokio::process::Command::new(bin_path)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        // A child that could not be started is not a binary without a version.
        Err(error) => return VersionProbe::NotStarted(error.to_string()),
    };
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return VersionProbe::NotStarted("the probe's pipes are not piped".to_string());
    };
    let out_task = tokio::spawn(async move {
        let mut buf: Vec<u8> = Vec::new();
        let mut stdout = stdout;
        let _ = tokio::io::copy(&mut stdout, &mut buf).await;
        buf
    });
    let err_task = tokio::spawn(async move {
        let mut buf: Vec<u8> = Vec::new();
        let mut stderr = stderr;
        let _ = tokio::io::copy(&mut stderr, &mut buf).await;
        buf
    });

    // Poll exit; at the deadline kill + reap (SIGKILL vs Node's SIGTERM —
    // output is already captured either way, so this only tightens cleanup).
    let started = std::time::Instant::now();
    loop {
        if let Some(budget) = probe_budget() {
            if started.elapsed() >= budget {
                let _ = child.kill().await;
                let _ = child.wait().await; // reap; closes pipes → readers finish
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        if child.try_wait().ok().flatten().is_some() {
            break;
        }
    }
    let (Ok(out_buf), Ok(err_buf)) = (out_task.await, err_task.await) else {
        return VersionProbe::NoVersion;
    };

    let mut candidates: Vec<String> = String::from_utf8_lossy(&out_buf)
        .trim()
        .split('\n')
        .map(str::to_string)
        .collect();
    candidates.extend(
        String::from_utf8_lossy(&err_buf)
            .trim()
            .split('\n')
            .map(str::to_string),
    );
    match candidates
        .into_iter()
        .find(|line| is_version_candidate(line))
    {
        Some(version) => VersionProbe::Captured(version),
        None => VersionProbe::NoVersion,
    }
}

/// `/^\d{4}-\d{2}-\d{2}T/` — a timestamp-prefixed line.
fn starts_with_iso_datetime(line: &str) -> bool {
    let bytes = line.as_bytes();
    bytes.len() >= 11
        && bytes[0].is_ascii_digit()
        && bytes[1].is_ascii_digit()
        && bytes[2].is_ascii_digit()
        && bytes[3].is_ascii_digit()
        && bytes[4] == b'-'
        && bytes[5].is_ascii_digit()
        && bytes[6].is_ascii_digit()
        && bytes[7] == b'-'
        && bytes[8].is_ascii_digit()
        && bytes[9].is_ascii_digit()
        && bytes[10] == b'T'
}

/// `/\b(INFO|WARN|ERROR|DEBUG|TRACE)\b/` — a log-level word.
fn contains_log_level(line: &str) -> bool {
    for level in ["INFO", "WARN", "ERROR", "DEBUG", "TRACE"] {
        if line
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| w == level)
        {
            return true;
        }
    }
    false
}

fn is_version_candidate(line: &str) -> bool {
    !line.is_empty() && !starts_with_iso_datetime(line) && !contains_log_level(line)
}

// ── 2b. Agent (binary + connectivity combined) ────────────────────────────

async fn check_agent() -> CheckResult {
    let grpc_addr = grpc_addr();
    let lookup = which("future-agent").await;
    let mut lines: Vec<String> = Vec::new();

    match &lookup {
        PathLookup::Found(bin_path) => {
            let version = get_binary_version(bin_path).await;
            lines.push(render_version_line(bin_path, version));
        }
        PathLookup::NotFound => lines.push("Standalone future-agent is optional; Desktop embeds Agent, and the CLI provides `future agent`".to_string()),
        // The lookup could not run, so "future-agent is not installed" is not
        // known — and this must not read as the optional-component note.
        PathLookup::NotLookedUp(error) => lines.push(format!(
            "{YELLOW}Standalone future-agent could not be looked up on PATH ({error}){RESET}"
        )),
    }

    let client = RunClient::new(&grpc_addr);
    // `get_agent_info` is sessionless and carries the running version; asking
    // `get_state` without a session_id hits the dispatcher's session-resolution
    // gate ("session not found") even though the Agent is healthy.
    match client.get_agent_info().await {
        Ok(state) => {
            // `state.version ?? "?"`
            let version = state.get("version").and_then(Value::as_str).unwrap_or("?");
            lines.push(format!(
                "Connected to {grpc_addr}  {DIM}(v{version}){RESET}"
            ));
            CheckResult {
                name: "Agent".to_string(),
                status: Status::Ok,
                lines,
            }
        }
        Err(error) => {
            lines.push(format!("Connection check: {error}"));
            // Only "the binary is genuinely not on PATH" is the optional-host
            // case. A lookup that could not run, or a binary that is there but
            // not answering, is an issue the reader has to act on.
            if lookup == PathLookup::NotFound {
                lines.push(
                    "Open Desktop for embedded hosting, or run `future agent` explicitly".into(),
                );
                return CheckResult {
                    name: "Agent".to_string(),
                    status: Status::Warn,
                    lines,
                };
            }
            lines.push(format!(
                "{RED}Agent unavailable — open Desktop or start `future agent`; check compatibility and instance locks{RESET}"
            ));
            CheckResult {
                name: "Agent".to_string(),
                status: Status::Issue,
                lines,
            }
        }
    }
}

// ── 3. Configuration ──────────────────────────────────────────────────────

async fn check_auth_config() -> CheckResult {
    let path = auth_file_path();
    if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
        return CheckResult {
            name: "Auth config".to_string(),
            status: Status::Warn,
            lines: vec![format!(
                "{} not found — run `future auth login` or create manually",
                path.display()
            )],
        };
    }
    match tokio::fs::read_to_string(&path).await {
        Ok(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(parsed) => {
                // `Object.keys(raw).filter(k => v && typeof v === "object" && "key" in v)`
                let keys: Vec<&String> = parsed
                    .as_object()
                    .map(|obj| {
                        obj.iter()
                            .filter(|(_, v)| v.is_object() && v.get("key").is_some())
                            .map(|(k, _)| k)
                            .collect()
                    })
                    .unwrap_or_default();
                let n = keys.len();
                CheckResult {
                    name: "Auth config".to_string(),
                    status: if n > 0 { Status::Ok } else { Status::Warn },
                    lines: vec![if n > 0 {
                        format!("{} — {n} provider key(s)", path.display())
                    } else {
                        format!("{} exists but no keys configured", path.display())
                    }],
                }
            }
            Err(_) => CheckResult {
                name: "Auth config".to_string(),
                status: Status::Issue,
                lines: vec![format!("{} exists but is not valid JSON", path.display())],
            },
        },
        Err(_) => CheckResult {
            name: "Auth config".to_string(),
            status: Status::Issue,
            lines: vec![format!("{} exists but is not valid JSON", path.display())],
        },
    }
}

async fn check_models_config() -> CheckResult {
    let path = models_file_path();
    if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
        return CheckResult {
            name: "Models config".to_string(),
            status: Status::Ok,
            lines: vec![format!(
                "{} not found (using built-in catalog)",
                path.display()
            )],
        };
    }
    match tokio::fs::read_to_string(&path).await {
        Ok(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(parsed) => {
                // `(raw.providers as Record<string, unknown>) ?? {}`
                let providers = parsed
                    .get("providers")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                // `Object.keys(providers).filter(id => id !== "future" && !isOverrideOnly(...))`
                let custom_ids: Vec<String> = providers
                    .iter()
                    .filter(|(id, config)| id.as_str() != "future" && !is_override_only(config))
                    .map(|(id, _)| id.clone())
                    .collect();
                CheckResult {
                    name: "Models config".to_string(),
                    status: Status::Ok,
                    lines: vec![
                        format!("{} exists", path.display()),
                        if !custom_ids.is_empty() {
                            format!("Custom providers: {}", custom_ids.join(", "))
                        } else {
                            "No custom providers defined".to_string()
                        },
                    ],
                }
            }
            Err(_) => CheckResult {
                name: "Models config".to_string(),
                status: Status::Issue,
                lines: vec![format!("{} exists but is not valid JSON", path.display())],
            },
        },
        Err(_) => CheckResult {
            name: "Models config".to_string(),
            status: Status::Issue,
            lines: vec![format!("{} exists but is not valid JSON", path.display())],
        },
    }
}

/// `isOverrideOnly(config)` from doctor.ts — JS truthiness semantics.
fn is_override_only(config: &Value) -> bool {
    let Some(c) = config.as_object() else {
        return false;
    };
    !js_truthy(c.get("name").unwrap_or(&Value::Null))
        && !js_truthy(c.get("api").unwrap_or(&Value::Null))
        && c.get("models")
            .and_then(Value::as_array)
            .is_none_or(|a| a.is_empty())
}

/// JS truthiness for JSON values (null/false/0/""/[] are falsy).
fn js_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(_) => true,
    }
}

async fn check_settings_config() -> CheckResult {
    let path = settings_file_path();
    if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
        return CheckResult {
            name: "Agent settings".to_string(),
            status: Status::Ok,
            lines: vec![format!("{} not found (defaults apply)", path.display())],
        };
    }
    match tokio::fs::read_to_string(&path).await {
        Ok(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(_) => CheckResult {
                name: "Agent settings".to_string(),
                status: Status::Ok,
                lines: vec![format!("{} exists", path.display())],
            },
            Err(_) => CheckResult {
                name: "Agent settings".to_string(),
                status: Status::Issue,
                lines: vec![format!("{} exists but is not valid JSON", path.display())],
            },
        },
        Err(_) => CheckResult {
            name: "Agent settings".to_string(),
            status: Status::Issue,
            lines: vec![format!("{} exists but is not valid JSON", path.display())],
        },
    }
}

// ── 4. Providers ───────────────────────────────────────────────────────────

async fn check_providers() -> CheckResult {
    // `id → label`
    let mut all_providers: BTreeMap<String, String> = BTreeMap::new();

    // Collect from auth.json (missing/invalid JSON is treated as empty).
    let raw = tokio::fs::read_to_string(auth_file_path())
        .await
        .unwrap_or_default();
    let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
    if let Some(obj) = parsed.as_object() {
        for (id, v) in obj {
            if v.is_object() && v.get("key").is_some() {
                all_providers.insert(id.clone(), "[key]".to_string());
            }
        }
    }

    // Collect from models.json (custom providers).
    if let Ok(raw) = tokio::fs::read_to_string(models_file_path()).await {
        if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
            if let Some(providers) = parsed.get("providers").and_then(Value::as_object) {
                for (id, config) in providers {
                    if id == "future" || is_override_only(config) {
                        continue;
                    }
                    // `existing ? \`${existing} + custom\` : "custom"`
                    let label = match all_providers.get(id) {
                        Some(existing) => format!("{existing} + custom"),
                        None => "custom".to_string(),
                    };
                    all_providers.insert(id.clone(), label);
                }
            }
        }
    }

    if !all_providers.is_empty() {
        // `[...allProviders.entries()].sort((a, b) => a[0].localeCompare(b[0]))`
        let mut lines: Vec<String> = all_providers
            .iter()
            .map(|(id, label)| format!("  {id} {DIM}({label}){RESET}"))
            .collect();
        lines.insert(0, format!("{} provider(s) configured", all_providers.len()));
        CheckResult {
            name: "Providers".to_string(),
            status: Status::Ok,
            lines,
        }
    } else {
        CheckResult {
            name: "Providers".to_string(),
            status: Status::Warn,
            lines: vec![
                "No providers configured — run `future auth login` to get started.".to_string(),
            ],
        }
    }
}

// ── 5. Sessions ────────────────────────────────────────────────────────────

async fn check_sessions() -> CheckResult {
    // Ask the storage owner first: it, not the legacy JSONL directory, answers
    // "how many sessions does this machine have". The directory only ever held
    // the pre-database transcripts, so its absence says nothing about sessions
    // — rendering it as "no sessions created yet" made this one section print
    // two different answers on the same screen.
    let client = RunClient::new(&grpc_addr());
    let health = client.storage_health().await;
    let known_count = health
        .as_ref()
        .ok()
        .and_then(|data| data["sessions"].as_u64());

    let mut lines: Vec<String> = Vec::new();
    let sessions_dir = sessions_dir_path();

    if tokio::fs::metadata(&sessions_dir).await.is_ok() {
        match tokio::fs::read_dir(&sessions_dir).await {
            Ok(mut entries) => {
                let mut jsonl_count = 0;
                while let Ok(Some(entry)) = entries.next_entry().await {
                    if entry.file_name().to_string_lossy().ends_with(".jsonl") {
                        jsonl_count += 1;
                    }
                }
                lines.push(format!(
                    "{jsonl_count} JSONL file(s) in {}",
                    sessions_dir.display()
                ));
            }
            Err(_) => lines.push(format!("Cannot read {}", sessions_dir.display())),
        }
    } else {
        // Say what is missing and what the database says instead. Three cases,
        // because "the database was not asked" is not "the database is empty".
        let dir = sessions_dir.display();
        lines.push(match known_count {
            Some(count) if count > 0 => format!(
                "No legacy session directory ({dir} is absent); the database holds {count} \
                 session(s)"
            ),
            Some(_) => format!(
                "No session directory ({dir} is absent) and no sessions in the database yet"
            ),
            None => format!(
                "No legacy session directory ({dir} is absent); whether the database holds \
                 sessions was not verified"
            ),
        });
    }

    // Legacy JSONL file counts do not prove that a current database is readable,
    // and transport failures are not healthy.
    let status = match health {
        Ok(data) => {
            lines.push(format!(
                "{} session(s), database={}, schema={}",
                data["sessions"], data["databaseId"], data["schemaVersion"]
            ));
            let mut issue = false;
            for field in [
                "failedImports",
                "unrecoverableQueuedInputs",
                "failedRunRecoveries",
                "catalogueConflicts",
            ] {
                let count = data[field].as_u64().unwrap_or(0);
                if count > 0 {
                    issue = true;
                    lines.push(format!(
                        "{field}: {count}; original data retained for recovery"
                    ));
                }
            }
            let pending = data["pendingHistoryIndexes"].as_u64().unwrap_or(0);
            if pending > 0 {
                lines.push(format!(
                    "{pending} history index(es) will rebuild when opened"
                ));
            }
            if issue {
                Status::Issue
            } else {
                Status::Ok
            }
        }
        Err(error) => {
            lines.push(format!("Database health was not verified: {error}"));
            Status::Warn
        }
    };

    CheckResult {
        name: "Sessions".to_string(),
        status,
        lines,
    }
}

// ── 6. Skills ──────────────────────────────────────────────────────────────

async fn check_skills() -> CheckResult {
    let mut lines: Vec<String> = Vec::new();
    let installed = get_installed_skill_ids().await;
    let skills_dir = skills_dir();

    if installed.is_empty() {
        lines.push("No skills installed.".to_string());
        // `fs.existsSync(SKILLS_DIR) ? "" : \` ${C.dim}(directory not found)${C.reset}\``
        let marker = if tokio::fs::metadata(&skills_dir).await.is_ok() {
            String::new()
        } else {
            format!(" {DIM}(directory not found){RESET}")
        };
        lines.push(format!("  {}{}", skills_dir.display(), marker));
    }

    if !installed.is_empty() {
        let mut up_to_date: Vec<String> = Vec::new();
        let mut needs_update: Vec<String> = Vec::new();

        // `try { const platformUrl = await getPlatformUrl(); const allSkills =
        //      await fetchSkills(platformUrl); ... } catch { /* offline */ }`
        let catalog_result: Result<HashMap<String, crate::commands::skills::SkillInfo>, String> =
            async {
                let platform_url = get_platform_url(None).await;
                let all = fetch_skills(&platform_url).await?;
                Ok(all.into_iter().map(|s| (s.id.clone(), s)).collect())
            }
            .await;

        let mut ids: Vec<&String> = installed.iter().collect();
        ids.sort();

        match catalog_result {
            Ok(catalog) => {
                for id in ids {
                    let skill = catalog.get(id);
                    let local_ver =
                        read_skill_md_version(&skills_dir.join(id).join("SKILL.md")).await;
                    // `if (localVer && skill?.latest_version && localVer !== skill.latest_version)`
                    let latest = skill.and_then(|s| s.latest_version.clone());
                    match (local_ver.as_deref(), latest) {
                        // Same verdict `future skills update` acts on: an entry
                        // that is *not newer* than what is installed is not an
                        // update, however the two version strings compare. A
                        // pair that is not full SemVer is not an update either,
                        // which is also why the updater leaves it installed.
                        (Some(local), Some(latest))
                            if future_agent::skills::manager::is_newer(&latest, local) =>
                        {
                            needs_update.push(format!("{id}: {local} {DIM}→{RESET} {latest}"));
                            continue;
                        }
                        _ => {}
                    }
                    let ver = local_ver.map(|v| format!(" (v{v})")).unwrap_or_default();
                    up_to_date.push(format!("{id}{ver}"));
                }
            }
            Err(_) => {
                // Offline — all up-to-date without version comparison.
                for id in ids {
                    let local_ver =
                        read_skill_md_version(&skills_dir.join(id).join("SKILL.md")).await;
                    let ver = local_ver.map(|v| format!(" (v{v})")).unwrap_or_default();
                    up_to_date.push(format!("{id}{ver}"));
                }
            }
        }

        if !up_to_date.is_empty() {
            lines.push(format!("  Up to date: {}", up_to_date.join(", ")));
        }
        if !needs_update.is_empty() {
            lines.push(format!("  Updates available: {}", needs_update.join(", ")));
            lines.push(format!(
                "  Run {BOLD}future skills update{RESET} to upgrade"
            ));
        }
    }

    CheckResult {
        name: "Skills".to_string(),
        status: if installed.is_empty() {
            Status::Warn
        } else {
            Status::Ok
        },
        lines,
    }
}

// ── Output ─────────────────────────────────────────────────────────────────

fn print_results(results: &[CheckResult], out: &Output) {
    for r in results {
        // `console.log(\`${icon(r.status)} ${colorName(r.status, r.name)}\`)`
        // — note the space between icon and name.
        out.log(&format!(
            "{} {}",
            icon(r.status),
            color_name(r.status, &r.name)
        ));
        for line in &r.lines {
            out.log(&format!("      {line}"));
        }
        out.log("");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::Output;
    use crate::test_env::EnvGuard;
    use std::ffi::OsString;

    /// Isolated HOME + empty PATH + unreachable gRPC address.
    fn isolate_env() -> EnvGuard {
        let dir = tempfile::tempdir().unwrap();
        EnvGuard::set(&[
            ("HOME", dir.path().as_os_str().to_owned()),
            ("PATH", dir.path().join("empty-bin").into_os_string()),
            ("FUTURE_AGENT_GRPC_ADDR", OsString::from("127.0.0.1:1")),
        ])
    }

    async fn run_doctor() -> (i32, String, String) {
        let (out, cap) = Output::memory();
        let result = doctor(&[], &out).await;
        let code = if result.is_ok() { 0 } else { 1 };
        let stdout = String::from_utf8(cap.out.lock().unwrap().clone()).unwrap();
        let stderr = String::from_utf8(cap.err.lock().unwrap().clone()).unwrap();
        (code, stdout, stderr)
    }

    /// The remedy line follows the probe's own diagnostic instead of assuming
    /// Bubblewrap is missing: a machine with an installed-but-old Bubblewrap
    /// must not be told to install the package it already has.
    #[test]
    fn sandbox_remedy_follows_the_diagnostic_code() {
        let old = sandbox_remedy("version_too_old");
        assert!(old.contains("required protection"), "{old}");
        assert!(!old.contains("Install system Bubblewrap"), "{old}");

        let missing = sandbox_remedy("binary_missing");
        assert!(missing.contains("Install system Bubblewrap"), "{missing}");
        assert!(missing.contains("WSL is unsupported"), "{missing}");

        // The user-namespace remedy names the AppArmor restriction used by
        // Ubuntu 24.04 defaults, not just "enable them".
        let userns = sandbox_remedy("user_namespace_disabled");
        assert!(userns.contains("/etc/apparmor.d/bwrap"), "{userns}");
        assert!(
            userns.contains("kernel.apparmor_restrict_unprivileged_userns=0"),
            "{userns}"
        );

        // Every remaining probe code gets its own next step, and none of them
        // is the install hint that only fits `binary_missing`.
        for code in [
            "path_rejected",
            "binary_invalid",
            "version_unreadable",
            "required_feature_missing",
            "user_namespace_disabled",
            "proc_mount_restricted",
            "probe_timeout",
            "probe_failed",
            "binary_identity_changed",
        ] {
            let remedy = sandbox_remedy(code);
            assert!(!remedy.is_empty(), "{code}");
            assert!(
                !remedy.contains("Install system Bubblewrap"),
                "{code}: {remedy}"
            );
        }
        // An unknown code (a newer Desktop's diagnostic) still says something
        // actionable rather than promising isolation that is not there.
        assert!(sandbox_remedy("something_new").contains("without OS isolation"));
    }

    /// `--json` is the parseable report: one object, no ANSI, and the counts a
    /// caller can branch on instead of counting coloured lines.
    #[tokio::test]
    async fn json_reports_the_same_checks_as_an_object() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let (out, captured) = Output::memory();
        doctor(&["--json".to_string()], &out).await.unwrap();
        let text = String::from_utf8(captured.out.lock().unwrap().clone()).unwrap();
        assert!(
            !text.contains('\x1b'),
            "no ANSI in the machine form: {text}"
        );
        let report: serde_json::Value = serde_json::from_str(&text).expect("valid JSON");
        assert!(report["counts"]["ok"].is_number(), "{text}");
        assert!(report["counts"]["warn"].is_number(), "{text}");
        let checks = report["checks"].as_array().expect("checks array");
        assert!(checks.len() >= 10, "every check is reported: {text}");
        assert!(
            checks
                .iter()
                .all(|check| check["name"].is_string() && check["status"].is_string()),
            "{text}"
        );
    }

    /// `--strict` is opt-in: the default exit code must stay 0, because the
    /// release packaging probe and the CLI harness both run `future doctor`.
    #[tokio::test]
    async fn strict_turns_a_warning_into_a_failure() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let (out, _captured) = Output::memory();
        // The temp home has no login and no agent: there are warnings to find.
        let default = doctor(&[], &out).await;
        assert!(default.is_ok(), "a warning is not a failure by default");

        let (out, _captured) = Output::memory();
        let strict = doctor(&["--strict".to_string()], &out).await;
        assert!(
            strict.is_err(),
            "--strict must refuse to report a clean machine when warnings exist"
        );
    }

    #[tokio::test]
    async fn doctor_clean_environment_output() {
        let _guard = crate::test_env::lock_env().await;
        let _env = isolate_env();
        let (code, stdout, stderr) = run_doctor().await;
        assert_eq!(code, 0);
        assert_eq!(stderr, "");

        // Header + all 12 check sections present.
        assert!(stdout.starts_with("\u{1b}[1mFuture Doctor\u{1b}[0m — checking environment...\n"));
        assert!(stdout.contains("Not logged in — run `future auth login`"));
        #[cfg(not(windows))]
        {
            // Empty PATH removes `which` on Unix, so lookup itself fails.
            assert!(stdout.contains("Standalone future-agent could not be looked up on PATH"));
            for name in ["future", "future-tui", "future-desktop", "future-channel"] {
                assert!(
                    stdout.contains(&format!("{name} could not be looked up on PATH")),
                    "{stdout}"
                );
            }
            assert!(stdout.contains("Agent unavailable — open Desktop or start `future agent`"));
            assert!(stdout.contains("[!!]"), "{stdout}");
        }
        #[cfg(windows)]
        {
            // Windows searches System32 for where.exe even with an empty PATH;
            // lookup succeeds and reports that the optional binaries are absent.
            assert!(
                stdout.contains("Standalone future-agent is optional"),
                "{stdout}"
            );
            for name in ["future", "future-tui", "future-desktop", "future-channel"] {
                assert!(
                    stdout.contains(&format!("{name} not found on PATH")),
                    "{stdout}"
                );
            }
            assert!(
                stdout.contains(
                    "Open Desktop for embedded hosting, or run `future agent` explicitly"
                ),
                "{stdout}"
            );
            assert!(
                !stdout.contains("could not be looked up on PATH"),
                "{stdout}"
            );
        }
        assert!(stdout.contains("Auth config"));
        assert!(stdout.contains("not found — run `future auth login` or create manually"));
        assert!(stdout.contains("Models config"));
        assert!(stdout.contains("(using built-in catalog)"));
        assert!(stdout.contains("Agent settings"));
        assert!(stdout.contains("(defaults apply)"));
        assert!(stdout.contains("No providers configured"));
        // Neither the database nor a JSONL directory: the section may say the
        // directory is absent, but it must not answer "how many sessions" with
        // "none" from that absence alone.
        assert!(
            stdout.contains("whether the database holds sessions was not verified"),
            "{stdout}"
        );
        assert!(
            !stdout.contains("no sessions created")
                && !stdout.contains("no sessions in the database"),
            "{stdout}"
        );
        assert!(stdout.contains("No skills installed."));
        assert!(stdout.contains("(directory not found)"));
        // Warns exist → no "All checks passed."
        assert!(!stdout.contains("All checks passed."));
    }

    /// The Sessions section used to answer "are there sessions?" twice: once
    /// from the absence of the legacy JSONL directory ("no sessions created
    /// yet") and once from the storage owner (135). Whichever line the reader
    /// believed, one of them was wrong. The count now comes from the database
    /// alone, and a missing directory is reported as a missing directory.
    #[tokio::test]
    async fn session_count_comes_from_the_database_not_the_directory() {
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().unwrap();
        let mut agent = crate::test_server::MockAgent::default();
        agent.responses.insert(
            "get_storage_health".into(),
            serde_json::json!({
                "databaseId":"mock-db","restoreGeneration":"mock-restore",
                "schemaVersion":future_rpc::connection::AGENT_STORAGE_SCHEMA_VERSION,
                "sessions":135,"deletedSessions":0,"failedImports":0,
                "unrecoverableQueuedInputs":0,"pendingQueuedInputs":0,
                "pendingHistoryIndexes":0,"catalogueConflicts":0,
            })
            .to_string(),
        );
        let addr = crate::test_server::spawn_mock(agent).await;
        let _env = EnvGuard::set(&[
            ("HOME", dir.path().as_os_str().to_owned()),
            ("PATH", dir.path().join("empty-bin").into_os_string()),
            ("FUTURE_AGENT_GRPC_ADDR", OsString::from(addr)),
        ]);
        // No `sessions/` directory exists under this HOME: the only thing that
        // knows the session count is the database.
        assert!(!sessions_dir_path().exists());

        let (code, stdout, stderr) = run_doctor().await;
        assert_eq!(code, 0, "{stderr}");
        // One answer for "how many sessions": the storage owner's.
        assert!(stdout.contains("135 session(s), database="), "{stdout}");
        // And the absent directory is explained against that count, not instead
        // of it.
        assert!(
            stdout.contains("the database holds 135 session(s)"),
            "{stdout}"
        );
        // The two ways of claiming "no sessions" that the absence must never
        // produce on a machine that has them.
        assert!(!stdout.contains("no sessions created"), "{stdout}");
        assert!(!stdout.contains("no sessions in the database"), "{stdout}");
    }

    /// The fourth combination: the database was asked and reports **zero**
    /// sessions, with the legacy directory absent. That is a machine nobody has
    /// used yet, and it must read as such — not as the "135" above and not as
    /// the unverified case below, which are different sentences on purpose.
    #[tokio::test]
    async fn zero_sessions_in_the_database_is_its_own_answer() {
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().unwrap();
        let mut agent = crate::test_server::MockAgent::default();
        agent.responses.insert(
            "get_storage_health".into(),
            serde_json::json!({
                "databaseId":"mock-db","restoreGeneration":"mock-restore",
                "schemaVersion":future_rpc::connection::AGENT_STORAGE_SCHEMA_VERSION,
                "sessions":0,"deletedSessions":0,"failedImports":0,
                "unrecoverableQueuedInputs":0,"pendingQueuedInputs":0,
                "pendingHistoryIndexes":0,"catalogueConflicts":0,
            })
            .to_string(),
        );
        let addr = crate::test_server::spawn_mock(agent).await;
        let _env = EnvGuard::set(&[
            ("HOME", dir.path().as_os_str().to_owned()),
            ("PATH", dir.path().join("empty-bin").into_os_string()),
            ("FUTURE_AGENT_GRPC_ADDR", OsString::from(addr)),
        ]);
        assert!(!sessions_dir_path().exists());

        let (_, stdout, _) = run_doctor().await;
        assert!(
            stdout.contains("No session directory")
                && stdout.contains("no sessions in the database"),
            "an empty database and an unreachable one must not share a sentence: {stdout}"
        );
        // The unverified sentence ("was not verified") belongs to the health
        // failure case only.
        assert!(
            !stdout.contains("was not verified"),
            "the database answered, so nothing is unverified: {stdout}"
        );
    }

    /// Database health that reports damage is an **issue**, not a warning: the
    /// rows are retained for recovery, so the section has to name each counter
    /// and the rebuild that is already scheduled, or the user is told "okay"
    /// about data the agent is still trying to save.
    #[tokio::test]
    async fn storage_damage_is_an_issue_that_names_every_counter() {
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().unwrap();
        let mut agent = crate::test_server::MockAgent::default();
        agent.responses.insert(
            "get_storage_health".into(),
            serde_json::json!({
                "databaseId":"mock-db","restoreGeneration":"mock-restore",
                "schemaVersion":future_rpc::connection::AGENT_STORAGE_SCHEMA_VERSION,
                "sessions":3,"deletedSessions":0,"failedImports":2,
                "unrecoverableQueuedInputs":0,"pendingQueuedInputs":0,
                "pendingHistoryIndexes":4,"catalogueConflicts":1,
            })
            .to_string(),
        );
        let addr = crate::test_server::spawn_mock(agent).await;
        let _env = EnvGuard::set(&[
            ("HOME", dir.path().as_os_str().to_owned()),
            ("PATH", dir.path().join("empty-bin").into_os_string()),
            ("FUTURE_AGENT_GRPC_ADDR", OsString::from(addr)),
        ]);

        let (_, stdout, _) = run_doctor().await;
        // Each non-zero counter, with the count the agent reported.
        for line in [
            "failedImports: 2; original data retained for recovery",
            "catalogueConflicts: 1; original data retained for recovery",
            "4 history index(es) will rebuild when opened",
        ] {
            assert!(stdout.contains(line), "missing {line:?} in {stdout}");
        }
        // A zero counter is not a finding: naming it would make every healthy
        // machine read as damaged.
        assert!(
            !stdout.contains("unrecoverableQueuedInputs"),
            "zero counters stay silent: {stdout}"
        );
        // Damaged storage is the section's `[!!]` marker, and the run as a whole
        // cannot claim everything is fine.
        assert!(
            stdout.contains("[!!] Sessions")
                || stdout.contains("Sessions") && stdout.contains("!!"),
            "an issue, not a warning: {stdout}"
        );
        assert!(!stdout.contains("All checks passed."), "{stdout}");

        let (out, cap) = Output::memory();
        doctor(&["--json".to_string()], &out)
            .await
            .expect("a diagnosed issue is still a successful report");
        let printed = String::from_utf8(cap.out.lock().unwrap().clone()).unwrap();
        let report: serde_json::Value = serde_json::from_str(&printed).expect("one JSON report");
        let sessions = report["checks"]
            .as_array()
            .and_then(|checks| checks.iter().find(|check| check["name"] == "Sessions"))
            .unwrap_or_else(|| panic!("Sessions check missing: {report}"));
        assert_eq!(sessions["status"], "issue", "{sessions}");
        assert!(
            report["counts"]["issue"].as_u64().unwrap_or(0) >= 1,
            "{report}"
        );
    }

    /// The other half of the lookup contract (the test above): with a lookup
    /// that *runs* and reports no match, the components read as absent, and an
    /// absent optional component stays a warning — no issue is invented for it.
    #[cfg(unix)]
    #[tokio::test]
    async fn doctor_reports_components_not_found_when_the_lookup_runs() {
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        tokio::fs::create_dir_all(&bin).await.unwrap();
        let which = bin.join("which");
        tokio::fs::write(&which, "#!/bin/sh\nexit 1\n")
            .await
            .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&which, std::fs::Permissions::from_mode(0o755))
                .await
                .unwrap();
        }
        let _env = EnvGuard::set(&[
            ("HOME", dir.path().as_os_str().to_owned()),
            ("PATH", bin.as_os_str().to_owned()),
            ("FUTURE_AGENT_GRPC_ADDR", OsString::from("127.0.0.1:1")),
        ]);

        let (code, stdout, _) = run_doctor().await;
        assert_eq!(code, 0);
        assert!(
            stdout.contains("future not found on PATH — run `make install`"),
            "{stdout}"
        );
        assert!(stdout.contains("future-tui not found on PATH"), "{stdout}");
        assert!(
            stdout.contains("Standalone future-agent is optional"),
            "{stdout}"
        );
        assert!(
            stdout.contains("Open Desktop for embedded hosting, or run `future agent` explicitly"),
            "{stdout}"
        );
        assert!(
            !stdout.contains("[!!]"),
            "a component that is genuinely absent is not an issue: {stdout}"
        );
    }

    // The fake `future-agent` is a `#!/bin/sh` script: Windows can neither
    // resolve it through PATHEXT nor execute it. Windows binary discovery is
    // covered by the environment tests above.
    #[cfg(unix)]
    #[tokio::test]
    async fn doctor_detects_agent_binary_not_running_as_issue() {
        let _guard = crate::test_env::lock_env().await;
        // Isolate HOME + gRPC address. PATH is the fake bin directory plus the
        // system directories that hold `which` — NOT the whole host PATH: this
        // test's only probe must be its own fixture, so that the capture seam
        // below cannot make the doctor wait on some unrelated host binary.
        let dir = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(&[
            ("HOME", dir.path().as_os_str().to_owned()),
            ("FUTURE_AGENT_GRPC_ADDR", OsString::from("127.0.0.1:1")),
        ]);
        // Put a fake future-agent FIRST on PATH that answers --version.
        let bin_dir = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join("fake-bin");
        tokio::fs::create_dir_all(&bin_dir).await.unwrap();
        let agent = bin_dir.join("future-agent");
        tokio::fs::write(&agent, "#!/bin/sh\necho \"future-agent v0.0.1\"\n")
            .await
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755))
                .await
                .unwrap();
        }
        let _path = EnvGuard::set(&[(
            "PATH",
            std::env::join_paths([
                bin_dir.as_path(),
                std::path::Path::new("/usr/bin"),
                std::path::Path::new("/bin"),
            ])
            .unwrap(),
        )]);

        // No deadline: the fixture's line is captured because the child ends,
        // not because a starved host managed to run it inside 5 s. The kill arm
        // keeps the production budget (`binary_version_kills_a_probe_that_
        // never_exits`).
        let _budget = ProbeBudgetGuard::set(None);
        let (code, stdout, _) = run_doctor().await;
        assert_eq!(code, 0);
        assert!(
            stdout.contains("[!!]"),
            "expected an issue section: {stdout}"
        );
        assert!(stdout.contains("Agent unavailable — open Desktop or start `future agent`"));
        // Version captured from the fake binary's --version output.
        assert!(stdout.contains("v0.0.1"), "stdout: {stdout}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn doctor_captures_partial_version_from_hanging_binary() {
        // execFile-parity: a binary that prints one line then never exits
        // (like the GUI sidecar when the agent is reachable) must still
        // contribute its line — the timeout keeps partial output and kills the
        // child rather than dropping everything.
        //
        // The fixture signals (by touching `written.txt`) that its line is in
        // the pipe, and only then does the test let the probe's deadline fire:
        // the kill provably happens after the write, instead of racing a
        // saturated host's scheduler against a wall-clock budget.
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(&[
            ("HOME", dir.path().as_os_str().to_owned()),
            ("FUTURE_AGENT_GRPC_ADDR", OsString::from("127.0.0.1:1")),
        ]);
        let bin_dir = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join("fake-bin");
        tokio::fs::create_dir_all(&bin_dir).await.unwrap();
        let written = dir.path().join("written.txt");
        let desktop = bin_dir.join("future-desktop");
        // The hang only has to outlast the probe: the armer below hands the
        // probe a zero budget as soon as the marker appears, so what this sleep
        // buys is "the child is still there when the deadline fires". Thirty
        // seconds made the test wait for the grandchild's own exit and put this
        // crate's `--lib` gate over the 120 s a supervisor run allows; eight
        // still cannot elapse before the deadline it is there to lose against.
        tokio::fs::write(
            &desktop,
            format!(
                "#!/bin/sh\necho \"FutureOS: agent already reachable at 127.0.0.1:50051\"\ntouch '{}'\nsleep 8\n",
                written.display()
            ),
        )
        .await
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&desktop, std::fs::Permissions::from_mode(0o755))
                .await
                .unwrap();
        }
        let _path = EnvGuard::set(&[(
            "PATH",
            std::env::join_paths([
                bin_dir.as_path(),
                std::path::Path::new("/usr/bin"),
                std::path::Path::new("/bin"),
            ])
            .unwrap(),
        )]);

        // Wait for the fixture's write, then let the probe's own SIGKILL arm
        // fire (a zero budget = "the deadline has passed").
        //
        // The arming is proof-carrying: the marker is written by the fixture
        // *after* its line is in the pipe, so arming off the marker means the
        // deadline can only fire after the write. The bound exists so a fixture
        // that never writes cannot hang the wait; when it expires the probe is
        // left on its own budget (no deadline — it waits for the child to end)
        // and the assertion below reports what the probe actually captured.
        // Arming unconditionally on expiry hands the "the deadline has passed"
        // budget to whatever probe is in flight — including one whose child has
        // not written, or has not even started — so the product kills the child
        // before its line reaches the pipe and the test reads a bare path while
        // the product behaved correctly (F-CLI-4 item b).
        let _budget = ProbeBudgetGuard::set(None);
        let arm = tokio::spawn(async move {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while !written.exists() && std::time::Instant::now() < deadline {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            let marker_seen = written.exists();
            if marker_seen {
                *PROBE_BUDGET_OVERRIDE.lock().unwrap() = Some(Some(Duration::ZERO));
            }
            marker_seen
        });

        let (code, stdout, _) = run_doctor().await;
        let fixture_wrote = arm.await.expect("the deadline armer finished");
        assert_eq!(code, 0);
        assert!(
            stdout.contains("(FutureOS: agent already reachable at 127.0.0.1:50051)"),
            "expected partial --version output to survive the timeout (fixture wrote: {fixture_wrote}): {stdout}"
        );
    }

    /// A probe that could not be started is not a binary without a version.
    /// The two used to be the same `None`, which is why a transient failure to
    /// run the probe read as "this binary prints no version".
    #[tokio::test]
    async fn a_probe_that_cannot_be_started_is_reported_as_such() {
        let probe = get_binary_version("/no/such/binary-for-the-version-probe").await;
        // One `assert!` rather than a `match` whose failure arm is a line no
        // passing run can reach: the arm's `panic!` would be an unmeasurable
        // statement sitting in the measured crate.
        assert!(
            matches!(&probe, VersionProbe::NotStarted(error) if !error.is_empty()),
            "a missing executable is not a probe without output: {probe:?}"
        );
        let line = render_version_line(
            "/no/such/binary-for-the-version-probe",
            VersionProbe::NotStarted("No such file or directory".to_string()),
        );
        assert!(
            line.contains("version probe could not be started"),
            "{line}"
        );
    }

    /// The third outcome of the same contract: a probe that *ran* and produced
    /// no plausible version renders as the bare path — no empty parentheses, no
    /// "(version probe could not be started)". The component rendering goes
    /// through this arm whenever `get_binary_version` returns `NoVersion`, and
    /// the arm had no test of its own.
    #[test]
    fn a_probe_that_found_no_version_renders_the_bare_path() {
        assert_eq!(
            render_version_line("/opt/future-agent", VersionProbe::NoVersion),
            "/opt/future-agent"
        );
    }

    #[tokio::test]
    async fn doctor_reports_configured_providers() {
        let _guard = crate::test_env::lock_env().await;
        let _env = isolate_env();
        // auth.json with a future key → Login ok + provider listed.
        let home = std::env::var("HOME").unwrap();
        let auth_path = std::path::Path::new(&home)
            .join(".future")
            .join("agent")
            .join("auth.json");
        tokio::fs::create_dir_all(auth_path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(
            &auth_path,
            serde_json::to_string_pretty(&serde_json::json!({
                "future": { "key": "k", "base_url": "https://x/api" },
                "openai": { "key": "sk-..." }
            }))
            .unwrap(),
        )
        .await
        .unwrap();

        let (code, stdout, _) = run_doctor().await;
        assert_eq!(code, 0);
        assert!(stdout.contains("Logged in to https://x"));
        assert!(stdout.contains("2 provider(s) configured"));
        // Provider rows carry dim-wrapped labels, e.g. `  future \x1b[2m([key])\x1b[0m`.
        assert!(
            stdout.contains("future \u{1b}[2m([key])\u{1b}[0m"),
            "stdout: {stdout}"
        );
        assert!(stdout.contains("openai \u{1b}[2m([key])\u{1b}[0m"));
        // Auth config ok.
        assert!(stdout.contains("2 provider key(s)"));
    }

    #[tokio::test]
    async fn version_line_filters() {
        assert!(is_version_candidate("future-agent 0.0.1"));
        assert!(is_version_candidate("v1.2.3"));
        assert!(!is_version_candidate(""));
        assert!(!is_version_candidate("2026-08-06T12:00:00 INFO hello"));
        assert!(!is_version_candidate("INFO: starting"));
        assert!(!is_version_candidate("ERROR boom"));
        assert!(is_version_candidate("future 0.0.1568-479c8fee+local"));
    }

    // ── Full-house + remaining branches ─────────────────────────────

    /// Write a file under the isolated HOME's agent dir.
    async fn write_agent_file(rel: &str, body: &str) {
        let path = agent_dir().join(rel);
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&path, body).await.unwrap();
    }

    #[tokio::test]
    async fn doctor_full_house_all_ok() {
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().unwrap();
        // gRPC mock: connected agent with version + two sessions.
        let mut agent = crate::test_server::MockAgent::default();
        agent
            .responses
            .insert("get_agent_info".into(), "{\"version\":\"1.2.3\"}".into());
        agent.responses.insert(
            "list_sessions".into(),
            "{\"sessions\":[{\"id\":\"s1\"},{\"id\":\"s2\"}]}".into(),
        );
        agent.responses.insert(
            "get_storage_health".into(),
            serde_json::json!({
                "databaseId":"mock-db","restoreGeneration":"mock-restore",
                "schemaVersion":future_rpc::connection::AGENT_STORAGE_SCHEMA_VERSION,
                "sessions":2,"deletedSessions":0,"failedImports":0,
                "unrecoverableQueuedInputs":0,"pendingQueuedInputs":0,
                "pendingHistoryIndexes":0,"catalogueConflicts":0,
            })
            .to_string(),
        );
        let addr = crate::test_server::spawn_mock(agent).await;
        // All five binaries resolvable on PATH (fake versions).
        let bin_dir = dir.path().join("bin");
        tokio::fs::create_dir_all(&bin_dir).await.unwrap();
        for name in [
            "future",
            "future-agent",
            "future-tui",
            "future-desktop",
            "future-channel",
        ] {
            let path = bin_dir.join(name);
            tokio::fs::write(&path, "#!/bin/sh\necho \"future v1.0.0\"\n")
                .await
                .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                    .await
                    .unwrap();
            }
        }
        // NOTE: prepend (not replace) so the `which` binary itself stays
        // resolvable — doctor shells out to it for PATH lookups.
        let mut paths = vec![bin_dir];
        if let Some(p) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&p));
        }
        let _env = EnvGuard::set(&[
            ("HOME", dir.path().as_os_str().to_owned()),
            ("PATH", std::env::join_paths(paths).unwrap()),
            ("FUTURE_AGENT_GRPC_ADDR", OsString::from(addr)),
        ]);

        // auth.json: future key WITHOUT base_url → get_platform_url fallback.
        write_agent_file(
            "auth.json",
            "{\"future\": {\"key\": \"k\"}, \"custom-p\": {\"key\": \"x\"}}",
        )
        .await;
        // models.json: a custom provider, an override-only entry, "future".
        write_agent_file(
            "models.json",
            "{\"providers\": {\
                \"custom-p\": {\"name\": \"Custom\", \"models\": [{\"id\": \"m\"}]},\
                \"override-only\": {\"models\": []},\
                \"future\": {\"name\": \"Future\"}\
            }}",
        )
        .await;
        write_agent_file("settings.json", "{}").await;
        // Sessions dir with two JSONL + one non-JSONL file.
        write_agent_file("sessions/a.jsonl", "{}\n").await;
        write_agent_file("sessions/b.jsonl", "{}\n").await;
        write_agent_file("sessions/notes.txt", "x").await;
        // Skills: one up-to-date, one needing update — catalog via HTTP mock.
        let skills = skills_dir();
        tokio::fs::create_dir_all(skills.join("future-a"))
            .await
            .unwrap();
        tokio::fs::write(
            skills.join("future-a/SKILL.md"),
            "---\nversion: 1.0.0\n---\n",
        )
        .await
        .unwrap();
        tokio::fs::create_dir_all(skills.join("future-b"))
            .await
            .unwrap();
        tokio::fs::write(
            skills.join("future-b/SKILL.md"),
            "---\nversion: 0.9.0\n---\n",
        )
        .await
        .unwrap();
        // Installed *newer* than the catalogue (a build ahead of the platform):
        // not an update, however the two version strings compare.
        tokio::fs::create_dir_all(skills.join("future-c"))
            .await
            .unwrap();
        tokio::fs::write(
            skills.join("future-c/SKILL.md"),
            "---\nversion: 4.0.0\n---\n",
        )
        .await
        .unwrap();
        let catalog = crate::test_server::spawn_http(vec![crate::test_server::HttpRoute::json(
            "/client/v1/skills",
            200,
            "{\"skills\":[\
                {\"id\":\"future-a\",\"latest_version\":\"1.0.0\"},\
                {\"id\":\"future-b\",\"latest_version\":\"2.0.0\"},\
                {\"id\":\"future-c\",\"latest_version\":\"3.0.0\"}\
            ]}",
        )])
        .await;
        // Point the platform at the catalog mock (base_url in auth.json).
        write_agent_file(
            "auth.json",
            &format!(
                "{{\"future\": {{\"key\": \"k\", \"base_url\": \"{catalog}/api\"}}, \"custom-p\": {{\"key\": \"x\"}}}}"
            ),
        )
        .await;

        let (code, stdout, stderr) = run_doctor().await;
        assert_eq!(code, 0);
        assert!(stderr.is_empty());
        // Agent connected with version.
        assert!(stdout.contains("Connected to"), "stdout: {stdout}");
        assert!(stdout.contains("(v1.2.3)"), "stdout: {stdout}");
        // Login ok with the mock platform (base_url /api stripped).
        assert!(
            stdout.contains(&format!("Logged in to {catalog}")),
            "stdout: {stdout}"
        );
        // Auth config: 2 provider keys.
        assert!(stdout.contains("2 provider key(s)"), "stdout: {stdout}");
        // Models config: custom provider listed, override-only + future hidden.
        assert!(
            stdout.contains("Custom providers: custom-p"),
            "stdout: {stdout}"
        );
        assert!(!stdout.contains("override-only"), "stdout: {stdout}");
        // Settings exists.
        assert!(stdout.contains("settings.json exists"), "stdout: {stdout}");
        // Providers: custom-p merged label, future from key.
        assert!(
            stdout.contains("2 provider(s) configured"),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("custom-p \u{1b}[2m([key] + custom)\u{1b}[0m"),
            "stdout: {stdout}"
        );
        // Sessions: 2 jsonl + agent-tracked count.
        assert!(stdout.contains("2 JSONL file(s)"), "stdout: {stdout}");
        assert!(
            stdout.contains("2 session(s), database="),
            "stdout: {stdout}"
        );
        // Skills: one up-to-date with version, one needs update, and one whose
        // installed version is ahead of the catalogue — reported as up to date,
        // never as `future-c: 4.0.0 → 3.0.0`.
        assert!(
            stdout.contains("Up to date: future-a (v1.0.0)"),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("future-c (v4.0.0)"),
            "ahead-of-catalogue skill must read as up to date: {stdout}"
        );
        assert!(
            !stdout.contains("future-c:"),
            "a downgrade must not be advertised as an update: {stdout}"
        );
        assert!(
            stdout.contains("Updates available: future-b: 0.9.0"),
            "stdout: {stdout}"
        );
        assert!(stdout.contains("future skills update"), "stdout: {stdout}");
    }

    /// A healthy Agent with a stored session used to make doctor's Agent
    /// section fail: `check_agent` sent `get_state` with no `session_id` and
    /// the dispatcher rejects an empty session id with "session not found".
    /// The check must stay green through the sessionless `get_agent_info`
    /// path; reverting it to the empty-session `get_state` call turns this red.
    #[tokio::test]
    async fn doctor_agent_section_is_ok_when_agent_runs_with_a_session() {
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().unwrap();
        let mut agent = crate::test_server::MockAgent::default();
        agent
            .responses
            .insert("get_agent_info".into(), "{\"version\":\"1.2.3\"}".into());
        // The host is running and has a conversation.
        agent.responses.insert(
            "list_sessions".into(),
            "{\"sessions\":[{\"id\":\"s1\"}]}".into(),
        );
        // Emulate the real dispatcher gate: session-scoped `get_state` with an
        // empty session_id is rejected, exactly as on a live Agent.
        agent.fail_with.insert(
            "get_state".into(),
            "session not found — pass a valid session_id (new_session creates one)".into(),
        );
        let addr = crate::test_server::spawn_mock(agent).await;
        let _env = EnvGuard::set(&[
            ("HOME", dir.path().as_os_str().to_owned()),
            ("PATH", dir.path().join("empty-bin").into_os_string()),
            ("FUTURE_AGENT_GRPC_ADDR", OsString::from(addr.clone())),
        ]);

        let (code, stdout, _) = run_doctor().await;
        assert_eq!(code, 0);
        let plain = strip_ansi(&stdout);
        let agent_section = plain
            .split("\n\n")
            .find(|block| {
                block.lines().next().is_some_and(|line| {
                    line.trim().ends_with(" Agent") && line.trim().starts_with('[')
                })
            })
            .unwrap_or_else(|| panic!("Agent section missing in output:\n{plain}"));
        assert!(
            agent_section.starts_with("[ok] Agent"),
            "Agent section must be ok: {agent_section}"
        );
        assert!(
            agent_section.contains(&format!("Connected to {addr}"))
                && agent_section.contains("(v1.2.3)"),
            "Agent section must report the connected version: {agent_section}"
        );
        assert!(
            !plain.contains("session not found"),
            "doctor must not print the session gate error:\n{plain}"
        );
    }

    fn strip_ansi(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\u{1b}' && chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if next == 'm' {
                        break;
                    }
                }
                continue;
            }
            out.push(ch);
        }
        out
    }

    #[tokio::test]
    async fn doctor_config_issue_variants() {
        let _guard = crate::test_env::lock_env().await;
        let _env = isolate_env();
        // auth.json invalid JSON → Issue; models.json invalid → Issue;
        // settings.json invalid → Issue.
        write_agent_file("auth.json", "{bad").await;
        write_agent_file("models.json", "{bad").await;
        write_agent_file("settings.json", "{bad").await;
        let (_, stdout, _) = run_doctor().await;
        assert_eq!(
            stdout.matches("exists but is not valid JSON").count(),
            3,
            "stdout: {stdout}"
        );

        // auth.json exists but has no keys → Warn line.
        write_agent_file("auth.json", "{\"future\": {\"base_url\": \"https://x\"}}").await;
        write_agent_file("models.json", "{}").await;
        write_agent_file("settings.json", "{}").await;
        let (_, stdout, _) = run_doctor().await;
        assert!(
            stdout.contains("exists but no keys configured"),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("No custom providers defined"),
            "stdout: {stdout}"
        );
    }

    #[tokio::test]
    async fn doctor_skills_catalog_match_mismatch_and_provider_edge() {
        let _guard = crate::test_env::lock_env().await;
        let _env = isolate_env();
        // Platform mock serving the skills catalog.
        let base = crate::test_server::spawn_http(vec![crate::test_server::HttpRoute::json(
            "/client/v1/skills",
            200,
            r#"{"skills":[{"id":"same","latest_version":"1.0.0"},{"id":"older","latest_version":"2.0.0"},{"id":"noversion"}]}"#,
        )])
        .await;
        // auth.json: future key + base_url → platform mock; a non-object
        // provider entry is skipped by the providers check.
        let auth = auth_file_path();
        tokio::fs::create_dir_all(auth.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(
            &auth,
            serde_json::json!({
                "future": {"key": "k", "base_url": base},
                "weird-provider": "not-an-object",
            })
            .to_string(),
        )
        .await
        .unwrap();
        // Installed skills: one version-matching, one older.
        let skills = skills_dir();
        tokio::fs::create_dir_all(skills.join("same"))
            .await
            .unwrap();
        tokio::fs::write(skills.join("same/SKILL.md"), "---\nversion: 1.0.0\n---\n")
            .await
            .unwrap();
        tokio::fs::create_dir_all(skills.join("older"))
            .await
            .unwrap();
        tokio::fs::write(skills.join("older/SKILL.md"), "---\nversion: 1.0.0\n---\n")
            .await
            .unwrap();
        // Catalog entry without a latest_version → plain up-to-date.
        tokio::fs::create_dir_all(skills.join("noversion"))
            .await
            .unwrap();
        tokio::fs::write(
            skills.join("noversion/SKILL.md"),
            "---\nversion: 3.1.0\n---\n",
        )
        .await
        .unwrap();
        let (_, stdout, _) = run_doctor().await;
        assert!(stdout.contains("same (v1.0.0)"), "stdout: {stdout}");
        assert!(stdout.contains("noversion (v3.1.0)"), "stdout: {stdout}");
        assert!(stdout.contains("older: 1.0.0"), "stdout: {stdout}");
        // The non-object provider was skipped; future counts as [key].
        assert!(stdout.contains("[key]"), "stdout: {stdout}");
    }

    #[tokio::test]
    async fn doctor_invalid_auth_json_is_tolerated_by_providers_check() {
        let _guard = crate::test_env::lock_env().await;
        let _env = isolate_env();
        let auth = auth_file_path();
        tokio::fs::create_dir_all(auth.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&auth, "{not json").await.unwrap();
        let (code, _, _) = run_doctor().await;
        assert_eq!(code, 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn doctor_component_without_version_output_falls_back() {
        let _guard = crate::test_env::lock_env().await;
        let _env = isolate_env();
        // A stub `future-agent` on PATH that prints nothing parseable → the
        // version falls back to the bare path.
        let bin_dir = std::env::var("PATH").unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();
        let stub = std::path::Path::new(&bin_dir).join("future-agent");
        std::fs::write(&stub, "#!/bin/sh\nexit 0\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (_, stdout, _) = run_doctor().await;
        assert!(stdout.contains("future-agent"), "stdout: {stdout}");
        assert!(!stdout.contains("(v"), "stdout: {stdout}");
    }

    #[tokio::test]
    async fn doctor_empty_key_is_not_logged_in() {
        let _guard = crate::test_env::lock_env().await;
        let _env = isolate_env();
        let auth = auth_file_path();
        tokio::fs::create_dir_all(auth.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&auth, r#"{"future":{"key":""}}"#)
            .await
            .unwrap();
        let (_, stdout, _) = run_doctor().await;
        assert!(stdout.contains("Not logged in"), "stdout: {stdout}");

        // A `future` entry with no `key` member at all is the other "not
        // logged in" arm (a key that is *present but blank* is the one above).
        tokio::fs::write(&auth, r#"{"future":{}}"#).await.unwrap();
        let (_, stdout, _) = run_doctor().await;
        assert!(stdout.contains("Not logged in"), "stdout: {stdout}");
    }

    /// A config path that exists but cannot be *read* is a different arm from
    /// one that holds invalid JSON: the read fails before any parse. A
    /// directory where the file belongs produces that on every platform (an
    /// unreadable mode only does so for an unprivileged POSIX user), and a
    /// sessions path that is a regular file makes `read_dir` fail while
    /// `metadata` still succeeds.
    #[tokio::test]
    async fn doctor_unreadable_config_paths_and_sessions_are_reported() {
        let _guard = crate::test_env::lock_env().await;
        let _env = isolate_env();
        for rel in ["auth.json", "models.json", "settings.json"] {
            tokio::fs::create_dir_all(agent_dir().join(rel))
                .await
                .unwrap();
        }
        let sessions = sessions_dir_path();
        tokio::fs::create_dir_all(sessions.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&sessions, "not a directory")
            .await
            .unwrap();

        let (code, stdout, _) = run_doctor().await;
        assert_eq!(code, 0);
        assert_eq!(
            stdout.matches("exists but is not valid JSON").count(),
            3,
            "all three unreadable config paths are reported: {stdout}"
        );
        assert!(
            stdout.contains("Cannot read"),
            "an unreadable sessions directory is named too: {stdout}"
        );
    }

    /// The agent binary is on PATH but nothing answers on the gRPC address:
    /// the report has to be an issue that names the binary to start.
    ///
    /// Windows half of `doctor_detects_agent_binary_not_running_as_issue`
    /// (whose fixture is a `#!/bin/sh` script): `which` runs
    /// `where future-agent.exe`, which matches on name and extension alone.
    /// Use a real Windows executable under that name: `get_binary_version`
    /// runs it, and an invalid placeholder can raise a modal compatibility
    /// error instead of failing silently on Windows.
    #[cfg(windows)]
    #[tokio::test]
    async fn doctor_reports_an_unreachable_agent_with_a_binary_on_path() {
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(&[
            ("HOME", dir.path().as_os_str().to_owned()),
            ("FUTURE_AGENT_GRPC_ADDR", OsString::from("127.0.0.1:1")),
        ]);
        let bin_dir = dir.path().join("fake-bin");
        tokio::fs::create_dir_all(&bin_dir).await.unwrap();
        let windows_dir = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("WINDIR"))
            .expect("Windows system directory");
        tokio::fs::copy(
            std::path::PathBuf::from(windows_dir).join("System32/where.exe"),
            bin_dir.join("future-agent.exe"),
        )
        .await
        .expect("copy a valid Windows executable for the PATH fixture");
        let mut paths = vec![bin_dir];
        if let Some(p) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&p));
        }
        let _path = EnvGuard::set(&[("PATH", std::env::join_paths(paths).unwrap())]);

        let (code, stdout, _) = run_doctor().await;
        assert_eq!(code, 0);
        assert!(
            stdout.contains("Agent unavailable — open Desktop or start `future agent`"),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("[!!]"),
            "an unreachable agent must be an issue, not a warning: {stdout}"
        );
    }

    #[tokio::test]
    async fn doctor_skills_offline_and_unversioned() {
        let _guard = crate::test_env::lock_env().await;
        let _env = isolate_env();
        // Point the platform at an unreachable address — deterministic
        // offline even on a networked machine (auth.json beats the default
        // URL in get_platform_url).
        let auth = auth_file_path();
        tokio::fs::create_dir_all(auth.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(
            &auth,
            r#"{"future":{"key":"k","base_url":"http://127.0.0.1:1"}}"#,
        )
        .await
        .unwrap();
        // Installed skill, no version in SKILL.md; catalog unreachable.
        let skills = skills_dir();
        tokio::fs::create_dir_all(skills.join("future-a"))
            .await
            .unwrap();
        tokio::fs::write(skills.join("future-a/SKILL.md"), "# no frontmatter\n")
            .await
            .unwrap();
        let (_, stdout, _) = run_doctor().await;
        // Offline: listed up-to-date WITHOUT a version suffix.
        assert!(
            stdout.contains("Up to date: future-a\n"),
            "stdout: {stdout}"
        );
        // Skills dir exists → no "(directory not found)" marker even though
        // installed is non-empty here (marker only in the empty branch).
        assert!(
            !stdout.contains("(directory not found)"),
            "stdout: {stdout}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn doctor_sessions_dir_unreadable() {
        let _guard = crate::test_env::lock_env().await;
        let _env = isolate_env();
        let sessions = sessions_dir_path();
        tokio::fs::create_dir_all(&sessions).await.unwrap();
        // chmod 000 → read_dir fails → "Cannot read" line.
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&sessions, std::fs::Permissions::from_mode(0o000))
            .await
            .unwrap();
        let (_, stdout, _) = run_doctor().await;
        assert!(stdout.contains("Cannot read"), "stdout: {stdout}");
        // Restore so the tempdir can be cleaned up.
        tokio::fs::set_permissions(&sessions, std::fs::Permissions::from_mode(0o755))
            .await
            .unwrap();
    }

    #[test]
    fn js_truthy_and_override_only() {
        assert!(!js_truthy(&Value::Null));
        assert!(!js_truthy(&serde_json::json!(false)));
        assert!(js_truthy(&serde_json::json!(true)));
        assert!(!js_truthy(&serde_json::json!(0)));
        assert!(js_truthy(&serde_json::json!(1.5)));
        assert!(js_truthy(&serde_json::json!(-0.5)));
        assert!(!js_truthy(&serde_json::json!("")));
        assert!(js_truthy(&serde_json::json!("x")));
        assert!(!js_truthy(&serde_json::json!([])));
        assert!(js_truthy(&serde_json::json!([1])));
        assert!(js_truthy(&serde_json::json!({})));
        // NaN-free JSON: no NaN case exists for Value::Number.

        // is_override_only: non-object → false.
        assert!(!is_override_only(&serde_json::json!(5)));
        // Empty object → override-only.
        assert!(is_override_only(&serde_json::json!({})));
        // name/api/models presence flips it.
        assert!(!is_override_only(&serde_json::json!({"name": "N"})));
        assert!(!is_override_only(&serde_json::json!({"api": "a"})));
        assert!(!is_override_only(&serde_json::json!({"models": [{}]})));
        assert!(is_override_only(&serde_json::json!({"models": []})));
    }

    // ── Remainder coverage ────────────────────────────────────────────

    #[tokio::test(flavor = "multi_thread")]
    async fn doctor_all_checks_passed() {
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().unwrap();
        // Connected agent.
        let mut agent = crate::test_server::MockAgent::default();
        agent
            .responses
            .insert("get_agent_info".into(), "{\"version\":\"1.2.3\"}".into());
        agent
            .responses
            .insert("list_sessions".into(), "{\"sessions\":[]}".into());
        // The Sessions check asks the storage owner, not the JSONL directory;
        // without this response the check is a warning and the all-clear below
        // is unreachable even on a host whose sandbox probe passes.
        agent.responses.insert(
            "get_storage_health".into(),
            serde_json::json!({
                "databaseId":"mock-db","restoreGeneration":"mock-restore",
                "schemaVersion":future_rpc::connection::AGENT_STORAGE_SCHEMA_VERSION,
                "sessions":0,"deletedSessions":0,"failedImports":0,
                "unrecoverableQueuedInputs":0,"pendingQueuedInputs":0,
                "pendingHistoryIndexes":0,"catalogueConflicts":0,
            })
            .to_string(),
        );
        let addr = crate::test_server::spawn_mock(agent).await;
        // All five binaries resolvable on PATH; prepend so the `which` binary
        // itself stays resolvable. Windows looks for `.exe` files and doctor
        // runs each one with `--version`, so use a real executable there.
        let bin_dir = dir.path().join("bin");
        tokio::fs::create_dir_all(&bin_dir).await.unwrap();
        #[cfg(windows)]
        let windows_executable = std::path::PathBuf::from(
            std::env::var_os("SystemRoot")
                .or_else(|| std::env::var_os("WINDIR"))
                .expect("Windows system directory"),
        )
        .join("System32/where.exe");
        let suffix = if cfg!(windows) { ".exe" } else { "" };
        for name in [
            "future",
            "future-agent",
            "future-tui",
            "future-desktop",
            "future-channel",
        ] {
            let path = bin_dir.join(format!("{name}{suffix}"));
            #[cfg(windows)]
            tokio::fs::copy(&windows_executable, &path)
                .await
                .expect("copy a valid Windows executable for the PATH fixture");
            #[cfg(unix)]
            tokio::fs::write(&path, "#!/bin/sh\necho \"future v1.0.0\"\n")
                .await
                .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                    .await
                    .unwrap();
            }
        }
        let mut paths = vec![bin_dir];
        if let Some(p) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&p));
        }
        let _env = EnvGuard::set(&[
            ("HOME", dir.path().as_os_str().to_owned()),
            ("PATH", std::env::join_paths(paths).unwrap()),
            ("FUTURE_AGENT_GRPC_ADDR", OsString::from(addr)),
        ]);

        // Skills: single installed skill whose version matches the catalog.
        let skills = skills_dir();
        tokio::fs::create_dir_all(skills.join("future-a"))
            .await
            .unwrap();
        tokio::fs::write(
            skills.join("future-a/SKILL.md"),
            "---\nversion: 1.0.0\n---\n",
        )
        .await
        .unwrap();
        let catalog = crate::test_server::spawn_http(vec![crate::test_server::HttpRoute::json(
            "/client/v1/skills",
            200,
            "{\"skills\":[{\"id\":\"future-a\",\"latest_version\":\"1.0.0\"}]}",
        )])
        .await;
        // auth.json: future key with the catalog base_url; a second key-only
        // provider.
        write_agent_file(
            "auth.json",
            &format!(
                "{{\"future\": {{\"key\": \"k\", \"base_url\": \"{catalog}/api\"}}, \"custom-p\": {{\"key\": \"x\"}}}}"
            ),
        )
        .await;
        // models.json: one provider that is NOT in auth.json → "custom".
        write_agent_file(
            "models.json",
            "{\"providers\": {\"models-only\": {\"name\": \"M\", \"models\": [{\"id\": \"m\"}]}}}",
        )
        .await;
        write_agent_file("settings.json", "{}").await;
        write_agent_file("sessions/a.jsonl", "{}\n").await;

        let (code, stdout, stderr) = run_doctor().await;
        assert_eq!(code, 0);
        assert!(stderr.is_empty());
        // The models-only provider gets the bare "custom" label.
        assert!(
            stdout.contains("models-only \u{1b}[2m(custom)\u{1b}[0m"),
            "stdout: {stdout}"
        );
        // The host sandbox is intentionally a real capability check. CI or a
        // container may disable namespaces even when every fixture above is
        // healthy, so only expect the all-clear when that host probe passes.
        if future_agent::sandbox::platform_sandbox_probe_product()
            .expect("sandbox probe")
            .available
        {
            assert!(stdout.contains("All checks passed."), "stdout: {stdout}");
        } else {
            assert!(stdout.contains("OS sandbox"), "stdout: {stdout}");
            assert!(stdout.contains("code="), "stdout: {stdout}");
            assert!(!stdout.contains("All checks passed."), "stdout: {stdout}");
        }
    }

    #[tokio::test]
    async fn doctor_login_platform_url_fallback_and_no_entry() {
        let _guard = crate::test_env::lock_env().await;
        let _env = isolate_env();
        // future entry WITHOUT base_url → get_platform_url fallback (no
        // network: the default constant is used).
        write_agent_file("auth.json", "{\"future\": {\"key\": \"k\"}}").await;
        let (_, stdout, _) = run_doctor().await;
        assert!(stdout.contains("Logged in to"), "stdout: {stdout}");

        // Auth file WITHOUT a future entry → not logged in.
        write_agent_file("auth.json", "{\"other\": {\"key\": \"k\"}}").await;
        let (_, stdout, _) = run_doctor().await;
        assert!(stdout.contains("Not logged in"), "stdout: {stdout}");
    }

    #[tokio::test]
    async fn doctor_config_files_with_invalid_json() {
        let _guard = crate::test_env::lock_env().await;
        let _env = isolate_env();
        write_agent_file("auth.json", "{invalid").await;
        write_agent_file("models.json", "{also invalid").await;
        write_agent_file("settings.json", "{nope").await;
        let (_, stdout, _) = run_doctor().await;
        let count = stdout.matches("exists but is not valid JSON").count();
        assert_eq!(count, 3, "stdout: {stdout}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn doctor_config_files_unreadable() {
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(&[
            ("HOME", dir.path().as_os_str().to_owned()),
            ("PATH", dir.path().join("empty-bin").into_os_string()),
            ("FUTURE_AGENT_GRPC_ADDR", OsString::from("127.0.0.1:1")),
        ]);
        use std::os::unix::fs::PermissionsExt;
        for rel in ["auth.json", "models.json", "settings.json"] {
            write_agent_file(rel, "{}").await;
            let path = dir.path().join(".future").join("agent").join(rel);
            tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000))
                .await
                .unwrap();
        }
        let (_, stdout, _) = run_doctor().await;
        let count = stdout.matches("exists but is not valid JSON").count();
        assert_eq!(count, 3, "stdout: {stdout}");
        // Restore so the tempdir cleanup succeeds.
        for rel in ["auth.json", "models.json", "settings.json"] {
            let path = dir.path().join(".future").join("agent").join(rel);
            let _ = tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).await;
        }
    }

    #[tokio::test]
    async fn doctor_skills_dir_exists_but_empty() {
        let _guard = crate::test_env::lock_env().await;
        let _env = isolate_env();
        // Empty skills dir → "No skills installed." WITHOUT the
        // "(directory not found)" marker.
        tokio::fs::create_dir_all(skills_dir()).await.unwrap();
        let (_, stdout, _) = run_doctor().await;
        assert!(stdout.contains("No skills installed."), "stdout: {stdout}");
        assert!(
            !stdout.contains("(directory not found)"),
            "stdout: {stdout}"
        );
    }

    /// A `future` entry that carries no `key` member at all: the credential is
    /// absent, so `check_login` must report the warning rather than claiming a
    /// login (the `entry.key` is `None` arm — distinct from a present-but-empty
    /// key, and from no `future` entry).
    #[tokio::test]
    async fn login_with_an_entry_that_has_no_key_member_is_a_warning() {
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(&[("FUTURE_HOME", dir.path().as_os_str().to_owned())]);
        let auth = dir.path().join("agent").join("auth.json");
        tokio::fs::create_dir_all(auth.parent().unwrap())
            .await
            .unwrap();
        // `type` is present, `key` is not.
        tokio::fs::write(&auth, r#"{"future":{"type":"api_key"}}"#)
            .await
            .unwrap();

        let result = check_login().await;
        assert_eq!(result.name, "Login");
        assert_eq!(result.status, Status::Warn, "{:?}", result.lines);
        assert!(
            result.lines[0].contains("Not logged in"),
            "{:?}",
            result.lines
        );
    }

    /// A `future` entry whose `key` is *present but empty* reads as not logged
    /// in — and it takes the same path as a missing `key` member, because the
    /// accessor drops an empty key before `check_login` sees it
    /// (`FutureAuthEntry::key` is only `Some(k)` for non-empty `k`). That is why
    /// `check_login`'s own `key.is_empty()` guard is unreachable: the value it
    /// guards against cannot come out of the accessor.
    #[tokio::test]
    async fn login_with_an_empty_key_reads_as_not_logged_in() {
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(&[("FUTURE_HOME", dir.path().as_os_str().to_owned())]);
        let auth = dir.path().join("agent").join("auth.json");
        tokio::fs::create_dir_all(auth.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&auth, r#"{"future":{"type":"api_key","key":""}}"#)
            .await
            .unwrap();

        // The accessor is the reason: an empty key is not a credential.
        let loaded = load_auth_file().await.unwrap();
        assert_eq!(get_future_auth_entry(&loaded).unwrap().key, None);

        let result = check_login().await;
        assert_eq!(result.name, "Login");
        assert_eq!(result.status, Status::Warn, "{:?}", result.lines);
        assert!(
            result.lines[0].contains("Not logged in"),
            "{:?}",
            result.lines
        );

        // One character is a credential, and the report names the platform it
        // is for — the boundary is emptiness, not length.
        tokio::fs::write(&auth, r#"{"future":{"type":"api_key","key":"k"}}"#)
            .await
            .unwrap();
        let result = check_login().await;
        assert_eq!(result.status, Status::Ok, "{:?}", result.lines);
        assert!(
            result.lines[0].starts_with("Logged in to "),
            "{:?}",
            result.lines
        );
    }

    /// `get_binary_version`'s deadline: a binary that prints nothing and never
    /// exits must be killed and reaped at the 5 s mark rather than awaited, and
    /// the command must still return (no version) instead of hanging.
    ///
    /// The elapsed time is the assertion that the *deadline* ended the call —
    /// a spawn failure would return instantly, and awaiting the child would
    /// take the script's own 30 s.
    #[cfg(any(windows, unix))]
    #[tokio::test(flavor = "multi_thread")]
    async fn binary_version_kills_a_probe_that_never_exits() {
        // Other tests in this module repoint PATH at an empty directory, and
        // PATH is process-global: hold the shared env lock and use an absolute
        // system path inside the script so neither can decide the outcome.
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().unwrap();
        #[cfg(windows)]
        let script = {
            let script = dir.path().join("hangs.cmd");
            // A `cmd` builtin busy loop, not `ping`: the probe must keep
            // *its own* pipes open, otherwise killing `cmd.exe` leaves an
            // orphaned grandchild holding them and the readers (not the
            // deadline) would decide when the call returns.
            std::fs::write(
                &script,
                "@echo off\r\nfor /l %%i in (1,1,900000000) do @rem\r\n",
            )
            .expect("write hanging script");
            script
        };
        #[cfg(unix)]
        let script = {
            use std::os::unix::fs::PermissionsExt;
            let script = dir.path().join("hangs.sh");
            // A shell BUILTIN busy loop, not `sleep`: `sleep` is an external child,
            // and killing the shell would orphan it while it still holds the pipes,
            // so the readers -- not the deadline -- would decide when the call
            // returns. (Observed on Linux as 30.003 s against a `< 25 s` assertion.)
            // Same reasoning as the `cmd` builtin loop on the Windows arm above.
            std::fs::write(&script, "#!/bin/sh\nwhile :; do :; done\n")
                .expect("write hanging script");
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
                .expect("chmod hanging script");
            script
        };

        let started = std::time::Instant::now();
        let version = get_binary_version(script.to_str().expect("utf8 path")).await;
        let elapsed = started.elapsed();

        assert_eq!(
            version,
            VersionProbe::NoVersion,
            "a silent probe has no version: {version:?}"
        );
        assert!(
            elapsed >= std::time::Duration::from_secs(4),
            "the 5 s deadline ended the probe, not an early exit: {elapsed:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(25),
            "the probe was killed at the deadline, not awaited: {elapsed:?}"
        );
    }
}
