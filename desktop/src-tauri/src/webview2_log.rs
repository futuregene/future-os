//! Bounded logging for wry's Windows WebView2 script-evaluation failures.
//!
//! Every script evaluation that WebView2 rejects (`0x8007139F`,
//! `ERROR_INVALID_STATE`) is logged by `tauri-runtime-wry` as one
//! `log::error!` record whose message is wry's Display text
//! (`WebView2 error: WindowsError(...)`). Tauri evaluates scripts for every
//! IPC response and event emission, so a webview stuck in that state turns each
//! frontend poll into another line — about ten per second in the Windows
//! report, rotating the desktop log.
//!
//! This module wraps the global `log` logger (installed before
//! `future_logging::prepare` sets up tracing): the first failure is logged
//! immediately, then at most one structured summary per
//! [`SUMMARY_INTERVAL_MS`] carries the number of suppressed repeats, plus one
//! process-wide snapshot of the main window state. A crash also drives a
//! bounded recovery policy: one in-place reload, then one main-window/webview
//! rebuild (which starts a fresh WebView2 browser process), then a cooldown
//! before another episode, logging one structured outcome per action. Other
//! records pass through to `tracing-log`'s `LogTracer` unchanged.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// wry formats `Error::WebView2Error` as `"WebView2 error: {0}"`
/// (`wry/src/error.rs`); `tauri-runtime-wry` logs that Display text.
pub(crate) const WRY_PREFIX: &str = "WebView2 error:";
/// Minimum gap between two emitted lines while the failure keeps repeating.
pub(crate) const SUMMARY_INTERVAL_MS: u64 = 60_000;

/// Delay before a scheduled recovery action runs, so one failure burst is
/// handled once and the state snapshot wins the log order.
pub(crate) const RECOVERY_ACTION_DELAY_MS: u64 = 200;
/// After requesting a reload, wait for failures to stop before rebuilding.
pub(crate) const RECOVERY_RELOAD_SETTLE_MS: u64 = 5_000;
/// After rebuilding the webview, wait before declaring recovery exhausted.
pub(crate) const RECOVERY_RECREATE_SETTLE_MS: u64 = 5_000;
/// A quiet gap this long starts a fresh recovery episode.
pub(crate) const RECOVERY_QUIET_RESET_MS: u64 = 60_000;
/// Pause between exhausted episodes; keeps retries bounded over a long crash.
pub(crate) const RECOVERY_EXHAUSTED_COOLDOWN_MS: u64 = 10 * 60_000;
/// Upper bound on waiting for the destroyed main window to leave Tauri's map.
pub(crate) const RECOVERY_DESTROY_TIMEOUT_MS: u64 = 2_000;

/// Recovery action chosen by [`RecoveryPolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecoveryAction {
    /// Cheap in-place recovery; WebView2 may restart its browser process.
    Reload,
    /// Rebuild the main window/webview after a browser-process crash.
    Recreate,
}

impl RecoveryAction {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Reload => "reload",
            Self::Recreate => "recreate",
        }
    }

    fn success_outcome(self) -> &'static str {
        match self {
            Self::Reload => "requested",
            Self::Recreate => "rebuilt",
        }
    }
}

/// Bounded recovery log/wake-up emitted by the pure state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecoveryEvent {
    Trigger {
        action: RecoveryAction,
        attempt: u32,
        episode: u32,
    },
    Exhausted {
        episode: u32,
        total_errors: u64,
    },
}

/// Per-process crash recovery policy: a first failure requests one reload;
/// failures that persist past [`RECOVERY_RELOAD_SETTLE_MS`] request one
/// main-window rebuild; persistent failures after that are declared exhausted
/// once, then retry only after [`RECOVERY_EXHAUSTED_COOLDOWN_MS`]. A quiet gap
/// of [`RECOVERY_QUIET_RESET_MS`] starts a fresh episode. Every branch is
/// time-bounded (or triggered by a later error), so no task loop can spin.
#[derive(Debug)]
pub(crate) struct RecoveryPolicy {
    last_error_ms: Option<u64>,
    last_action_ms: Option<u64>,
    step: u8,
    exhausted: bool,
    episode: u32,
    total_errors: u64,
}

impl RecoveryPolicy {
    pub(crate) fn new() -> Self {
        Self {
            last_error_ms: None,
            last_action_ms: None,
            step: 0,
            exhausted: false,
            episode: 0,
            total_errors: 0,
        }
    }

