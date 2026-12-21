//! Privacy-minimal, opt-out usage telemetry for FutureOS clients.
//!
//! Only active while the user is signed in to Future OS CN (`https://future-os.cn`),
//! enabled in settings (default on), and only one request per local day per
//! surface. Everything stays content-free: counts, fixed enums, and truncated
//! sanitized crash text.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{Datelike, Local, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Wire schema version understood by the platform endpoint.
pub const SCHEMA_VERSION: u32 = 1;
/// Production Future OS CN platform root. Test/dev environments do not report.
pub const PRODUCTION_PLATFORM_URL: &str = "https://future-os.cn";
/// Bucket width for active-time accounting (seconds).
pub const ACTIVE_BUCKET_SECS: i64 = 10;
/// Maximum active buckets kept per day (24h at 10s buckets).
const MAX_BUCKETS_PER_DAY: usize = 86_400 / ACTIVE_BUCKET_SECS as usize;
/// Maximum crash records reported per request.
const MAX_CRASHES_PER_SEND: usize = 5;
/// Maximum crash records retained locally.
const MAX_PENDING_CRASHES: usize = 20;
/// Events in a single request, bounded by the server contract.
const MAX_EVENTS_PER_REQUEST: usize = 50;
/// Serialized request body size limit, bounded by the server contract.
const MAX_BODY_BYTES: usize = 8 * 1024;
/// Days kept locally before they are dropped as too old to send.
const MAX_PENDING_DAYS: usize = 7;

pub const SURFACE_DESKTOP: &str = "desktop";
pub const SURFACE_TUI: &str = "tui";

/// Module names the client may report. Fixed enum so no free text is uploaded.
pub const MODULES: &[&str] = &[
    "chat",
    "terminal",
    "git_review",
    "skills",
    "tasks",
    "apps",
    "remote",
    "files",
];

/// Crash kinds.
pub const CRASH_PANIC: &str = "panic";
pub const CRASH_STARTUP_FAILED: &str = "startup_failed";
pub const CRASH_WEBVIEW_ERROR: &str = "webview_error";

/// Error returned by telemetry operations.
#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Json(serde_json::Error),
    Http(String),
    NotEligible(String),
    Disabled,
    Empty,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "io: {e}"),
            Error::Json(e) => write!(f, "json: {e}"),
            Error::Http(e) => write!(f, "http: {e}"),
            Error::NotEligible(e) => write!(f, "not eligible: {e}"),
            Error::Disabled => write!(f, "telemetry disabled"),
            Error::Empty => write!(f, "nothing to send"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Io(error)
    }
}
impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Error::Json(error)
    }
}

/// Client identity attached to every request envelope.
#[derive(Debug, Clone, Default)]
pub struct ClientInfo {
    pub app_version: String,
    pub channel: String,
    pub locale: String,
}

/// Live snapshot values the host can supply at send time.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_skills: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled_apps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_tasks_active: Option<u32>,
}

/// One crash or webview-error record awaiting upload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CrashRecord {
    pub kind: String,
    pub fingerprint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backtrace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup_step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uptime_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
    pub occurred_at: String,
    #[serde(default = "default_count")]
    pub count: u32,
    #[serde(default)]
    pub sent: bool,
}

fn default_count() -> u32 {
    1
}

/// Input to [`queue_crash`]. All text fields are truncated and sanitized here.
#[derive(Debug, Clone, Default)]
pub struct CrashInput {
    pub kind: String,
    pub location: Option<String>,
    pub message: Option<String>,
    pub backtrace: Option<String>,
    pub startup_step: Option<String>,
    pub phase: Option<String>,
    pub uptime_secs: Option<u64>,
    pub source: Option<String>,
    pub stack: Option<String>,
}

/// Per-local-day aggregate.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DayState {
    #[serde(default)]
    pub launches: u32,
    #[serde(default)]
    pub active_buckets: Vec<u32>,
    #[serde(default)]
    pub counters: BTreeMap<String, u64>,
    #[serde(default)]
    pub modules: Vec<String>,
    #[serde(default)]
    pub model_sources: Vec<String>,
    #[serde(default)]
    pub remote_peers: Vec<String>,
    #[serde(default)]
    pub upgrade_targets: Vec<String>,
}

/// One-shot milestone record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Milestone {
    pub occurred_at: String,
    pub days_since_install: i64,
    #[serde(default)]
    pub sent: bool,
}

/// Persistent local telemetry state for one surface.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct State {
    #[serde(default = "default_version")]
    pub version: u32,
    pub install_day: String,
    #[serde(default)]
    pub first_send_done: bool,
    #[serde(default)]
    pub pre_login_launches: u32,
    #[serde(default)]
    pub days: BTreeMap<String, DayState>,
    #[serde(default)]
    pub milestones: BTreeMap<String, Milestone>,
    #[serde(default)]
    pub crashes: Vec<CrashRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefs_sent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_sent_day: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success_day: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_attempt_ms: Option<i64>,
}

fn default_version() -> u32 {
    1
}

