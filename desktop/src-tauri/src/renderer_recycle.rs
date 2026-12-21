//! Renderer (WebContent) recycling after leaving a deeply paged conversation.
//!
//! Scrolling a long conversation through many older pages grows the macOS
//! WebKit `WebContent` process's graphics allocations by roughly a gigabyte.
//! Replacing that one process — and letting WebKit/Tauri restore the page —
//! returns the memory to a fresh renderer while the main process, the embedded
//! Agent, the backend store (sessions, history, drafts, approvals, background
//! tasks) and the user's other WebKit processes stay untouched.
//!
//! The decision policy (platform, switch, paging threshold, idle, cooldown,
//! in-flight guard), the recovery/fallback state machine and the owned-PID
//! validation are pure and unit-tested; the macOS process plumbing is a thin
//! layer around them. The frontend asks for a recycle only after the user
//! switches away from a long conversation under conservative idle conditions;
//! this module is the authority on the cooldown and owns the actual process.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use serde::{Deserialize, Serialize};
use std::sync::{Mutex, OnceLock};

/// Older history pages a conversation must have loaded before leaving it makes
/// the renderer worth recycling. Matches `RENDERER_RECYCLE_MIN_OLDER_PAGES` in
/// `desktop/src/features/agent/rendererRecycle.ts`.
pub const DEFAULT_MIN_OLDER_PAGES: u32 = 10;
/// Minimum time between two recycle attempts, measured in the main process so
/// it survives the renderer replacement it guards.
pub const DEFAULT_COOLDOWN_MS: u64 = 10 * 60 * 1000;
/// How long WebKit gets to restore the page on its own after the old
/// WebContent is killed, before the safe fallback reloads the webview.
pub const DEFAULT_RECOVERY_TIMEOUT_MS: u64 = 4_000;
/// How long the fallback reload gets to bring up a fresh WebContent.
pub const DEFAULT_FALLBACK_SETTLE_MS: u64 = 6_000;
/// Environment kill switch. Unset (or anything but a false-ish value) keeps the
/// default-on behaviour.
pub const ENV_ENABLED: &str = "FUTURE_RENDERER_RECYCLE";

/// Request sent by the renderer-side trigger. `idle` is the frontend's
/// conservative-idle verdict (no streaming/stopping/queued run anywhere, no
/// pending approval or prompt, no unsent draft, local thread view unobstructed).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecycleRequest {
    pub from_thread_id: Option<String>,
    pub to_thread_id: Option<String>,
    pub from_older_pages: u32,
    pub idle: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub enabled: bool,
    pub platform_supported: bool,
    pub min_older_pages: u32,
    pub cooldown_ms: u64,
}

impl Policy {
    pub fn new(platform_supported: bool) -> Self {
        Self {
            enabled: true,
            platform_supported,
            min_older_pages: DEFAULT_MIN_OLDER_PAGES,
            cooldown_ms: DEFAULT_COOLDOWN_MS,
        }
    }

    pub fn with_env(mut self, value: Option<&str>) -> Self {
        self.enabled = enabled_from_env(value);
        self
    }
}

/// Whether recycling is enabled for a raw `FUTURE_RENDERER_RECYCLE` value.
/// Default is enabled so the product path works without configuration.
pub fn enabled_from_env(value: Option<&str>) -> bool {
    let normalized = value.map(|raw| raw.trim().to_ascii_lowercase());
    !matches!(normalized.as_deref(), Some("0" | "false" | "off" | "no"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    Disabled,
    UnsupportedPlatform,
    NoSwitch,
    NotDeeplyPaged,
    Busy,
    InProgress,
    Cooldown,
}

impl SkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::UnsupportedPlatform => "unsupported-platform",
            Self::NoSwitch => "no-switch",
            Self::NotDeeplyPaged => "not-deeply-paged",
            Self::Busy => "busy",
            Self::InProgress => "in-progress",
            Self::Cooldown => "cooldown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Proceed,
    Skip(SkipReason),
}

/// Main-process cooldown/in-flight state. `last_attempt_ms` is only committed
/// by `begin`; an attempt that fails before signalling the renderer calls
/// `abort` and restores the previous timestamp so a transient lookup error does
/// not consume the cooldown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Gate {
    pub last_attempt_ms: Option<u64>,
    pub in_flight: bool,
}