    pub(crate) fn observe(&mut self, now_ms: u64) -> Option<RecoveryEvent> {
        self.total_errors += 1;
        let quiet = self
            .last_error_ms
            .is_none_or(|last| now_ms.saturating_sub(last) >= RECOVERY_QUIET_RESET_MS);
        self.last_error_ms = Some(now_ms);
        if quiet {
            self.step = 0;
            self.exhausted = false;
            self.last_action_ms = None;
        }
        match self.step {
            0 => {
                self.episode += 1;
                self.step = 1;
                self.last_action_ms = Some(now_ms);
                Some(RecoveryEvent::Trigger {
                    action: RecoveryAction::Reload,
                    attempt: 1,
                    episode: self.episode,
                })
            }
            1 => {
                let last_action = self.last_action_ms.unwrap_or(now_ms);
                if now_ms.saturating_sub(last_action) >= RECOVERY_RELOAD_SETTLE_MS {
                    self.step = 2;
                    self.last_action_ms = Some(now_ms);
                    Some(RecoveryEvent::Trigger {
                        action: RecoveryAction::Recreate,
                        attempt: 2,
                        episode: self.episode,
                    })
                } else {
                    None
                }
            }
            2 => {
                let last_action = self.last_action_ms.unwrap_or(now_ms);
                let elapsed = now_ms.saturating_sub(last_action);
                if elapsed
                    >= RECOVERY_RECREATE_SETTLE_MS.saturating_add(RECOVERY_EXHAUSTED_COOLDOWN_MS)
                {
                    self.episode += 1;
                    self.step = 1;
                    self.exhausted = false;
                    self.last_action_ms = Some(now_ms);
                    Some(RecoveryEvent::Trigger {
                        action: RecoveryAction::Reload,
                        attempt: 1,
                        episode: self.episode,
                    })
                } else if elapsed >= RECOVERY_RECREATE_SETTLE_MS && !self.exhausted {
                    self.exhausted = true;
                    Some(RecoveryEvent::Exhausted {
                        episode: self.episode,
                        total_errors: self.total_errors,
                    })
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

/// Result of one recovery action, logged once as a bounded structured event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecoveryOutcome {
    pub(crate) action: RecoveryAction,
    pub(crate) attempt: u32,
    pub(crate) ok: bool,
    pub(crate) error: Option<String>,
    pub(crate) window_present_before: bool,
    pub(crate) window_present_after: bool,
    pub(crate) window_visible: Option<bool>,
}

impl RecoveryOutcome {
    fn succeeded(
        action: RecoveryAction,
        attempt: u32,
        window_present_before: bool,
        window_visible: Option<bool>,
    ) -> Self {
        Self {
            action,
            attempt,
            ok: true,
            error: None,
            window_present_before,
            window_present_after: true,
            window_visible,
        }
    }

    fn failed(
        action: RecoveryAction,
        attempt: u32,
        error: impl Into<String>,
        window_present_before: bool,
        window_present_after: bool,
        window_visible: Option<bool>,
    ) -> Self {
        Self {
            action,
            attempt,
            ok: false,
            error: Some(error.into()),
            window_present_before,
            window_present_after,
            window_visible,
        }
    }

    fn outcome_label(&self) -> &'static str {
        if self.ok {
            self.action.success_outcome()
        } else {
            "failed"
        }
    }
}

/// Set while the main window is destroyed and rebuilt so an `ExitRequested`
/// caused by the temporary zero-window gap does not quit the app.
static RECOVERY_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

pub(crate) fn recovery_in_progress() -> bool {
    RECOVERY_IN_PROGRESS.load(Ordering::SeqCst)
}

/// One accepted failure report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ThrottleReport {
    /// wry's error detail without the `WebView2 error:` Display prefix.
    pub detail: String,
    /// `log` target that emitted the original record.
    pub source_target: String,
    /// Repeats collapsed since the previous emitted report.
    pub suppressed: u64,
    /// Failures observed since the process started, including this one.
    pub total: u64,
    /// True only for the first report of the process.
    pub first: bool,
}

/// The message line emitted for one accepted report. Kept separate from the
/// tracing call so the wording (and its absence of wry's literal prefix) is
/// unit-tested and the Windows log does not keep growing on a stale grep.
pub(crate) fn report_message(report: &ThrottleReport) -> String {
    format!(
        "webview2 script evaluation failed: {} (suppressed {}, total {})",
        report.detail, report.suppressed, report.total
    )
}

/// The detail of a wry WebView2 error record, when `message` is one.
pub(crate) fn parse_wry_error(message: &str) -> Option<&str> {
    message
        .strip_prefix(WRY_PREFIX)
        .map(str::trim_start)
        .filter(|detail| !detail.is_empty())
}

/// Pure per-process throttle: emit immediately when no line has been emitted
/// yet, then only after `interval_ms` has elapsed. Everything in between is
/// counted and reported on the next accepted line.
#[derive(Debug)]
pub(crate) struct ErrorThrottle {
    interval_ms: u64,
    last_emitted_ms: Option<u64>,
    suppressed: u64,
    total: u64,
}

impl ErrorThrottle {
    pub(crate) fn new(interval_ms: u64) -> Self {
        Self {
            interval_ms,
            last_emitted_ms: None,
            suppressed: 0,
            total: 0,
        }
    }

    pub(crate) fn observe(
        &mut self,
        now_ms: u64,
        detail: &str,
        source_target: &str,
    ) -> Option<ThrottleReport> {
        self.total += 1;
        let emit = match self.last_emitted_ms {
            None => true,
            Some(last) => now_ms.saturating_sub(last) >= self.interval_ms,
        };
        if !emit {
            self.suppressed += 1;
            return None;
        }
        let first = self.last_emitted_ms.is_none();
        let suppressed = std::mem::take(&mut self.suppressed);
        self.last_emitted_ms = Some(now_ms);
        Some(ThrottleReport {
            detail: detail.to_owned(),
            source_target: source_target.to_owned(),
            suppressed,
            total: self.total,
            first,
        })
    }
}

/// Where accepted reports go. Production writes tracing events; tests record
/// them without a global subscriber.
pub(crate) trait ReportSink: Send + Sync {
    fn report(&self, report: &ThrottleReport);
    fn recovery(&self, _event: &RecoveryEvent) {}
}

struct TracingSink;

impl ReportSink for TracingSink {
    fn report(&self, report: &ThrottleReport) {
        tracing::error!(
            event = "webview2_eval_error",
            source_target = %report.source_target,
            error = %report.detail,
            suppressed = report.suppressed,
            total = report.total,
            "{}",
            report_message(report)
        );
        if report.first {
            schedule_state_snapshot();
        }
    }

    fn recovery(&self, event: &RecoveryEvent) {
        match *event {
            RecoveryEvent::Trigger {
                action,
                attempt,
                episode,
            } => schedule_recovery(action, attempt, episode),
            RecoveryEvent::Exhausted {
                episode,
                total_errors,
            } => tracing::warn!(
                event = "webview2_eval_error_recovery_exhausted",
                episode,
                total_errors,
                "webview2 eval error recovery exhausted after rebuild; errors stay throttled and the next episode waits for cooldown"
            ),
        }
    }
}

/// One process-wide look at the main window after the first failure. The
/// failing evaluation is handled on the event loop's main thread, and Tauri's
/// window getters dispatch back to that thread, so the snapshot runs on a
/// worker after a short delay rather than blocking the caller.
fn schedule_state_snapshot() {
    static SNAPSHOT: std::sync::Once = std::sync::Once::new();
    SNAPSHOT.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("webview2-error-state".to_owned())
            .spawn(|| {
                std::thread::sleep(Duration::from_millis(50));
                log_main_window_state();
            });
    });
}