/// Root of the FutureOS home (`FUTURE_HOME` override, else `~/.future`).
pub fn future_home() -> PathBuf {
    if let Some(root) = std::env::var_os("FUTURE_HOME")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty() && path.is_absolute())
    {
        return root;
    }
    let home = std::env::var("HOME")
        .ok()
        .or_else(|| std::env::var("USERPROFILE").ok())
        .filter(|value| !value.is_empty() && Path::new(value).is_absolute())
        .unwrap_or_else(|| std::env::temp_dir().to_string_lossy().into_owned());
    PathBuf::from(home).join(".future")
}

pub fn config_path() -> PathBuf {
    future_home().join("telemetry").join("config.json")
}

pub fn state_path(surface: &str) -> PathBuf {
    future_home()
        .join("telemetry")
        .join(format!("{surface}.json"))
}

fn config_error(error: future_config::Error) -> Error {
    match error {
        future_config::Error::Io(io) => Error::Io(io),
        future_config::Error::Json(json) => Error::Json(json),
        future_config::Error::Message(message) => Error::Http(message),
    }
}

/// Whether telemetry is enabled (default on). Missing or unreadable config is
/// treated as enabled, matching the product default.
pub fn is_enabled() -> bool {
    let path = config_path();
    match future_config::read_json_object(&path) {
        Ok(value) => value
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        Err(_) => true,
    }
}

/// Persist the shared telemetry switch (desktop settings update writes this so
/// the TUI on the same installation sees the same answer).
pub fn set_enabled(enabled: bool) -> Result<(), Error> {
    let path = config_path();
    future_config::with_config_lock(&path, || -> Result<(), Error> {
        let mut current = future_config::read_json_object(&path).unwrap_or_else(|_| json!({}));
        if !current.is_object() {
            current = json!({});
        }
        current["enabled"] = json!(enabled);
        future_config::write_json_atomic(&path, &current, true).map_err(config_error)
    })
}

/// Stable installation id shared by desktop, TUI and CLI login. The host
/// mirrors its app.db identity here so every surface presents the same value.
pub fn device_id() -> String {
    let path = future_home().join("device_id");
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let trimmed = existing.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let id = generate_device_id();
    let _ = future_config::write_bytes_atomic(&path, format!("{id}\n").as_bytes(), true);
    id
}

/// Write a known installation id (used by the host to mirror its existing
/// app.db `device_id` into the shared file). No-op when a non-empty id exists.
pub fn seed_device_id(id: &str) {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return;
    }
    let path = future_home().join("device_id");
    if let Ok(existing) = std::fs::read_to_string(&path) {
        if !existing.trim().is_empty() {
            return;
        }
    }
    let _ = future_config::write_bytes_atomic(&path, format!("{trimmed}\n").as_bytes(), true);
}

fn generate_device_id() -> String {
    let simple = uuid::Uuid::new_v4().simple().to_string();
    format!("desktop_{}", &simple[..16])
}

/// Platform root + API key from `auth.json`, and whether this is production CN
/// with a key present (the only eligible state for telemetry).
pub fn eligible_credentials() -> Result<(String, String), Error> {
    let auth_path = future_home().join("agent").join("auth.json");
    let auth = match future_config::read_json_object(&auth_path) {
        Ok(value) => value,
        Err(_) => return Err(Error::NotEligible("auth.json unreadable".into())),
    };
    let Some(future) = auth.get("future") else {
        return Err(Error::NotEligible("not signed in".into()));
    };
    let platform = resolve_platform_url(future);
    if platform != PRODUCTION_PLATFORM_URL {
        return Err(Error::NotEligible(format!("environment {platform}")));
    }
    let key = future
        .get("key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .ok_or_else(|| Error::NotEligible("no key".into()))?;
    Ok((platform, key.to_string()))
}

/// Mirrors the shared platform URL resolution contract in
/// `packages/rpc/proto/future.proto` ("Future Platform URL Resolution").
fn resolve_platform_url(future: &Value) -> String {
    if let Some(base_url) = future
        .get("base_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let trimmed = base_url.trim_end_matches('/');
        let platform = trimmed.strip_suffix("/api").unwrap_or(trimmed);
        return platform.trim_end_matches('/').to_string();
    }
    if let Some(platform_url) = future
        .get("platform_base_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return platform_url.trim_end_matches('/').to_string();
    }
    PRODUCTION_PLATFORM_URL.to_string()
}

fn local_day_for(now: chrono::DateTime<Local>) -> String {
    format!("{:04}-{:02}-{:02}", now.year(), now.month(), now.day())
}

/// `YYYY-MM-DD` in local time.
pub fn local_day() -> String {
    local_day_for(Local::now())
}

fn local_day_minus(days: i64) -> String {
    let date = Local::now().date_naive() - chrono::Duration::days(days.max(0));
    format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())
}

fn days_between(from_day: &str, to_day: &str) -> i64 {
    let parse = |s: &str| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok();
    match (parse(from_day), parse(to_day)) {
        (Some(a), Some(b)) => (b - a).num_days(),
        _ => 0,
    }
}

fn rfc3339(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .unwrap_or_else(Local::now)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, false)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

static STATE_LOCK: Mutex<()> = Mutex::new(());

