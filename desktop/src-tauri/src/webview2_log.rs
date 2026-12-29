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
//! process-wide snapshot of the main window state. Other records pass through
//! to `tracing-log`'s `LogTracer` unchanged.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// wry formats `Error::WebView2Error` as `"WebView2 error: {0}"`
/// (`wry/src/error.rs`); `tauri-runtime-wry` logs that Display text.
pub(crate) const WRY_PREFIX: &str = "WebView2 error:";
/// Minimum gap between two emitted lines while the failure keeps repeating.
pub(crate) const SUMMARY_INTERVAL_MS: u64 = 60_000;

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

/// `log::Log` wrapper installed before tracing is prepared.
pub(crate) struct WebView2Log {
    inner: Box<dyn log::Log>,
    throttle: Mutex<ErrorThrottle>,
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
    struct SinkReports(Mutex<Vec<ThrottleReport>>);

    impl ReportSink for SinkReports {
        fn report(&self, report: &ThrottleReport) {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(report.clone());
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
}