#[cfg(feature = "gui")]
fn log_main_window_state() {
    use tauri::Manager;

    let Some(app) = crate::gui::APP_HANDLE.get() else {
        tracing::warn!(
            event = "webview2_eval_error_state",
            app_handle_ready = false,
            window_present = false,
            "webview2 eval error state: app handle not ready"
        );
        return;
    };
    match app.get_webview_window("main") {
        Some(window) => tracing::warn!(
            event = "webview2_eval_error_state",
            app_handle_ready = true,
            window_present = true,
            visible = ?window.is_visible(),
            minimized = ?window.is_minimized(),
            focused = ?window.is_focused(),
            title = ?window.title(),
            url = ?window.url(),
            "webview2 eval error state: main window present"
        ),
        None => tracing::warn!(
            event = "webview2_eval_error_state",
            app_handle_ready = true,
            window_present = false,
            "webview2 eval error state: main window missing"
        ),
    }
}

#[cfg(not(feature = "gui"))]
fn log_main_window_state() {}

#[cfg(feature = "gui")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WindowSnapshot {
    pub(crate) visible: bool,
    pub(crate) minimized: bool,
    pub(crate) maximized: bool,
    pub(crate) fullscreen: bool,
    pub(crate) focused: bool,
    pub(crate) size: Option<tauri::PhysicalSize<u32>>,
    pub(crate) position: Option<tauri::PhysicalPosition<i32>>,
    pub(crate) title: Option<String>,
}

#[cfg(feature = "gui")]
struct RecreateGuard;

#[cfg(feature = "gui")]
impl RecreateGuard {
    fn enter() -> Self {
        RECOVERY_IN_PROGRESS.store(true, Ordering::SeqCst);
        Self
    }
}

#[cfg(feature = "gui")]
impl Drop for RecreateGuard {
    fn drop(&mut self) {
        RECOVERY_IN_PROGRESS.store(false, Ordering::SeqCst);
    }
}

#[cfg(feature = "gui")]
trait MainWindowDriver {
    type Window;

    fn main_window(&self) -> Option<Self::Window>;
    fn snapshot(&self, window: &Self::Window) -> WindowSnapshot;
    fn reload(&self, window: &Self::Window) -> Result<(), String>;
    fn destroy(&self, window: &Self::Window) -> Result<(), String>;
    fn build_main(&self, snapshot: &WindowSnapshot) -> Result<(), String>;
}

#[cfg(feature = "gui")]
struct TauriMainWindowDriver<'a, R: tauri::Runtime> {
    app: &'a tauri::AppHandle<R>,
}