fn load_state(surface: &str) -> State {
    let path = state_path(surface);
    let parsed = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<State>(&text).ok());
    parsed.unwrap_or_else(|| State {
        version: 1,
        install_day: local_day(),
        first_send_done: false,
        pre_login_launches: 0,
        days: BTreeMap::new(),
        milestones: BTreeMap::new(),
        crashes: Vec::new(),
        prefs_sent: None,
        snapshot_sent_day: None,
        last_success_day: None,
        last_attempt_ms: None,
    })
}

fn save_state(surface: &str, state: &State) -> Result<(), Error> {
    let path = state_path(surface);
    let value = serde_json::to_value(state)?;
    future_config::write_json_atomic(&path, &value, true).map_err(config_error)
}

fn prune_days(state: &mut State) {
    let cutoff = local_day_minus(MAX_PENDING_DAYS as i64);
    state.days.retain(|day, _| day.as_str() >= cutoff.as_str());
}

fn mutate_state(surface: &str, f: impl FnOnce(&mut State)) -> Result<(), Error> {
    let _guard = STATE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut state = load_state(surface);
    f(&mut state);
    prune_days(&mut state);
    save_state(surface, &state)
}

fn day_entry<'a>(state: &'a mut State, today: &str) -> &'a mut DayState {
    state.days.entry(today.to_string()).or_default()
}

/// Count one application launch on this surface.
pub fn record_launch(surface: &str) {
    if !is_enabled() {
        return;
    }
    let today = local_day();
    let _ = mutate_state(surface, |state| {
        if !state.first_send_done {
            state.pre_login_launches = state.pre_login_launches.saturating_add(1);
        }
        let day = day_entry(state, &today);
        day.launches = day.launches.saturating_add(1);
    });
}

/// Mark the current 10-second bucket active (call while focused and recently
/// interacted with). Deduplicated within the day.
pub fn record_activity(surface: &str) {
    record_activity_at(surface, chrono::Utc::now().timestamp());
}

/// Mark the 10-second bucket containing `timestamp_secs` active. Kept
/// separate from clock lookup so tests do not depend on two calls landing in
/// the same wall-clock bucket.
fn record_activity_at(surface: &str, timestamp_secs: i64) {
    if !is_enabled() {
        return;
    }
    let today = local_day();
    let bucket = (timestamp_secs / ACTIVE_BUCKET_SECS) as u32;
    let _ = mutate_state(surface, |state| {
        let day = day_entry(state, &today);
        if day.active_buckets.len() >= MAX_BUCKETS_PER_DAY {
            return;
        }
        if let Err(index) = day.active_buckets.binary_search(&bucket) {
            day.active_buckets.insert(index, bucket);
        }
    });
}

/// Record one module use (`modules_used`), from the fixed [`MODULES`] set.
pub fn record_module(surface: &str, module: &str) {
    if !MODULES.contains(&module) || !is_enabled() {
        return;
    }
    let today = local_day();
    let _ = mutate_state(surface, |state| {
        let day = day_entry(state, &today);
        if !day.modules.iter().any(|m| m == module) {
            day.modules.push(module.to_string());
            day.modules.sort();
        }
    });
}

/// Add `delta` to a whitelisted counter for today.
pub fn record_counter(surface: &str, counter: &str, delta: u64) {
    if delta == 0 || !is_allowed_counter(counter) || !is_enabled() {
        return;
    }
    let today = local_day();
    let _ = mutate_state(surface, |state| {
        let day = day_entry(state, &today);
        let entry = day.counters.entry(counter.to_string()).or_insert(0);
        *entry = entry.saturating_add(delta);
    });
}

fn is_allowed_counter(counter: &str) -> bool {
    COUNTERS.contains(&counter) || counter.starts_with("run_error:")
}

pub const COUNTERS: &[&str] = &[
    "user_messages",
    "threads_created",
    "runs_completed",
    "runs_failed",
    "paywall_hit_seen",
    "upgrade_prompt_shown",
    "upgrade_prompt_clicked",
    "upgrade_page_opened",
    "tasks_created",
    "scheduled_tasks_active",
    "remote_connections_as_host",
    "remote_connections_as_client",
];

/// Set a counter to an absolute value (e.g. scheduled tasks active today).
pub fn set_counter(surface: &str, counter: &str, value: u64) {
    if !is_allowed_counter(counter) || !is_enabled() {
        return;
    }
    let today = local_day();
    let _ = mutate_state(surface, |state| {
        let day = day_entry(state, &today);
        if value == 0 {
            day.counters.remove(counter);
        } else {
            day.counters.insert(counter.to_string(), value);
        }
    });
}

/// Record model source used today: `future` or `own`.
pub fn record_model_source(surface: &str, source: &str) {
    if !matches!(source, "future" | "own") || !is_enabled() {
        return;
    }
    let today = local_day();
    let _ = mutate_state(surface, |state| {
        let day = day_entry(state, &today);
        if !day.model_sources.iter().any(|s| s == source) {
            day.model_sources.push(source.to_string());
            day.model_sources.sort();
        }
    });
}

