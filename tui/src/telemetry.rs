//! TUI-side wiring for the shared privacy-minimal client telemetry.
//!
//! The shared `future-telemetry` crate owns the wire contract, local state and
//! the once-per-local-day send. This module supplies build info and hooks the
//! workbench's launch, input activity, message, run outcome and panic paths.

use std::time::{Duration, Instant};

use future_telemetry::{ClientInfo, CrashInput, Snapshot};

/// Surface name for the interactive terminal UI.
pub const SURFACE: &str = future_telemetry::SURFACE_TUI;

/// How long after the last keypress the TUI still counts as in use.
const IDLE_CUTOFF: Duration = Duration::from_secs(5 * 60);

/// Build info attached to every TUI telemetry request.
pub fn client_info(locale: &str) -> ClientInfo {
    let channel = if crate::version::is_release() {
        if crate::version::VERSION.ends_with("+local") {
            "local"
        } else {
            "release"
        }
    } else {
        "dev"
    };
    ClientInfo {
        app_version: crate::version::VERSION.to_string(),
        channel: channel.to_string(),
        locale: locale.to_string(),
    }
}

/// Record this TUI launch.
pub fn record_launch() {
    future_telemetry::record_launch(SURFACE);
}

/// Count one user-submitted prompt and the first-use milestones.
pub fn record_user_message() {
    future_telemetry::record_module(SURFACE, "chat");
    future_telemetry::record_counter(SURFACE, "user_messages", 1);
    future_telemetry::record_milestone(SURFACE, "first_message");
}

/// Record a finished run as seen by the TUI.
pub fn record_run_terminal(completed: bool) {
    if completed {
        future_telemetry::record_counter(SURFACE, "runs_completed", 1);
        future_telemetry::record_milestone(SURFACE, "first_run_success");
    } else {
        future_telemetry::record_counter(SURFACE, "runs_failed", 1);
    }
}

/// Queue a TUI panic for the next telemetry send. `message` is the panic
/// hook's rendering (`panicked at <file>:<line>:<col>:\n<payload>`).
pub fn record_panic(message: &str, backtrace: &std::backtrace::Backtrace) {
    let (location, payload) = split_panic_message(message);
    let compressed = compress_backtrace(backtrace);
    future_telemetry::queue_crash(
        SURFACE,
        CrashInput {
            kind: future_telemetry::CRASH_PANIC.to_string(),
            location,
            message: Some(payload.to_string()),
            backtrace: (!compressed.is_empty()).then_some(compressed),
            phase: Some("running".to_string()),
            ..Default::default()
        },
    );
}

fn split_panic_message(message: &str) -> (Option<String>, &str) {
    let Some(rest) = message.strip_prefix("panicked at ") else {
        return (None, message);
    };
    let Some((location, payload)) = rest.split_once(":\n") else {
        return (None, message);
    };
    let location = location.trim();
    let location = if location.is_empty() {
        None
    } else {
        Some(location.to_string())
    };
    (location, payload.trim())
}

fn compress_backtrace(backtrace: &std::backtrace::Backtrace) -> String {
    let text = backtrace.to_string();
    let mut frames: Vec<&str> = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty()
            || line.starts_with("stack backtrace:")
            || line.starts_with("note:")
            || line == "at"
        {
            continue;
        }
        if frames.last().copied() == Some(line) {
            continue;
        }
        frames.push(line);
        if frames.len() >= 8 {
            break;
        }
    }
    frames.join("\n")
}

/// Milestone one-shot for the first printed reply (`agent_end` completed).
pub fn milestone_first_run() {
    future_telemetry::record_milestone(SURFACE, "first_run_success");
}

/// Snapshot values only the desktop host can read; the TUI sends none.
pub fn snapshot() -> Option<Snapshot> {
    None
}

/// Send today's aggregate and pending milestones/crashes. Silent on failure.
pub async fn flush_now(
    locale: &str,
) -> Result<future_telemetry::FlushOutcome, future_telemetry::Error> {
    future_telemetry::flush(SURFACE, &client_info(locale), snapshot().as_ref(), None).await
}

/// Background sender: one jittered attempt after launch, then a slow check
/// that catches day rollover while the TUI stays open.
pub fn spawn_periodic(locale: String) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let jitter_secs = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            future_telemetry::device_id().hash(&mut hasher);
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() / 86_400)
                .unwrap_or(0)
                .hash(&mut hasher);
            60 + (hasher.finish() % 240)
        };
        tokio::time::sleep(Duration::from_secs(jitter_secs)).await;
        loop {
            let _ = flush_now(&locale).await;
            tokio::time::sleep(Duration::from_secs(30 * 60)).await;
        }
    })
}

/// Counts a 10-second activity bucket while the TUI has seen input in the
/// last five minutes. The shared store deduplicates buckets, so repeated
/// calls inside one bucket are cheap and harmless.
pub struct ActivityTracker {
    last_input: Option<Instant>,
    last_bucket: Option<i64>,
}

impl ActivityTracker {
    pub fn new() -> Self {
        Self {
            last_input: None,
            last_bucket: None,
        }
    }

    /// Record user input (key, paste, mouse) and mark the current bucket.
    pub fn input(&mut self) {
        self.record_input_at(Instant::now());
    }

    pub fn record_input_at(&mut self, now: Instant) {
        self.last_input = Some(now);
        self.tick_at(now);
    }

    /// Periodic tick (the workbench calls this on every frame tick).
    pub fn tick(&mut self) {
        self.tick_at(Instant::now());
    }

    pub fn tick_at(&mut self, now: Instant) {
        let Some(last) = self.last_input else {
            return;
        };
        if now.saturating_duration_since(last) > IDLE_CUTOFF {
            return;
        }
        let bucket = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64 / future_telemetry::ACTIVE_BUCKET_SECS)
            .unwrap_or(0);
        if self.last_bucket == Some(bucket) {
            return;
        }
        self.last_bucket = Some(bucket);
        future_telemetry::record_activity(SURFACE);
    }
}

impl Default for ActivityTracker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_message_splits_location_from_payload() {
        let (location, payload) =
            split_panic_message("panicked at src/main.rs:12:5:\nboom happened");
        assert_eq!(location.as_deref(), Some("src/main.rs:12:5"));
        assert_eq!(payload, "boom happened");
        let (location, payload) = split_panic_message("plain message");
        assert!(location.is_none());
        assert_eq!(payload, "plain message");
    }

    #[test]
    fn client_info_reports_version() {
        let info = client_info("zh");
        assert_eq!(info.app_version, crate::version::VERSION);
        assert_eq!(info.locale, "zh");
        assert!(matches!(info.channel.as_str(), "release" | "dev" | "local"));
    }
}