#[cfg(feature = "gui")]
impl<R: tauri::Runtime> MainWindowDriver for TauriMainWindowDriver<'_, R> {
    type Window = tauri::WebviewWindow<R>;

    fn main_window(&self) -> Option<Self::Window> {
        use tauri::Manager;
        self.app.get_webview_window("main")
    }

    fn snapshot(&self, window: &Self::Window) -> WindowSnapshot {
        WindowSnapshot {
            visible: window.is_visible().unwrap_or(false),
            minimized: window.is_minimized().unwrap_or(false),
            maximized: window.is_maximized().unwrap_or(false),
            fullscreen: window.is_fullscreen().unwrap_or(false),
            focused: window.is_focused().unwrap_or(false),
            size: window.inner_size().ok(),
            position: window.outer_position().ok(),
            title: window.title().ok(),
        }
    }

    fn reload(&self, window: &Self::Window) -> Result<(), String> {
        window.reload().map_err(|error| error.to_string())
    }

    fn destroy(&self, window: &Self::Window) -> Result<(), String> {
        window.destroy().map_err(|error| error.to_string())
    }

    fn build_main(&self, snapshot: &WindowSnapshot) -> Result<(), String> {
        let mut config = self
            .app
            .config()
            .app
            .windows
            .iter()
            .find(|window| window.label == "main")
            .cloned()
            .ok_or_else(|| "main window config missing".to_owned())?;
        // Build hidden, restore geometry/state, then show only if it was
        // visible before. A tray-hidden crash must not pop the window open.
        config.visible = false;
        let window = tauri::WebviewWindowBuilder::from_config(self.app, &config)
            .and_then(|builder| builder.build())
            .map_err(|error| format!("main window rebuild failed: {error}"))?;
        if let Some(size) = snapshot.size {
            let _ = window.set_size(size);
        }
        if let Some(position) = snapshot.position {
            let _ = window.set_position(position);
        }
        if let Some(title) = snapshot.title.as_deref() {
            let _ = window.set_title(title);
        }
        if snapshot.maximized {
            let _ = window.maximize();
        }
        if snapshot.fullscreen {
            let _ = window.set_fullscreen(true);
        }
        if snapshot.visible {
            let _ = window.show();
            if snapshot.minimized {
                let _ = window.minimize();
            }
            if snapshot.focused {
                let _ = window.set_focus();
            }
        }
        Ok(())
    }
}

#[cfg(feature = "gui")]
fn recover_with_driver<D: MainWindowDriver>(
    driver: &D,
    action: RecoveryAction,
    attempt: u32,
) -> RecoveryOutcome {
    let Some(window) = driver.main_window() else {
        return RecoveryOutcome::failed(action, attempt, "main window missing", false, false, None);
    };
    let snapshot = driver.snapshot(&window);
    match action {
        RecoveryAction::Reload => match driver.reload(&window) {
            Ok(()) => RecoveryOutcome::succeeded(action, attempt, true, Some(snapshot.visible)),
            Err(error) => RecoveryOutcome::failed(
                action,
                attempt,
                format!("reload failed: {error}"),
                true,
                driver.main_window().is_some(),
                Some(snapshot.visible),
            ),
        },
        RecoveryAction::Recreate => {
            let _guard = RecreateGuard::enter();
            if let Err(error) = driver.destroy(&window) {
                return RecoveryOutcome::failed(
                    action,
                    attempt,
                    format!("destroy failed: {error}"),
                    true,
                    driver.main_window().is_some(),
                    Some(snapshot.visible),
                );
            }
            let deadline = Instant::now() + Duration::from_millis(RECOVERY_DESTROY_TIMEOUT_MS);
            while driver.main_window().is_some() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            if driver.main_window().is_some() {
                return RecoveryOutcome::failed(
                    action,
                    attempt,
                    "main window did not close after destroy",
                    true,
                    true,
                    Some(snapshot.visible),
                );
            }
            match driver.build_main(&snapshot) {
                Ok(()) if driver.main_window().is_some() => {
                    RecoveryOutcome::succeeded(action, attempt, true, Some(snapshot.visible))
                }
                Ok(()) => RecoveryOutcome::failed(
                    action,
                    attempt,
                    "main window missing after rebuild",
                    true,
                    false,
                    Some(snapshot.visible),
                ),
                Err(error) => RecoveryOutcome::failed(
                    action,
                    attempt,
                    format!("rebuild failed: {error}"),
                    true,
                    driver.main_window().is_some(),
                    Some(snapshot.visible),
                ),
            }
        }
    }
}

#[cfg(not(feature = "gui"))]
fn schedule_recovery(action: RecoveryAction, attempt: u32, episode: u32) {
    let outcome =
        RecoveryOutcome::failed(action, attempt, "gui feature disabled", false, false, None);
    log_recovery_outcome(&outcome, episode);
}

#[cfg(feature = "gui")]
fn schedule_recovery(action: RecoveryAction, attempt: u32, episode: u32) {
    let spawned = std::thread::Builder::new()
        .name("webview2-recovery".to_owned())
        .spawn(move || {
            std::thread::sleep(Duration::from_millis(RECOVERY_ACTION_DELAY_MS));
            let outcome = perform_recovery(action, attempt);
            log_recovery_outcome(&outcome, episode);
        });
    if let Err(error) = spawned {
        let outcome = RecoveryOutcome::failed(
            action,
            attempt,
            format!("thread spawn failed: {error}"),
            false,
            false,
            None,
        );
        log_recovery_outcome(&outcome, episode);
    }
}