/// Record one remote connection today (`role`: `host` or `client`) and the
/// distinct peer id connected to.
pub fn record_remote_connection(surface: &str, role: &str, peer: Option<&str>) {
    if !matches!(role, "host" | "client") || !is_enabled() {
        return;
    }
    let counter = if role == "host" {
        "remote_connections_as_host"
    } else {
        "remote_connections_as_client"
    };
    let today = local_day();
    let _ = mutate_state(surface, |state| {
        let day = day_entry(state, &today);
        let entry = day.counters.entry(counter.to_string()).or_insert(0);
        *entry = entry.saturating_add(1);
        if let Some(peer) = peer.map(str::trim).filter(|p| !p.is_empty()) {
            if !day.remote_peers.iter().any(|p| p == peer) {
                day.remote_peers.push(peer.to_string());
            }
        }
    });
}

/// Record that an upgrade page target was opened from the app.
pub fn record_upgrade_target(surface: &str, target: &str) {
    if !matches!(target, "recharge" | "plan") || !is_enabled() {
        return;
    }
    let today = local_day();
    let _ = mutate_state(surface, |state| {
        let day = day_entry(state, &today);
        if !day.upgrade_targets.iter().any(|t| t == target) {
            day.upgrade_targets.push(target.to_string());
            day.upgrade_targets.sort();
        }
    });
}

/// Record a one-shot milestone (only recorded the first time per surface).
pub fn record_milestone(surface: &str, name: &str) {
    if !is_enabled() {
        return;
    }
    let today = local_day();
    let _ = mutate_state(surface, |state| {
        if state.milestones.contains_key(name) {
            return;
        }
        let days = days_between(&state.install_day, &today);
        state.milestones.insert(
            name.to_string(),
            Milestone {
                occurred_at: rfc3339(now_ms()),
                days_since_install: days,
                sent: false,
            },
        );
    });
}

/// Queue a sanitized, truncated crash or webview-error record for the next send.
pub fn queue_crash(surface: &str, input: CrashInput) {
    if !is_enabled() {
        return;
    }
    let kind = match input.kind.as_str() {
        CRASH_PANIC => CRASH_PANIC,
        CRASH_STARTUP_FAILED => CRASH_STARTUP_FAILED,
        CRASH_WEBVIEW_ERROR => CRASH_WEBVIEW_ERROR,
        _ => CRASH_PANIC,
    };
    let location = input.location.map(|v| truncate_chars(&v, 160));
    let message = input
        .message
        .map(|v| truncate_bytes(&sanitize_text(&v), 200));
    let backtrace = input.backtrace.map(|v| truncate_bytes(&v, 800));
    let startup_step = input.startup_step.map(|v| truncate_chars(&v, 120));
    let phase = input
        .phase
        .filter(|v| matches!(v.as_str(), "startup" | "running" | "shutdown"));
    let source = input.source.map(|v| truncate_chars(&v, 32));
    let stack = input.stack.map(|v| truncate_bytes(&sanitize_text(&v), 300));
    let fingerprint = crash_fingerprint(
        kind,
        location.as_deref(),
        message.as_deref(),
        stack.as_deref(),
    );
    let record = CrashRecord {
        kind: kind.to_string(),
        fingerprint,
        location,
        message,
        backtrace,
        startup_step,
        phase,
        uptime_secs: input.uptime_secs,
        source,
        stack,
        occurred_at: rfc3339(now_ms()),
        count: 1,
        sent: false,
    };
    let _ = mutate_state(surface, |state| {
        if let Some(existing) = state
            .crashes
            .iter_mut()
            .find(|c| c.fingerprint == record.fingerprint && c.kind == record.kind)
        {
            existing.count = existing.count.saturating_add(1);
            existing.occurred_at = record.occurred_at.clone();
            return;
        }
        state.crashes.push(record);
        if state.crashes.len() > MAX_PENDING_CRASHES {
            let drop = state.crashes.len() - MAX_PENDING_CRASHES;
            state.crashes.drain(0..drop);
        }
    });
}