impl Gate {
    pub const fn new() -> Self {
        Self {
            last_attempt_ms: None,
            in_flight: false,
        }
    }

    /// Reserve the gate for an attempt starting at `now_ms`; returns the
    /// previous timestamp so a pre-signal failure can restore it.
    pub fn begin(&mut self, now_ms: u64) -> Option<u64> {
        let previous = self.last_attempt_ms;
        self.in_flight = true;
        self.last_attempt_ms = Some(now_ms);
        previous
    }

    pub fn abort(&mut self, previous_last_attempt_ms: Option<u64>) {
        self.in_flight = false;
        self.last_attempt_ms = previous_last_attempt_ms;
    }

    pub fn finish(&mut self) {
        self.in_flight = false;
    }
}

/// The single source of truth for whether a request may recycle the renderer.
pub fn decide(policy: &Policy, gate: &Gate, request: &RecycleRequest, now_ms: u64) -> Decision {
    if !policy.enabled {
        return Decision::Skip(SkipReason::Disabled);
    }
    if !policy.platform_supported {
        return Decision::Skip(SkipReason::UnsupportedPlatform);
    }
    let switched = matches!(
        (&request.from_thread_id, &request.to_thread_id),
        (Some(from), Some(to)) if !from.is_empty() && !to.is_empty() && from != to
    );
    if !switched {
        return Decision::Skip(SkipReason::NoSwitch);
    }
    if request.from_older_pages < policy.min_older_pages {
        return Decision::Skip(SkipReason::NotDeeplyPaged);
    }
    if !request.idle {
        return Decision::Skip(SkipReason::Busy);
    }
    if gate.in_flight {
        return Decision::Skip(SkipReason::InProgress);
    }
    if let Some(last) = gate.last_attempt_ms {
        if now_ms.saturating_sub(last) < policy.cooldown_ms {
            return Decision::Skip(SkipReason::Cooldown);
        }
    }
    Decision::Proceed
}

/// Why a reported PID is not an owned WebContent process we may signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PidRejection {
    NonPositive,
    SelfProcess,
    NotWebContent,
}

impl PidRejection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NonPositive => "non-positive-pid",
            Self::SelfProcess => "self-pid",
            Self::NotWebContent => "not-webcontent",
        }
    }
}

/// The WebContent XPC executable's path ends with this name on macOS (the
/// framework path may live under the Preboot cryptex on newer systems).
pub fn is_webcontent_executable_path(path: &str) -> bool {
    path.ends_with("/com.apple.WebKit.WebContent")
}

/// Validate the PID reported by *this app's own* `WKWebView`. The PID comes
/// from the webview (not from a scan over all WebKit processes), and the path
/// check guards against a stale/invalid identifier before anything is killed.
pub fn select_owned_webcontent_pid(
    reported_pid: i32,
    self_pid: i32,
    executable_path: Option<&str>,
) -> Result<i32, PidRejection> {
    if reported_pid <= 1 {
        return Err(PidRejection::NonPositive);
    }
    if reported_pid == self_pid {
        return Err(PidRejection::SelfProcess);
    }
    match executable_path {
        Some(path) if is_webcontent_executable_path(path) => Ok(reported_pid),
        _ => Err(PidRejection::NotWebContent),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    Wait,
    Recovered(i32),
    RequestReload,
    Failed,
}

/// Pure recovery/fallback state machine after the old WebContent was
/// signalled. It waits `timeout_ms` for a different live PID to be reported by
/// the webview; at the deadline it asks for exactly one reload (the safe
/// fallback when WebKit's automatic replacement did not happen); if a fresh
/// PID still has not appeared `fallback_settle_ms` later it gives up and
/// reports failure (the page can still recover later, and the main process and
/// all backend state remain intact).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryTracker {
    old_pid: i32,
    timeout_ms: u64,
    fallback_settle_ms: u64,
    reload_requested: bool,
}