#[cfg(feature = "gui")]
fn perform_recovery(action: RecoveryAction, attempt: u32) -> RecoveryOutcome {
    let Some(app) = crate::gui::APP_HANDLE.get() else {
        return RecoveryOutcome::failed(
            action,
            attempt,
            "app handle not ready",
            false,
            false,
            None,
        );
    };
    let driver = TauriMainWindowDriver { app };
    recover_with_driver(&driver, action, attempt)
}

fn log_recovery_outcome(outcome: &RecoveryOutcome, episode: u32) {
    let error = outcome.error.as_deref().unwrap_or("");
    tracing::warn!(
        event = "webview2_eval_error_recovery",
        action = outcome.action.as_str(),
        attempt = outcome.attempt,
        episode,
        outcome = outcome.outcome_label(),
        error,
        window_present_before = outcome.window_present_before,
        window_present_after = outcome.window_present_after,
        window_visible = ?outcome.window_visible,
        "webview2 eval error recovery: {} {}{}",
        outcome.action.as_str(),
        outcome.outcome_label(),
        if error.is_empty() {
            String::new()
        } else {
            format!(": {error}")
        }
    );
}

/// `log::Log` wrapper installed before tracing is prepared.
pub(crate) struct WebView2Log {
    inner: Box<dyn log::Log>,
    throttle: Mutex<ErrorThrottle>,
    recovery: Mutex<RecoveryPolicy>,
    clock: Box<dyn Fn() -> u64 + Send + Sync>,
    sink: Arc<dyn ReportSink>,
}

impl WebView2Log {
    pub(crate) fn new(
        inner: Box<dyn log::Log>,
        interval_ms: u64,
        clock: Box<dyn Fn() -> u64 + Send + Sync>,
        sink: Arc<dyn ReportSink>,
    ) -> Self {
        Self {
            inner,
            throttle: Mutex::new(ErrorThrottle::new(interval_ms)),
            recovery: Mutex::new(RecoveryPolicy::new()),
            clock,
            sink,
        }
    }

    fn handle_webview2_error(&self, detail: &str, source_target: &str) {
        let now_ms = (self.clock)();
        let report = {
            let mut throttle = self
                .throttle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            throttle.observe(now_ms, detail, source_target)
        };
        if let Some(report) = report {
            self.sink.report(&report);
        }
        let recovery_event = {
            let mut recovery = self
                .recovery
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            recovery.observe(now_ms)
        };
        if let Some(event) = recovery_event {
            self.sink.recovery(&event);
        }
    }
}

impl log::Log for WebView2Log {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        self.inner.enabled(metadata)
    }

    fn log(&self, record: &log::Record<'_>) {
        if record.level() == log::Level::Error {
            let message = record.args().to_string();
            if let Some(detail) = parse_wry_error(&message) {
                self.handle_webview2_error(detail, record.target());
                return;
            }
        }
        self.inner.log(record);
    }

    fn flush(&self) {
        self.inner.flush();
    }
}