fn crash_fingerprint(
    kind: &str,
    location: Option<&str>,
    message: Option<&str>,
    stack: Option<&str>,
) -> String {
    let normalized_message = message
        .map(|m| m.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    let first_stack = stack
        .map(|s| s.lines().next().unwrap_or_default().to_string())
        .unwrap_or_default();
    let material = format!(
        "{kind}|{}|{}|{}",
        location.unwrap_or(""),
        normalized_message,
        first_stack
    );
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in material.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn sanitize_text(text: &str) -> String {
    let first_line = text.lines().next().unwrap_or_default();
    let home = std::env::var("HOME").ok().filter(|h| !h.is_empty());
    let mut out = first_line.to_string();
    if let Some(home) = home {
        out = out.replace(&home, "~");
    }
    // Strip query strings from URLs so tokens/ids in links don't leak.
    if let Some(idx) = out.find("https://") {
        let tail = &out[idx..];
        if let Some(q) = tail.find('?') {
            let end_rel = tail[q..]
                .find(|c: char| c.is_whitespace())
                .map(|i| idx + q + i)
                .unwrap_or(out.len());
            let before = out[..idx].to_string();
            let after = out[end_rel..].to_string();
            let base = tail[..q].to_string();
            out = format!("{before}{base}{after}");
        }
    }
    out
}

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn truncate_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// Metadata about what a built payload carries, so a successful send can mark
/// exactly those items sent.
#[derive(Debug, Default)]
pub struct PayloadParts {
    pub body: Value,
    pub finalized_days: Vec<String>,
    pub milestone_names: Vec<String>,
    pub crash_fingerprints: Vec<(String, String)>,
    pub prefs_included: bool,
}

enum CandidateKind {
    Daily {
        day: String,
        finalized: bool,
        today: bool,
    },
    Milestone(String),
    Crash(String, String),
}

/// Build the JSON request body from current state without mutating it.
pub fn build_payload(
    state: &State,
    surface: &str,
    info: &ClientInfo,
    snapshot: Option<&Snapshot>,
    prefs: Option<&Value>,
    today: &str,
) -> PayloadParts {
    let mut candidates: Vec<(Value, CandidateKind)> = Vec::new();

    // Today's daily event goes first so it survives the byte and event caps.
    let mut day_keys: Vec<String> = state.days.keys().cloned().collect();
    day_keys.sort_by(|a, b| (a != today).cmp(&(b != today)).then(a.cmp(b)));
    for day in day_keys {
        let Some(day_state) = state.days.get(&day) else {
            continue;
        };
        let active_seconds = (day_state.active_buckets.len() as i64) * ACTIVE_BUCKET_SECS;
        let mut counters = day_state.counters.clone();
        let model_source = model_source(&day_state.model_sources);
        let is_today = day == today;
        if is_today {
            if let Some(snap) = snapshot {
                if let Some(n) = snap.installed_skills {
                    counters.insert("installed_skills".into(), n as u64);
                }
                if let Some(n) = snap.enabled_apps {
                    counters.insert("enabled_apps".into(), n as u64);
                }
                if let Some(n) = snap.scheduled_tasks_active {
                    if n > 0 {
                        counters.insert("scheduled_tasks_active".into(), n as u64);
                    }
                }
            }
        }
        let mut props = json!({
            "active_seconds": active_seconds,
            "launch_count": day_state.launches,
            "models": model_source,
            "modules_used": day_state.modules,
            "remote_distinct_peers": day_state.remote_peers.len(),
            "upgrade_page_targets": day_state.upgrade_targets,
            "counters": counters,
        });
        if is_today {
            if let Some(prefs) = prefs {
                props["prefs"] = prefs.clone();
            }
        }
        candidates.push((
            json!({
                "event": "daily",
                "day": day,
                "occurred_at": rfc3339(now_ms()),
                "props": props,
            }),
            CandidateKind::Daily {
                finalized: !is_today,
                today: is_today,
                day: day.clone(),
            },
        ));
    }

    for (name, milestone) in &state.milestones {
        if milestone.sent {
            continue;
        }
        candidates.push((
            json!({
                "event": "milestone",
                "day": milestone.occurred_at.split('T').next().unwrap_or(today),
                "occurred_at": milestone.occurred_at,
                "props": {
                    "name": name,
                    "days_since_install": milestone.days_since_install,
                },
            }),
            CandidateKind::Milestone(name.clone()),
        ));
    }

    for crash in &state.crashes {
        if crash.sent {
            continue;
        }
        let day = crash.occurred_at.split('T').next().unwrap_or(today);
        candidates.push((
            json!({
                "event": "crash",
                "day": day,
                "occurred_at": crash.occurred_at,
                "props": {
                    "kind": crash.kind,
                    "fingerprint": crash.fingerprint,
                    "location": crash.location,
                    "message": crash.message,
                    "backtrace": crash.backtrace,
                    "startup_step": crash.startup_step,
                    "phase": crash.phase,
                    "uptime_secs": crash.uptime_secs,
                    "source": crash.source,
                    "stack": crash.stack,
                    "count": crash.count,
                },
            }),
            CandidateKind::Crash(crash.fingerprint.clone(), crash.kind.clone()),
        ));
    }

    let offset_minutes = Local::now().offset().local_minus_utc() / 60;
    let mut body = json!({
        "schema_version": SCHEMA_VERSION,
        "surface": surface,
        "device_id": device_id(),
        "app_version": info.app_version,
        "channel": info.channel,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "locale": info.locale,
        "timezone_offset_minutes": offset_minutes,
        "events": [],
    });
    if !state.first_send_done {
        body["install_day"] = json!(state.install_day);
        body["pre_login_launches"] = json!(state.pre_login_launches);
    }
    let base_len = serde_json::to_vec(&body)
        .map(|b| b.len())
        .unwrap_or(usize::MAX);

    let mut events: Vec<Value> = Vec::new();
    let mut events_bytes = 0usize;
    let mut finalized_days: Vec<String> = Vec::new();
    let mut milestone_names: Vec<String> = Vec::new();
    let mut crash_fingerprints: Vec<(String, String)> = Vec::new();
    let mut prefs_included = false;

    for (event, kind) in candidates {
        if events.len() >= MAX_EVENTS_PER_REQUEST {
            break;
        }
        match &kind {
            CandidateKind::Crash(_, _) if crash_fingerprints.len() >= MAX_CRASHES_PER_SEND => {
                continue;
            }
            _ => {}
        }
        let event_len = serde_json::to_vec(&event)
            .map(|b| b.len())
            .unwrap_or(usize::MAX);
        let extra = event_len.saturating_add(if events.is_empty() { 0 } else { 1 });
        let projected = base_len.saturating_add(events_bytes).saturating_add(extra);
        if !events.is_empty() && projected > MAX_BODY_BYTES {
            continue;
        }
        events.push(event);
        events_bytes = events_bytes.saturating_add(extra);
        match kind {
            CandidateKind::Daily {
                day,
                finalized,
                today,
            } => {
                if finalized {
                    finalized_days.push(day);
                }
                if today {
                    prefs_included = prefs.is_some();
                }
            }
            CandidateKind::Milestone(name) => milestone_names.push(name),
            CandidateKind::Crash(fingerprint, crash_kind) => {
                crash_fingerprints.push((fingerprint, crash_kind));
            }
        }
    }
    body["events"] = Value::Array(events);

    PayloadParts {
        body,
        finalized_days,
        milestone_names,
        crash_fingerprints,
        prefs_included,
    }
}

fn model_source(sources: &[String]) -> &'static str {
    let future = sources.iter().any(|s| s == "future");
    let own = sources.iter().any(|s| s == "own");
    match (future, own) {
        (true, true) => "both",
        (true, false) => "future",
        (false, true) => "own",
        (false, false) => "none",
    }
}

/// Result of a successful flush.
#[derive(Debug, Default)]
pub struct FlushOutcome {
    pub events: usize,
    pub finalized_days: Vec<String>,
}

/// Send today's snapshot and any unsent earlier days / milestones / crashes to
/// the platform. At most one successful request per local day per surface.
/// Does nothing when disabled, not signed in to production CN, or already sent
/// today.
pub async fn flush(
    surface: &str,
    info: &ClientInfo,
    snapshot: Option<&Snapshot>,
    prefs: Option<&Value>,
) -> Result<FlushOutcome, Error> {
    if !is_enabled() {
        return Err(Error::Disabled);
    }
    let today = local_day();
    let prefs_serialized = prefs.map(|p| serde_json::to_string(p).unwrap_or_default());
    let (parts, prefs_to_send) = {
        let _guard = STATE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let state = load_state(surface);
        if state.last_success_day.as_deref() == Some(today.as_str()) {
            return Err(Error::Empty);
        }
        let prefs_changed = prefs_serialized.is_some() && state.prefs_sent != prefs_serialized;
        let parts = build_payload(
            &state,
            surface,
            info,
            snapshot,
            if prefs_changed { prefs } else { None },
            &today,
        );
        let events = parts
            .body
            .get("events")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        if events == 0 {
            return Err(Error::Empty);
        }
        let prefs_to_send = if prefs_changed && parts.prefs_included {
            prefs.cloned()
        } else {
            None
        };
        (parts, prefs_to_send)
    };
    let (platform, key) = eligible_credentials()?;
    let url = format!("{platform}/client/v1/telemetry");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| Error::Http(e.to_string()))?;
    {
        let _guard = STATE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let mut state = load_state(surface);
        state.last_attempt_ms = Some(now_ms());
        let _ = save_state(surface, &state);
    }
    let response = client
        .post(&url)
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .json(&parts.body)
        .send()
        .await
        .map_err(|e| Error::Http(e.to_string()))?;
    let status = response.status();
    if !status.is_success() {
        return Err(Error::Http(format!("status {status}")));
    }
    {
        let _guard = STATE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let mut state = load_state(surface);
        for day in &parts.finalized_days {
            state.days.remove(day);
        }
        state.snapshot_sent_day = Some(today.clone());
        state.last_success_day = Some(today);
        state.first_send_done = true;
        for name in &parts.milestone_names {
            if let Some(milestone) = state.milestones.get_mut(name) {
                milestone.sent = true;
            }
        }
        state.crashes.retain(|crash| {
            !parts
                .crash_fingerprints
                .iter()
                .any(|(fp, kind)| *fp == crash.fingerprint && *kind == crash.kind)
        });
        if let Some(prefs) = prefs_to_send {
            state.prefs_sent = Some(serde_json::to_string(&prefs).unwrap_or_default());
        }
        prune_days(&mut state);
        save_state(surface, &state)?;
    }
    let events = parts
        .body
        .get("events")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    Ok(FlushOutcome {
        events,
        finalized_days: parts.finalized_days,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard};

    static HOME_LOCK: Mutex<()> = Mutex::new(());

    fn temp_home() -> (tempfile::TempDir, MutexGuard<'static, ()>) {
        let guard = HOME_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("FUTURE_HOME", dir.path());
        (dir, guard)
    }

    #[test]
    fn platform_resolution_matches_host_contract() {
        assert_eq!(
            resolve_platform_url(&json!({"base_url": "https://future-os.cn/api"})),
            "https://future-os.cn"
        );
        assert_eq!(
            resolve_platform_url(&json!({"base_url": "https://test.future-os.cn/api/"})),
            "https://test.future-os.cn"
        );
        assert_eq!(
            resolve_platform_url(&json!({"platform_base_url": "https://staging.example.com/"})),
            "https://staging.example.com"
        );
        assert_eq!(resolve_platform_url(&json!({})), PRODUCTION_PLATFORM_URL);
    }

    #[test]
    fn eligibility_requires_production_and_key() {
        let (_dir, _guard) = temp_home();
        assert!(matches!(eligible_credentials(), Err(Error::NotEligible(_))));
        std::fs::create_dir_all(future_home().join("agent")).unwrap();
        std::fs::write(
            future_home().join("agent").join("auth.json"),
            r#"{"future":{"key":"k","base_url":"https://test.future-os.cn/api"}}"#,
        )
        .unwrap();
        assert!(matches!(eligible_credentials(), Err(Error::NotEligible(_))));
        std::fs::write(
            future_home().join("agent").join("auth.json"),
            r#"{"future":{"key":"k","base_url":"https://future-os.cn/api"}}"#,
        )
        .unwrap();
        let (platform, key) = eligible_credentials().unwrap();
        assert_eq!(platform, PRODUCTION_PLATFORM_URL);
        assert_eq!(key, "k");
    }

    #[test]
    fn enabled_defaults_true_and_persists_switch() {
        let (_dir, _guard) = temp_home();
        assert!(is_enabled());
        set_enabled(false).unwrap();
        assert!(!is_enabled());
        set_enabled(true).unwrap();
        assert!(is_enabled());
    }

    #[test]
    fn activity_counter_module_and_remote_aggregates() {
        let (_dir, _guard) = temp_home();
        let now = chrono::Utc::now().timestamp();
        record_activity_at(SURFACE_DESKTOP, now);
        record_activity_at(SURFACE_DESKTOP, now);
        let today = local_day();
        record_counter(SURFACE_DESKTOP, "user_messages", 2);
        record_counter(SURFACE_DESKTOP, "run_error:timeout", 1);
        record_module(SURFACE_DESKTOP, "terminal");
        record_module(SURFACE_DESKTOP, "not_a_module");
        record_model_source(SURFACE_DESKTOP, "future");
        record_remote_connection(SURFACE_DESKTOP, "host", Some("peer_a"));
        record_remote_connection(SURFACE_DESKTOP, "host", Some("peer_a"));
        record_remote_connection(SURFACE_DESKTOP, "client", Some("peer_b"));
        record_upgrade_target(SURFACE_DESKTOP, "recharge");
        let state = load_state(SURFACE_DESKTOP);
        let day = state.days.get(&today).unwrap();
        assert_eq!(day.active_buckets.len(), 1);
        assert_eq!(day.counters["user_messages"], 2);
        assert_eq!(day.counters["run_error:timeout"], 1);
        assert_eq!(day.modules, vec!["terminal".to_string()]);
        assert_eq!(day.model_sources, vec!["future".to_string()]);
        assert_eq!(day.remote_peers.len(), 2);
        assert_eq!(day.counters["remote_connections_as_host"], 2);
        assert_eq!(day.counters["remote_connections_as_client"], 1);
        assert_eq!(day.upgrade_targets, vec!["recharge".to_string()]);
        let parts = build_payload(
            &state,
            SURFACE_DESKTOP,
            &ClientInfo::default(),
            None,
            None,
            &today,
        );
        let props = &parts.body["events"][0]["props"];
        assert_eq!(props["active_seconds"], 10);
        assert_eq!(props["models"], "future");
        assert_eq!(props["remote_distinct_peers"], 2);
        assert_eq!(props["modules_used"], json!(["terminal"]));
        assert_eq!(props["upgrade_page_targets"], json!(["recharge"]));
    }

    #[test]
    fn crash_records_merge_by_fingerprint_and_truncate() {
        let (_dir, _guard) = temp_home();
        queue_crash(
            SURFACE_DESKTOP,
            CrashInput {
                kind: CRASH_PANIC.into(),
                location: Some("host/src/lib.rs:10:5".into()),
                message: Some("boom at /Users/x short".into()),
                ..Default::default()
            },
        );
        queue_crash(
            SURFACE_DESKTOP,
            CrashInput {
                kind: CRASH_PANIC.into(),
                location: Some("host/src/lib.rs:10:5".into()),
                message: Some("boom at /Users/x short".into()),
                ..Default::default()
            },
        );
        let state = load_state(SURFACE_DESKTOP);
        assert_eq!(state.crashes.len(), 1);
        assert_eq!(state.crashes[0].count, 2);
        queue_crash(
            SURFACE_TUI,
            CrashInput {
                kind: CRASH_WEBVIEW_ERROR.into(),
                source: Some("chat".into()),
                message: Some(format!("TypeError {}", "a".repeat(400))),
                stack: Some("at x (bundle.js:1:1)\nat y (bundle.js:2:2)".into()),
                ..Default::default()
            },
        );
        let tui_state = load_state(SURFACE_TUI);
        assert!(tui_state.crashes[0].message.as_ref().unwrap().len() <= 200);
        assert!(tui_state.crashes[0].stack.as_ref().unwrap().len() <= 300);
    }

    #[test]
    fn payload_contains_envelope_and_splits_today_from_finalized() {
        let (_dir, _guard) = temp_home();
        let today = local_day();
        let yesterday = local_day_minus(1);
        record_counter(SURFACE_DESKTOP, "runs_completed", 1);
        record_milestone(SURFACE_DESKTOP, "first_run_success");
        let mut state = load_state(SURFACE_DESKTOP);
        state.days.insert(yesterday.clone(), DayState::default());
        let info = ClientInfo {
            app_version: "1.2.3".into(),
            channel: "release".into(),
            locale: "zh-CN".into(),
        };
        let prefs = json!({"community_edition": true});
        let snapshot = Snapshot {
            installed_skills: Some(2),
            enabled_apps: Some(1),
            scheduled_tasks_active: Some(1),
        };
        let parts = build_payload(
            &state,
            SURFACE_DESKTOP,
            &info,
            Some(&snapshot),
            Some(&prefs),
            &today,
        );
        let payload = &parts.body;
        assert_eq!(payload["schema_version"], SCHEMA_VERSION);
        assert_eq!(payload["surface"], SURFACE_DESKTOP);
        assert_eq!(payload["app_version"], "1.2.3");
        assert_eq!(payload["channel"], "release");
        assert_eq!(payload["install_day"], state.install_day);
        assert_eq!(payload["pre_login_launches"], state.pre_login_launches);
        assert!(payload["timezone_offset_minutes"].is_i64());
        let events = payload["events"].as_array().unwrap();
        let daily_days: Vec<&str> = events
            .iter()
            .filter(|e| e["event"] == "daily")
            .map(|e| e["day"].as_str().unwrap())
            .collect();
        assert!(daily_days.contains(&today.as_str()));
        assert!(daily_days.contains(&yesterday.as_str()));
        assert_eq!(parts.finalized_days, vec![yesterday]);
        let today_props = events
            .iter()
            .find(|e| e["event"] == "daily" && e["day"] == today)
            .unwrap()
            .get("props")
            .unwrap();
        assert_eq!(today_props["prefs"], prefs);
        assert_eq!(today_props["counters"]["installed_skills"], 2);
        assert_eq!(today_props["counters"]["runs_completed"], 1);
        assert_eq!(parts.milestone_names, vec!["first_run_success"]);
        assert_eq!(events.iter().filter(|e| e["event"] == "crash").count(), 0);
    }

    #[test]
    fn payload_stays_within_server_body_limit() {
        let (_dir, _guard) = temp_home();
        let today = local_day();
        record_counter(SURFACE_DESKTOP, "runs_completed", 1);
        let mut state = load_state(SURFACE_DESKTOP);
        for i in 1..=6 {
            state.days.insert(local_day_minus(i), DayState::default());
        }
        save_state(SURFACE_DESKTOP, &state).unwrap();
        for i in 0..5 {
            queue_crash(
                SURFACE_DESKTOP,
                CrashInput {
                    kind: CRASH_PANIC.into(),
                    location: Some(format!("host/src/lib.rs:{i}:5")),
                    message: Some("m".repeat(200)),
                    backtrace: Some("b".repeat(800)),
                    startup_step: Some("s".repeat(120)),
                    source: Some("x".repeat(32)),
                    stack: Some("t".repeat(300)),
                    ..Default::default()
                },
            );
        }
        let state = load_state(SURFACE_DESKTOP);
        assert_eq!(state.crashes.len(), 5);
        let parts = build_payload(
            &state,
            SURFACE_DESKTOP,
            &ClientInfo::default(),
            None,
            Some(&json!({"community_edition": true})),
            &today,
        );
        let body_len = serde_json::to_vec(&parts.body).unwrap().len();
        assert!(body_len <= MAX_BODY_BYTES, "body_len={body_len}");
        let events = parts.body["events"].as_array().unwrap();
        assert!(events
            .iter()
            .any(|e| e["event"] == "daily" && e["day"] == today));
        assert_eq!(
            events.iter().filter(|e| e["event"] == "crash").count(),
            parts.crash_fingerprints.len()
        );
        assert!(parts.crash_fingerprints.len() < 5);
        assert_eq!(
            events
                .iter()
                .filter(|e| e["event"] == "daily" && e["day"] != today)
                .count(),
            parts.finalized_days.len()
        );
        assert!(parts.prefs_included);
    }

    #[test]
    fn prefs_not_marked_included_without_todays_daily() {
        let (_dir, _guard) = temp_home();
        let today = local_day();
        let mut state = load_state(SURFACE_DESKTOP);
        state.days.insert(local_day_minus(1), DayState::default());
        let parts = build_payload(
            &state,
            SURFACE_DESKTOP,
            &ClientInfo::default(),
            None,
            Some(&json!({"community_edition": true})),
            &today,
        );
        assert!(!parts.prefs_included);
        assert_eq!(parts.body["events"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn milestones_are_recorded_once() {
        let (_dir, _guard) = temp_home();
        record_milestone(SURFACE_DESKTOP, "first_message");
        record_milestone(SURFACE_DESKTOP, "first_message");
        let state = load_state(SURFACE_DESKTOP);
        assert_eq!(state.milestones.len(), 1);
        assert_eq!(state.milestones["first_message"].days_since_install, 0);
    }
}