impl RecoveryTracker {
    pub fn new(old_pid: i32, timeout_ms: u64, fallback_settle_ms: u64) -> Self {
        Self {
            old_pid,
            timeout_ms,
            fallback_settle_ms,
            reload_requested: false,
        }
    }

    pub fn reload_requested(&self) -> bool {
        self.reload_requested
    }

    pub fn observe(&mut self, elapsed_ms: u64, observed_pid: Option<i32>) -> RecoveryAction {
        if let Some(pid) = observed_pid {
            if pid > 1 && pid != self.old_pid {
                return RecoveryAction::Recovered(pid);
            }
        }
        if !self.reload_requested {
            if elapsed_ms >= self.timeout_ms {
                self.reload_requested = true;
                return RecoveryAction::RequestReload;
            }
            return RecoveryAction::Wait;
        }
        if elapsed_ms >= self.timeout_ms.saturating_add(self.fallback_settle_ms) {
            RecoveryAction::Failed
        } else {
            RecoveryAction::Wait
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RecycleStatus {
    Recycled,
    Skipped,
    Failed,
}

/// Flat result returned to the renderer for diagnostics only; the UI never
/// surfaces it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecycleOutcome {
    pub status: RecycleStatus,
    pub reason: Option<String>,
    pub old_pid: Option<i32>,
    pub new_pid: Option<i32>,
    pub fallback_reload: bool,
    pub recovered: bool,
    pub elapsed_ms: u64,
}

impl RecycleOutcome {
    pub fn skipped(reason: impl Into<String>) -> Self {
        Self {
            status: RecycleStatus::Skipped,
            reason: Some(reason.into()),
            old_pid: None,
            new_pid: None,
            fallback_reload: false,
            recovered: false,
            elapsed_ms: 0,
        }
    }

    pub fn failed(reason: impl Into<String>, old_pid: Option<i32>, elapsed_ms: u64) -> Self {
        Self {
            status: RecycleStatus::Failed,
            reason: Some(reason.into()),
            old_pid,
            new_pid: None,
            fallback_reload: false,
            recovered: false,
            elapsed_ms,
        }
    }
}

// ---------------------------------------------------------------------------
// Process state (main process, survives the renderer replacement)
// ---------------------------------------------------------------------------

static GATE: Mutex<Gate> = Mutex::new(Gate::new());
static PROCESS_START: OnceLock<std::time::Instant> = OnceLock::new();

fn monotonic_now_ms() -> u64 {
    PROCESS_START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

fn with_gate<R>(f: impl FnOnce(&mut Gate) -> R) -> R {
    let mut gate = GATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    f(&mut gate)
}

// ---------------------------------------------------------------------------
// Tauri command
// ---------------------------------------------------------------------------

#[cfg(feature = "gui")]
#[tauri::command]
pub async fn recycle_renderer(app: tauri::AppHandle, input: RecycleRequest) -> RecycleOutcome {
    #[cfg(target_os = "macos")]
    {
        // Blocking work (main-thread webview lookup, kill, recovery polling)
        // runs on the blocking pool. The task runs to completion even if the
        // renderer that issued it is replaced while it is in flight, so the
        // cooldown gate is always released and the fallback reload still fires.
        match tauri::async_runtime::spawn_blocking(move || run_on_macos(app, input)).await {
            Ok(outcome) => outcome,
            Err(error) => RecycleOutcome::failed(format!("recycle task failed: {error}"), None, 0),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, input);
        RecycleOutcome::skipped(SkipReason::UnsupportedPlatform.as_str())
    }
}

#[cfg(all(feature = "gui", target_os = "macos"))]
fn run_on_macos(app: tauri::AppHandle, input: RecycleRequest) -> RecycleOutcome {
    use tauri::Manager;

    let env_value = std::env::var(ENV_ENABLED).ok();
    let policy = Policy::new(true).with_env(env_value.as_deref());
    let now_ms = monotonic_now_ms();
    tracing::info!(
        event = "renderer_recycle_requested",
        from_older_pages = input.from_older_pages,
        idle = input.idle,
        from_thread = input.from_thread_id.as_deref().unwrap_or(""),
        to_thread = input.to_thread_id.as_deref().unwrap_or(""),
        "renderer recycle: request received"
    );
    let mut previous_last = None;
    let decision = with_gate(|gate| {
        let decision = decide(&policy, gate, &input, now_ms);
        if decision == Decision::Proceed {
            previous_last = gate.begin(now_ms);
        }
        decision
    });
    if let Decision::Skip(reason) = decision {
        tracing::info!(
            event = "renderer_recycle_skipped",
            reason = reason.as_str(),
            from_older_pages = input.from_older_pages,
            "renderer recycle: skipped ({})",
            reason.as_str()
        );
        return RecycleOutcome::skipped(reason.as_str());
    }

    let started = std::time::Instant::now();
    let Some(window) = app.get_webview_window("main") else {
        with_gate(|gate| gate.abort(previous_last));
        tracing::warn!(
            event = "renderer_recycle_failed",
            reason = "missing-window",
            "renderer recycle: failed (main window missing)"
        );
        return RecycleOutcome::failed("missing-window", None, 0);
    };
    let reported_pid = match query_webcontent_pid(&window) {
        Ok(pid) => pid,
        Err(error) => {
            with_gate(|gate| gate.abort(previous_last));
            tracing::warn!(
                event = "renderer_recycle_failed",
                reason = "webview-pid-unavailable",
                error = %error,
                "renderer recycle: failed ({error})"
            );
            return RecycleOutcome::failed("webview-pid-unavailable", None, 0);
        }
    };
    let self_pid = std::process::id() as i32;
    let executable_path = webcontent_executable_path(reported_pid);
    let old_pid =
        match select_owned_webcontent_pid(reported_pid, self_pid, executable_path.as_deref()) {
            Ok(pid) => pid,
            Err(rejection) => {
                with_gate(|gate| gate.abort(previous_last));
                tracing::warn!(
                    event = "renderer_recycle_failed",
                    reason = rejection.as_str(),
                    reported_pid,
                    executable_path = executable_path.as_deref().unwrap_or(""),
                    "renderer recycle: failed (pid rejected: {})",
                    rejection.as_str()
                );
                return RecycleOutcome::failed(rejection.as_str(), Some(reported_pid), 0);
            }
        };

    // SAFETY: `old_pid` was reported by this app's own WKWebView and validated
    // as the WebContent XPC executable; SIGKILL only replaces this renderer.
    let kill_result = unsafe { libc::kill(old_pid, libc::SIGKILL) };
    if kill_result != 0 {
        let error = std::io::Error::last_os_error();
        with_gate(|gate| gate.abort(previous_last));
        tracing::warn!(
            event = "renderer_recycle_failed",
            reason = "kill-failed",
            old_pid,
            error = %error,
            "renderer recycle: kill failed: {error}"
        );
        return RecycleOutcome::failed("kill-failed", Some(old_pid), 0);
    }
    tracing::info!(
        event = "renderer_recycle_kill",
        old_pid,
        from_older_pages = input.from_older_pages,
        from_thread = input.from_thread_id.as_deref().unwrap_or(""),
        to_thread = input.to_thread_id.as_deref().unwrap_or(""),
        "renderer recycle: signalled WebContent pid {old_pid}"
    );

    let mut tracker = RecoveryTracker::new(
        old_pid,
        DEFAULT_RECOVERY_TIMEOUT_MS,
        DEFAULT_FALLBACK_SETTLE_MS,
    );
    loop {
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let observed = query_webcontent_pid(&window).ok().filter(|pid| {
            select_owned_webcontent_pid(*pid, self_pid, webcontent_executable_path(*pid).as_deref())
                .is_ok()
        });
        match tracker.observe(elapsed_ms, observed) {
            RecoveryAction::Wait => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            RecoveryAction::Recovered(new_pid) => {
                with_gate(|gate| gate.finish());
                tracing::info!(
                    event = "renderer_recycle_recovered",
                    old_pid,
                    new_pid,
                    elapsed_ms,
                    fallback_reload = tracker.reload_requested(),
                    "renderer recycle: new WebContent pid {new_pid} after {elapsed_ms} ms"
                );
                return RecycleOutcome {
                    status: RecycleStatus::Recycled,
                    reason: None,
                    old_pid: Some(old_pid),
                    new_pid: Some(new_pid),
                    fallback_reload: tracker.reload_requested(),
                    recovered: true,
                    elapsed_ms,
                };
            }
            RecoveryAction::RequestReload => {
                tracing::warn!(
                    event = "renderer_recycle_fallback_reload",
                    old_pid,
                    elapsed_ms,
                    "renderer recycle: WebContent did not return in {elapsed_ms} ms; reloading webview"
                );
                if let Err(error) = window.reload() {
                    tracing::warn!(
                        event = "renderer_recycle_reload_error",
                        old_pid,
                        error = %error,
                        "renderer recycle: reload request failed: {error}"
                    );
                }
            }
            RecoveryAction::Failed => {
                with_gate(|gate| gate.finish());
                tracing::error!(
                    event = "renderer_recycle_failed",
                    reason = "recovery-timeout",
                    old_pid,
                    elapsed_ms,
                    fallback_reload = true,
                    "renderer recycle: no new WebContent after fallback reload ({elapsed_ms} ms)"
                );
                return RecycleOutcome {
                    status: RecycleStatus::Failed,
                    reason: Some("recovery-timeout".to_string()),
                    old_pid: Some(old_pid),
                    new_pid: None,
                    fallback_reload: true,
                    recovered: false,
                    elapsed_ms,
                };
            }
        }
    }
}

/// Ask this app's `WKWebView` which WebContent process it owns. The private
/// `_webProcessIdentifier` selector returns the pid of the WebContent XPC
/// service backing this view (verified on macOS 26; absent returns `None`).
#[cfg(all(feature = "gui", target_os = "macos"))]
fn query_webcontent_pid(window: &tauri::WebviewWindow) -> Result<i32, String> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    window
        .with_webview(move |webview| {
            // SAFETY: `inner()` is this app's live WKWebView pointer and the
            // closure runs on Tauri's main thread via `with_webview`.
            let pid = unsafe { webcontent_pid_from_wkwebview(webview.inner()) };
            let _ = tx.try_send(pid);
        })
        .map_err(|error| format!("with_webview dispatch failed: {error}"))?;
    rx.recv_timeout(std::time::Duration::from_millis(2_500))
        .map_err(|_| "timed out reading WKWebView web process id".to_string())?
        .ok_or_else(|| "WKWebView reported no web process id".to_string())
}

#[cfg(all(feature = "gui", target_os = "macos"))]
unsafe fn webcontent_pid_from_wkwebview(view: *mut std::ffi::c_void) -> Option<i32> {
    if view.is_null() {
        return None;
    }
    use objc2::msg_send;
    use objc2::runtime::{AnyObject, Bool};
    let view = &*(view as *const AnyObject);
    let selector = objc2::sel!(_webProcessIdentifier);
    let responds: Bool = msg_send![view, respondsToSelector: selector];
    if !responds.as_bool() {
        return None;
    }
    let pid: i32 = msg_send![view, _webProcessIdentifier];
    (pid > 0).then_some(pid)
}

#[cfg(all(feature = "gui", target_os = "macos"))]
fn webcontent_executable_path(pid: i32) -> Option<String> {
    let mut buffer = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `buffer` is a valid writable buffer of the declared length.
    let length = unsafe {
        libc::proc_pidpath(
            pid,
            buffer.as_mut_ptr() as *mut libc::c_void,
            buffer.len() as u32,
        )
    };
    if length <= 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&buffer[..length as usize]).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(older: u32, idle: bool) -> RecycleRequest {
        RecycleRequest {
            from_thread_id: Some("long".to_string()),
            to_thread_id: Some("short".to_string()),
            from_older_pages: older,
            idle,
        }
    }

    #[test]
    fn env_default_is_enabled_and_false_values_disable() {
        assert!(enabled_from_env(None));
        assert!(enabled_from_env(Some("")));
        assert!(enabled_from_env(Some("1")));
        assert!(enabled_from_env(Some("true")));
        assert!(!enabled_from_env(Some("0")));
        assert!(!enabled_from_env(Some("false")));
        assert!(!enabled_from_env(Some(" OFF ")));
        assert!(!enabled_from_env(Some("no")));
    }

    #[test]
    fn first_deep_switch_on_macos_proceeds() {
        let policy = Policy::new(true);
        let gate = Gate::new();
        assert_eq!(
            decide(&policy, &gate, &request(10, true), 1_000),
            Decision::Proceed
        );
        assert_eq!(
            decide(&policy, &gate, &request(30, true), 1_000),
            Decision::Proceed
        );
    }

    #[test]
    fn disabled_platform_and_switch_guards_skip() {
        assert_eq!(
            decide(
                &Policy::new(true).with_env(Some("0")),
                &Gate::new(),
                &request(30, true),
                0
            ),
            Decision::Skip(SkipReason::Disabled)
        );
        assert_eq!(
            decide(&Policy::new(false), &Gate::new(), &request(30, true), 0),
            Decision::Skip(SkipReason::UnsupportedPlatform)
        );
        let same = RecycleRequest {
            from_thread_id: Some("a".to_string()),
            to_thread_id: Some("a".to_string()),
            from_older_pages: 30,
            idle: true,
        };
        assert_eq!(
            decide(&Policy::new(true), &Gate::new(), &same, 0),
            Decision::Skip(SkipReason::NoSwitch)
        );
        let missing = RecycleRequest {
            from_thread_id: None,
            to_thread_id: Some("b".to_string()),
            from_older_pages: 30,
            idle: true,
        };
        assert_eq!(
            decide(&Policy::new(true), &Gate::new(), &missing, 0),
            Decision::Skip(SkipReason::NoSwitch)
        );
    }

    #[test]
    fn threshold_is_ten_older_pages() {
        let policy = Policy::new(true);
        let gate = Gate::new();
        assert_eq!(
            decide(&policy, &gate, &request(0, true), 0),
            Decision::Skip(SkipReason::NotDeeplyPaged)
        );
        assert_eq!(
            decide(&policy, &gate, &request(9, true), 0),
            Decision::Skip(SkipReason::NotDeeplyPaged)
        );
        assert_eq!(
            decide(&policy, &gate, &request(10, true), 0),
            Decision::Proceed
        );
    }

    #[test]
    fn busy_request_is_skipped() {
        assert_eq!(
            decide(&Policy::new(true), &Gate::new(), &request(30, false), 0),
            Decision::Skip(SkipReason::Busy)
        );
    }

    #[test]
    fn cooldown_blocks_until_elapsed_and_in_flight_blocks_first() {
        let policy = Policy::new(true);
        let mut gate = Gate::new();
        let first = gate.begin(1_000);
        assert_eq!(first, None);
        assert_eq!(
            decide(&policy, &gate, &request(30, true), 1_001),
            Decision::Skip(SkipReason::InProgress)
        );
        gate.finish();
        assert_eq!(
            decide(
                &policy,
                &gate,
                &request(30, true),
                1_000 + DEFAULT_COOLDOWN_MS - 1
            ),
            Decision::Skip(SkipReason::Cooldown)
        );
        assert_eq!(
            decide(
                &policy,
                &gate,
                &request(30, true),
                1_000 + DEFAULT_COOLDOWN_MS
            ),
            Decision::Proceed
        );
    }

    #[test]
    fn aborted_attempt_does_not_consume_cooldown() {
        let policy = Policy::new(true);
        let mut gate = Gate::new();
        let previous = gate.begin(5_000);
        gate.finish();
        let previous_again = gate.begin(6_000);
        assert_eq!(previous_again, Some(5_000));
        gate.abort(previous_again);
        assert!(!gate.in_flight);
        assert_eq!(gate.last_attempt_ms, Some(5_000));
        assert_eq!(
            decide(
                &policy,
                &gate,
                &request(30, true),
                6_000 + DEFAULT_COOLDOWN_MS
            ),
            Decision::Proceed
        );
        let _ = previous;
    }

    #[test]
    fn pid_selection_rejects_bad_ids_and_accepts_webcontent_path() {
        let path = "/System/Library/Frameworks/WebKit.framework/Versions/A/XPCServices/com.apple.WebKit.WebContent.xpc/Contents/MacOS/com.apple.WebKit.WebContent";
        assert_eq!(select_owned_webcontent_pid(42, 100, Some(path)), Ok(42));
        assert_eq!(
            select_owned_webcontent_pid(0, 100, Some(path)),
            Err(PidRejection::NonPositive)
        );
        assert_eq!(
            select_owned_webcontent_pid(1, 100, Some(path)),
            Err(PidRejection::NonPositive)
        );
        assert_eq!(
            select_owned_webcontent_pid(100, 100, Some(path)),
            Err(PidRejection::SelfProcess)
        );
        assert_eq!(
            select_owned_webcontent_pid(42, 100, Some("/usr/libexec/com.apple.WebKit.GPU")),
            Err(PidRejection::NotWebContent)
        );
        assert_eq!(
            select_owned_webcontent_pid(42, 100, None),
            Err(PidRejection::NotWebContent)
        );
        assert!(is_webcontent_executable_path(
            "/usr/bin/com.apple.WebKit.WebContent"
        ));
        assert!(!is_webcontent_executable_path(
            "/usr/bin/com.apple.WebKit.WebContent.old"
        ));
    }

    #[test]
    fn recovery_waits_for_a_different_new_pid() {
        let mut tracker = RecoveryTracker::new(10, 4_000, 6_000);
        assert_eq!(tracker.observe(0, None), RecoveryAction::Wait);
        assert_eq!(tracker.observe(100, Some(10)), RecoveryAction::Wait);
        assert_eq!(tracker.observe(3_999, None), RecoveryAction::Wait);
        assert_eq!(
            tracker.observe(500, Some(11)),
            RecoveryAction::Recovered(11)
        );
        assert!(!tracker.reload_requested());
    }

    #[test]
    fn recovery_requests_exactly_one_reload_then_fails_after_settle() {
        let mut tracker = RecoveryTracker::new(10, 4_000, 6_000);
        assert_eq!(tracker.observe(4_000, None), RecoveryAction::RequestReload);
        assert!(tracker.reload_requested());
        assert_eq!(tracker.observe(4_050, Some(10)), RecoveryAction::Wait);
        assert_eq!(tracker.observe(9_999, None), RecoveryAction::Wait);
        assert_eq!(tracker.observe(10_000, None), RecoveryAction::Failed);
        assert_eq!(tracker.observe(10_100, None), RecoveryAction::Failed);
    }

    #[test]
    fn recovery_accepts_new_pid_after_reload_was_requested() {
        let mut tracker = RecoveryTracker::new(10, 1_000, 2_000);
        assert_eq!(tracker.observe(1_000, None), RecoveryAction::RequestReload);
        assert_eq!(
            tracker.observe(1_300, Some(12)),
            RecoveryAction::Recovered(12)
        );
        assert!(tracker.reload_requested());
    }

    #[test]
    fn outcome_serializes_camel_case_for_the_renderer() {
        let outcome = RecycleOutcome {
            status: RecycleStatus::Recycled,
            reason: None,
            old_pid: Some(7),
            new_pid: Some(8),
            fallback_reload: false,
            recovered: true,
            elapsed_ms: 120,
        };
        let json = serde_json::to_value(&outcome).expect("outcome json");
        assert_eq!(json["status"], "recycled");
        assert_eq!(json["oldPid"], 7);
        assert_eq!(json["newPid"], 8);
        assert_eq!(json["fallbackReload"], false);
        assert_eq!(json["recovered"], true);
        let request: RecycleRequest = serde_json::from_value(serde_json::json!({
            "fromThreadId": "long",
            "toThreadId": "short",
            "fromOlderPages": 30,
            "idle": true
        }))
        .expect("request json");
        assert_eq!(request.from_older_pages, 30);
        assert!(request.idle);
    }
}