/// Make the wrapper the global `log` logger. Must run before
/// `future_logging::prepare`: that setup's `tracing-log` `TryInit` sets the
/// tracing subscriber first and then leaves this logger authoritative when its
/// own `LogTracer::init()` reports an existing logger. A logger installed by an
/// embedding caller remains authoritative, so a failure here is not fatal.
pub(crate) fn install() {
    let started = Instant::now();
    let logger = WebView2Log::new(
        Box::new(tracing_log::LogTracer::new()),
        SUMMARY_INTERVAL_MS,
        Box::new(move || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)),
        Arc::new(TracingSink),
    );
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        // The tracing filter still decides; this only lets records reach the
        // wrapper so it can collapse WebView2 failures and pass the rest on.
        log::set_max_level(log::LevelFilter::Trace);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use log::Log;
    use std::sync::atomic::{AtomicU64, Ordering};

    const SAMPLE: &str = "WebView2 error: WindowsError(Error { code: HRESULT(0x8007139F), message: \"组或资源的状态不是执行请求操作的正确状态。\" })";
    const SAMPLE_DETAIL: &str =
        "WindowsError(Error { code: HRESULT(0x8007139F), message: \"组或资源的状态不是执行请求操作的正确状态。\" })";

    #[derive(Default)]
    struct InnerRecords(Mutex<Vec<String>>);

    impl log::Log for InnerRecords {
        fn enabled(&self, _metadata: &log::Metadata<'_>) -> bool {
            true
        }

        fn log(&self, record: &log::Record<'_>) {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(record.args().to_string());
        }

        fn flush(&self) {}
    }

    struct SharedInner(Arc<InnerRecords>);

    impl log::Log for SharedInner {
        fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
            self.0.enabled(metadata)
        }

        fn log(&self, record: &log::Record<'_>) {
            self.0.log(record);
        }

        fn flush(&self) {}
    }

    #[derive(Default)]
    struct SinkReports(Mutex<Vec<ThrottleReport>>, Mutex<Vec<RecoveryEvent>>);

    impl ReportSink for SinkReports {
        fn report(&self, report: &ThrottleReport) {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(report.clone());
        }

        fn recovery(&self, event: &RecoveryEvent) {
            self.1
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(*event);
        }
    }

    fn fixture() -> (
        WebView2Log,
        Arc<InnerRecords>,
        Arc<SinkReports>,
        Arc<AtomicU64>,
    ) {
        let inner = Arc::new(InnerRecords::default());
        let sink = Arc::new(SinkReports::default());
        let clock = Arc::new(AtomicU64::new(0));
        let clock_for_log = clock.clone();
        let logger = WebView2Log::new(
            Box::new(SharedInner(inner.clone())),
            SUMMARY_INTERVAL_MS,
            Box::new(move || clock_for_log.load(Ordering::SeqCst)),
            sink.clone(),
        );
        (logger, inner, sink, clock)
    }

    fn push_record(logger: &WebView2Log, level: log::Level, target: &str, message: &str) {
        let args = format_args!("{message}");
        let record = log::Record::builder()
            .args(args)
            .level(level)
            .target(target)
            .build();
        logger.log(&record);
    }

    fn push_error(logger: &WebView2Log, message: &str) {
        push_record(logger, log::Level::Error, "tauri_runtime_wry", message);
    }

    fn reports(sink: &SinkReports) -> Vec<ThrottleReport> {
        sink.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn recovery_events(sink: &SinkReports) -> Vec<RecoveryEvent> {
        sink.1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    #[test]
    fn bursts_of_webview2_errors_become_one_line_per_minute() {
        let (logger, inner, sink, clock) = fixture();
        for _ in 0..100 {
            push_error(&logger, SAMPLE);
        }
        let emitted = reports(&sink);
        assert_eq!(
            emitted.len(),
            1,
            "a burst must collapse to one report, got {}",
            emitted.len()
        );
        assert_eq!(emitted[0].detail, SAMPLE_DETAIL);
        assert_eq!(emitted[0].source_target, "tauri_runtime_wry");
        assert_eq!(emitted[0].suppressed, 0);
        assert_eq!(emitted[0].total, 1);
        assert!(emitted[0].first);
        assert!(
            inner.0.lock().unwrap().is_empty(),
            "collapsed records must not also reach the inner logger"
        );
        assert_eq!(
            recovery_events(&sink),
            vec![RecoveryEvent::Trigger {
                action: RecoveryAction::Reload,
                attempt: 1,
                episode: 1,
            }],
            "a burst must schedule exactly one recovery action"
        );

        clock.store(30_000, Ordering::SeqCst);
        for _ in 0..50 {
            push_error(&logger, SAMPLE);
        }
        assert_eq!(
            reports(&sink).len(),
            1,
            "errors inside the window stay suppressed"
        );

        clock.store(60_000, Ordering::SeqCst);
        push_error(&logger, SAMPLE);
        let emitted = reports(&sink);
        assert_eq!(emitted.len(), 2);
        assert_eq!(emitted[1].suppressed, 149);
        assert_eq!(emitted[1].total, 151);
        assert!(!emitted[1].first);
    }

    #[test]
    fn other_log_records_reach_the_inner_logger_unchanged() {
        let (logger, inner, sink, _clock) = fixture();
        push_record(&logger, log::Level::Info, "tauri_runtime_wry", "started");
        push_record(
            &logger,
            log::Level::Error,
            "tauri_runtime_wry",
            "failed to reload: WebView2 error: boom",
        );
        assert!(reports(&sink).is_empty());
        assert_eq!(
            *inner.0.lock().unwrap(),
            vec![
                "started".to_owned(),
                "failed to reload: WebView2 error: boom".to_owned()
            ]
        );
    }

    #[test]
    fn emitted_message_keeps_detail_without_wrys_literal_prefix() {
        let report = ThrottleReport {
            detail: "WindowsError(Error { code: HRESULT(0x8007139F), message: \"invalid state\" })"
                .to_owned(),
            source_target: "tauri_runtime_wry".to_owned(),
            suppressed: 11_957,
            total: 11_958,
            first: false,
        };
        let message = report_message(&report);
        assert!(
            !message.to_ascii_lowercase().contains("webview2 error"),
            "{message}"
        );
        assert!(message.contains("0x8007139F"), "{message}");
        assert!(message.contains("suppressed 11957"), "{message}");
        assert!(message.contains("total 11958"), "{message}");
    }

    #[test]
    fn parses_only_the_wry_eval_error_display() {
        assert_eq!(parse_wry_error(SAMPLE), Some(SAMPLE_DETAIL));
        assert_eq!(parse_wry_error("WebView2 error: "), None);
        assert_eq!(parse_wry_error("WebView2 error"), None);
        assert_eq!(parse_wry_error("failed to reload: WebView2 error: x"), None);
    }

    #[test]
    fn persistent_errors_request_one_reload_then_one_rebuild_then_pause() {
        let (logger, _inner, sink, clock) = fixture();

        push_error(&logger, SAMPLE);
        assert_eq!(
            recovery_events(&sink),
            vec![RecoveryEvent::Trigger {
                action: RecoveryAction::Reload,
                attempt: 1,
                episode: 1,
            }]
        );

        clock.store(1_000, Ordering::SeqCst);
        push_error(&logger, SAMPLE);
        assert_eq!(
            recovery_events(&sink).len(),
            1,
            "errors during the reload settle window must not request another action"
        );

        clock.store(RECOVERY_RELOAD_SETTLE_MS, Ordering::SeqCst);
        push_error(&logger, SAMPLE);
        assert_eq!(
            recovery_events(&sink).last(),
            Some(&RecoveryEvent::Trigger {
                action: RecoveryAction::Recreate,
                attempt: 2,
                episode: 1,
            })
        );

        clock.store(RECOVERY_RELOAD_SETTLE_MS + 1_000, Ordering::SeqCst);
        push_error(&logger, SAMPLE);
        assert_eq!(recovery_events(&sink).len(), 2);

        let exhausted_at = RECOVERY_RELOAD_SETTLE_MS + RECOVERY_RECREATE_SETTLE_MS;
        clock.store(exhausted_at, Ordering::SeqCst);
        push_error(&logger, SAMPLE);
        assert_eq!(
            recovery_events(&sink).last(),
            Some(&RecoveryEvent::Exhausted {
                episode: 1,
                total_errors: 5,
            })
        );

        clock.store(exhausted_at + 1, Ordering::SeqCst);
        push_error(&logger, SAMPLE);
        assert_eq!(
            recovery_events(&sink).len(),
            3,
            "exhaustion is reported once, not on every later error"
        );

        let next_episode_at = RECOVERY_RELOAD_SETTLE_MS
            + RECOVERY_RECREATE_SETTLE_MS
            + RECOVERY_EXHAUSTED_COOLDOWN_MS;
        clock.store(next_episode_at, Ordering::SeqCst);
        push_error(&logger, SAMPLE);
        assert_eq!(
            recovery_events(&sink).last(),
            Some(&RecoveryEvent::Trigger {
                action: RecoveryAction::Reload,
                attempt: 1,
                episode: 2,
            }),
            "a long-lived failure retries only after the cooldown"
        );
    }

    #[test]
    fn quiet_gap_starts_a_new_recovery_episode() {
        let mut policy = RecoveryPolicy::new();
        assert_eq!(
            policy.observe(0),
            Some(RecoveryEvent::Trigger {
                action: RecoveryAction::Reload,
                attempt: 1,
                episode: 1,
            })
        );
        assert_eq!(policy.observe(1_000), None);
        assert_eq!(
            policy.observe(1_000 + RECOVERY_QUIET_RESET_MS),
            Some(RecoveryEvent::Trigger {
                action: RecoveryAction::Reload,
                attempt: 1,
                episode: 2,
            }),
            "a later crash after a quiet gap gets a fresh reload/rebuild budget"
        );
    }

    #[cfg(feature = "gui")]
    static RECOVERY_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[cfg(feature = "gui")]
    fn lock_recovery() -> std::sync::MutexGuard<'static, ()> {
        RECOVERY_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(feature = "gui")]
    fn sample_snapshot() -> WindowSnapshot {
        WindowSnapshot {
            visible: false,
            minimized: true,
            maximized: false,
            fullscreen: false,
            focused: false,
            size: Some(tauri::PhysicalSize::new(1440, 960)),
            position: Some(tauri::PhysicalPosition::new(10, 20)),
            title: Some("FutureOS".to_owned()),
        }
    }

    #[cfg(feature = "gui")]
    struct FakeDriver {
        present: std::cell::Cell<bool>,
        reload_result: Result<(), String>,
        destroy_result: Result<(), String>,
        build_result: Result<(), String>,
        calls: std::cell::RefCell<Vec<&'static str>>,
        built_snapshots: std::cell::RefCell<Vec<WindowSnapshot>>,
        guard_during_build: std::cell::Cell<Option<bool>>,
    }

    #[cfg(feature = "gui")]
    impl FakeDriver {
        fn new(present: bool) -> Self {
            Self {
                present: std::cell::Cell::new(present),
                reload_result: Ok(()),
                destroy_result: Ok(()),
                build_result: Ok(()),
                calls: std::cell::RefCell::new(Vec::new()),
                built_snapshots: std::cell::RefCell::new(Vec::new()),
                guard_during_build: std::cell::Cell::new(None),
            }
        }

        fn calls(&self) -> Vec<&'static str> {
            self.calls.borrow().clone()
        }
    }

    #[cfg(feature = "gui")]
    impl MainWindowDriver for FakeDriver {
        type Window = ();

        fn main_window(&self) -> Option<Self::Window> {
            self.present.get().then_some(())
        }

        fn snapshot(&self, _window: &Self::Window) -> WindowSnapshot {
            self.calls.borrow_mut().push("snapshot");
            sample_snapshot()
        }

        fn reload(&self, _window: &Self::Window) -> Result<(), String> {
            self.calls.borrow_mut().push("reload");
            self.reload_result.clone()
        }

        fn destroy(&self, _window: &Self::Window) -> Result<(), String> {
            self.calls.borrow_mut().push("destroy");
            if self.destroy_result.is_ok() {
                self.present.set(false);
            }
            self.destroy_result.clone()
        }

        fn build_main(&self, snapshot: &WindowSnapshot) -> Result<(), String> {
            self.calls.borrow_mut().push("build");
            self.guard_during_build.set(Some(recovery_in_progress()));
            if self.build_result.is_ok() {
                self.built_snapshots.borrow_mut().push(snapshot.clone());
                self.present.set(true);
            }
            self.build_result.clone()
        }
    }

    #[cfg(feature = "gui")]
    #[test]
    fn reload_action_reloads_the_main_window_and_reports_it() {
        let _lock = lock_recovery();
        let driver = FakeDriver::new(true);
        let outcome = recover_with_driver(&driver, RecoveryAction::Reload, 1);
        assert!(outcome.ok, "{outcome:?}");
        assert_eq!(outcome.action, RecoveryAction::Reload);
        assert_eq!(outcome.attempt, 1);
        assert!(outcome.window_present_before);
        assert!(outcome.window_present_after);
        assert_eq!(outcome.window_visible, Some(false));
        assert_eq!(driver.calls(), vec!["snapshot", "reload"]);
    }

    #[cfg(feature = "gui")]
    #[test]
    fn tauri_driver_reloads_a_mock_main_window() {
        let _lock = lock_recovery();
        let app = tauri::test::mock_builder()
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .expect("build mock app");
        let _window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("build mock webview");
        let driver = TauriMainWindowDriver { app: app.handle() };
        let outcome = recover_with_driver(&driver, RecoveryAction::Reload, 1);
        assert!(outcome.ok, "{outcome:?}");
        assert!(outcome.window_present_before);
        assert!(outcome.window_present_after);
    }

    #[cfg(feature = "gui")]
    #[test]
    fn tauri_driver_builds_a_replacement_main_window_from_config() {
        use tauri::Manager;

        let _lock = lock_recovery();
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        let config = tauri::utils::config::WindowConfig {
            label: "main".to_owned(),
            ..Default::default()
        };
        context.config_mut().app.windows.push(config);
        let app = tauri::test::mock_builder()
            .build(context)
            .expect("build mock app");
        let driver = TauriMainWindowDriver { app: app.handle() };
        let mut snapshot = sample_snapshot();
        snapshot.visible = true;
        driver
            .build_main(&snapshot)
            .expect("build the replacement main window");
        assert!(
            app.get_webview_window("main").is_some(),
            "rebuild must register a new main window"
        );
    }

    #[cfg(feature = "gui")]
    #[test]
    fn recreate_action_destroys_waits_builds_and_preserves_a_hidden_window() {
        let _lock = lock_recovery();
        let driver = FakeDriver::new(true);
        let outcome = recover_with_driver(&driver, RecoveryAction::Recreate, 2);
        assert!(outcome.ok, "{outcome:?}");
        assert_eq!(outcome.action, RecoveryAction::Recreate);
        assert_eq!(outcome.attempt, 2);
        assert!(outcome.window_present_before);
        assert!(outcome.window_present_after);
        assert_eq!(outcome.window_visible, Some(false));
        assert_eq!(driver.calls(), vec!["snapshot", "destroy", "build"]);
        assert_eq!(driver.guard_during_build.get(), Some(true));
        assert_eq!(
            driver.built_snapshots.borrow().as_slice(),
            std::slice::from_ref(&sample_snapshot())
        );
        assert!(
            !recovery_in_progress(),
            "the exit-prevention guard must clear after the rebuild"
        );
    }

    #[cfg(feature = "gui")]
    #[test]
    fn recreate_failure_is_reported_and_clears_the_guard() {
        let _lock = lock_recovery();
        let mut driver = FakeDriver::new(true);
        driver.build_result = Err("no webview".to_owned());
        let outcome = recover_with_driver(&driver, RecoveryAction::Recreate, 2);
        assert!(!outcome.ok);
        assert_eq!(outcome.outcome_label(), "failed");
        assert!(
            outcome
                .error
                .as_deref()
                .is_some_and(|error| error.contains("no webview")),
            "{outcome:?}"
        );
        assert!(outcome.window_present_before);
        assert!(!outcome.window_present_after);
        assert_eq!(driver.calls(), vec!["snapshot", "destroy", "build"]);
        assert!(!recovery_in_progress());
    }

    #[cfg(feature = "gui")]
    #[test]
    fn reload_action_reports_a_missing_main_window_without_touching_it() {
        let _lock = lock_recovery();
        let driver = FakeDriver::new(false);
        let outcome = recover_with_driver(&driver, RecoveryAction::Reload, 1);
        assert!(!outcome.ok);
        assert_eq!(outcome.error.as_deref(), Some("main window missing"));
        assert!(!outcome.window_present_before);
        assert!(!outcome.window_present_after);
        assert_eq!(outcome.window_visible, None);
        assert!(driver.calls().is_empty());
        assert!(!recovery_in_progress());
    }
}
