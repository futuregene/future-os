//! Bounded failure episodes shared across Remote transport tasks.
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};
fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Default)]
struct FailureEpisodeState {
    category: String,
    started_at: u64,
    attempts: u64,
    reports: u8,
    last_error: String,
}

#[derive(Default)]
pub struct FailureEpisode(Mutex<FailureEpisodeState>);

#[derive(Default)]
struct LogQuota {
    window_started_at: u64,
    emitted: u8,
}

/// This is intentionally process-wide, rather than an episode field. A
/// broken broker can alternate network/auth/task symptoms and would otherwise
/// reset each individual episode's counter forever. Support logs remain useful
/// without letting a 24-hour outage fill the disk.
static FAILURE_LOG_QUOTAS: LazyLock<Mutex<HashMap<String, LogQuota>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
const FAILURE_LOG_WINDOW_MS: u64 = 24 * 60 * 60 * 1_000;
const MAX_FAILURE_LOGS_PER_CATEGORY: u8 = 16;

fn permit_failure_log(category: &str) -> bool {
    let now = unix_millis();
    let mut quotas = FAILURE_LOG_QUOTAS.lock().unwrap();
    let quota = quotas.entry(category.to_string()).or_default();
    if now.saturating_sub(quota.window_started_at) >= FAILURE_LOG_WINDOW_MS {
        quota.window_started_at = now;
        quota.emitted = 0;
    }
    if quota.emitted >= MAX_FAILURE_LOGS_PER_CATEGORY {
        return false;
    }
    quota.emitted += 1;
    true
}

impl FailureEpisode {
    pub fn record(&self, category: &str, error: impl std::fmt::Display) -> Option<String> {
        let mut episode = self.0.lock().unwrap();
        let error = error.to_string();
        if episode.category != category {
            episode.category = category.to_string();
            episode.started_at = unix_millis();
            episode.attempts = 1;
            episode.reports = 0;
            episode.last_error = error;
            if permit_failure_log(category) {
                episode.reports = 1;
                return Some(format!(
                    "remote: {category} failure episode started [{}]: {}",
                    support_code_for_category(category),
                    episode.last_error
                ));
            }
            return None;
        }
        episode.attempts = episode.attempts.saturating_add(1);
        episode.last_error = error;
        if episode.reports < 15
            && episode.attempts.is_power_of_two()
            && permit_failure_log(category)
        {
            episode.reports += 1;
            return Some(format!(
                "remote: {category} failure persists [{}] (attempt {}): {}",
                support_code_for_category(category),
                episode.attempts,
                episode.last_error
            ));
        }
        None
    }

    pub fn recovered(&self) -> Option<String> {
        let mut episode = self.0.lock().unwrap();
        if episode.category.is_empty() {
            return None;
        }
        let line = permit_failure_log(&episode.category).then(|| {
            format!(
                "remote: {} failure recovered [{}] after {} attempts and {}ms",
                episode.category,
                support_code_for_category(&episode.category),
                episode.attempts,
                unix_millis().saturating_sub(episode.started_at)
            )
        });
        *episode = FailureEpisodeState::default();
        line
    }
}

fn support_code_for_category(category: &str) -> &'static str {
    match category {
        "network" | "credential_network" => "NW001",
        "remote_server" => "SV001",
        "service_authorization" => "AU001",
        "account_authorization" => "AU003",
        "credential_expired" | "credential_connect" => "AU002",
        "slow_consumer" => "RT002",
        "command_subscription" => "RT003",
        "transfer_subscription" => "RT004",
        "event_publish" => "RT005",
        "heartbeat_publish" | "state_publish" => "RT006",
        "web_bind" => "LC002",
        "revoked" => "PA001",
        "local" => "LC001",
        _ => "LC999",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failure_episode_same_category_non_power_of_two_attempt_is_silent() {
        let category = "test_episode_silent";
        let episode = FailureEpisode(Mutex::new(FailureEpisodeState::default()));
        // Attempt 1 (fresh category) and attempt 2 (power of two) both report;
        // attempt 3 is not a power of two, so it falls through to the silent None.
        assert!(episode.record(category, "first").is_some());
        assert!(episode.record(category, "second").is_some());
        assert!(episode.record(category, "third").is_none());
    }
    #[test]
    fn failure_episode_category_switch_after_quota_exhaustion_reports_nothing() {
        // Exhaust the process-wide log quota for a fresh category, then start a
        // new episode with that category: the first `record` resets the episode
        // state but `permit_failure_log` refuses the line, so it returns None.
        let category = "test_episode_switch_quota";
        for _ in 0..MAX_FAILURE_LOGS_PER_CATEGORY {
            assert!(permit_failure_log(category));
        }
        assert!(!permit_failure_log(category));

        let episode = FailureEpisode(Mutex::new(FailureEpisodeState::default()));
        assert!(episode.record(category, "boom").is_none());
    }
    #[test]
    fn support_codes_cover_every_category() {
        assert_eq!(support_code_for_category("network"), "NW001");
        assert_eq!(support_code_for_category("credential_network"), "NW001");
        assert_eq!(support_code_for_category("remote_server"), "SV001");
        assert_eq!(support_code_for_category("service_authorization"), "AU001");
        assert_eq!(support_code_for_category("account_authorization"), "AU003");
        assert_eq!(support_code_for_category("credential_expired"), "AU002");
        assert_eq!(support_code_for_category("credential_connect"), "AU002");
        assert_eq!(support_code_for_category("slow_consumer"), "RT002");
        assert_eq!(support_code_for_category("command_subscription"), "RT003");
        assert_eq!(support_code_for_category("transfer_subscription"), "RT004");
        assert_eq!(support_code_for_category("event_publish"), "RT005");
        assert_eq!(support_code_for_category("heartbeat_publish"), "RT006");
        assert_eq!(support_code_for_category("state_publish"), "RT006");
        assert_eq!(support_code_for_category("web_bind"), "LC002");
        assert_eq!(support_code_for_category("revoked"), "PA001");
        assert_eq!(support_code_for_category("local"), "LC001");
        assert_eq!(support_code_for_category("mystery"), "LC999");
    }
    #[test]
    fn failure_logs_are_bounded_across_alternating_episodes() {
        // The per-episode counter alone is insufficient: alternating category
        // names used to restart it indefinitely. This unique test category
        // exercises the process-level, 24-hour quota.
        let category = "test_alternating_failure_quota";
        for _ in 0..MAX_FAILURE_LOGS_PER_CATEGORY {
            assert!(permit_failure_log(category));
        }
        assert!(!permit_failure_log(category));
    }
}

/// Wall-clock spacing between progress lines inside one drop episode. Progress
/// is reported on the clock, never on the drop count: a count-driven rule (the
/// old power-of-two one) emits a burst of lines in one millisecond and prints
/// values that look like a doubling counter instead of how many events were
/// actually dropped.
const DROP_REPORT_INTERVAL_MS: u64 = 10_000;

/// Lines per episode, the opening line included, so even a multi-hour outage
/// cannot fill the console or a redirected log file.
const MAX_DROP_REPORTS: u8 = 15;

/// Rate-limited drop reporting for the remote event mirror: one line when a
/// drop episode starts, one per [`DROP_REPORT_INTERVAL_MS`] while it persists,
/// one on recovery — instead of the per-event line that flooded the terminal
/// the moment the queue saturated (e.g. NATS offline). Every progress line
/// carries the real cumulative count, so the numbers in the log are the drops
/// that happened. A dropped event is never data loss; the client heals the gap
/// via `get_events_since` backfill.
pub struct DropCounters {
    /// An episode (queue full / NATS offline) is active until a successful enqueue.
    dropping: AtomicBool,
    /// Cumulative drops since the episode started; reset on recovery.
    dropped: AtomicU64,
    /// Number of emitted lines in this episode. Capped so a prolonged outage
    /// can never fill the console or a redirected log file.
    reports: AtomicU8,
    /// When the last line of this episode was emitted, in the caller's clock.
    last_report_ms: AtomicU64,
}

impl DropCounters {
    pub const fn new() -> Self {
        Self {
            dropping: AtomicBool::new(false),
            dropped: AtomicU64::new(0),
            reports: AtomicU8::new(0),
            last_report_ms: AtomicU64::new(0),
        }
    }

    /// Returns the line to print for a dropped event, or `None` while the
    /// episode is being reported at full cadence. Event-driven: called on the
    /// hot path every event passes through, so it keeps reporting even while
    /// the drain task is blocked on `publish().await` and can't reach its own
    /// timer. `now` is the caller's millisecond clock, injected so tests can
    /// advance time deterministically; two drops sharing a millisecond can
    /// therefore never produce two lines.
    pub fn record_drop(
        &self,
        why: &str,
        event_type: &str,
        session_id: &str,
        now: u64,
    ) -> Option<String> {
        let first = !self.dropping.swap(true, Ordering::Relaxed);
        let total = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
        if first {
            self.reports.store(1, Ordering::Relaxed);
            self.last_report_ms.store(now, Ordering::Relaxed);
            return Some(format!(
                "remote: {why}; dropping {event_type} for {session_id} (backfill on reconnect heals the gap)"
            ));
        }
        let last = self.last_report_ms.load(Ordering::Relaxed);
        let elapsed = now.saturating_sub(last);
        if elapsed < DROP_REPORT_INTERVAL_MS
            || self.reports.load(Ordering::Relaxed) >= MAX_DROP_REPORTS
        {
            return None;
        }
        // One thread claims the interval. Without this, two drops in the same
        // millisecond could both read the stale timestamp and both report.
        if self
            .last_report_ms
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return None;
        }
        self.reports.fetch_add(1, Ordering::Relaxed);
        Some(format!(
            "remote: {why}; dropped {total} events so far for {session_id} ({elapsed} ms since the previous report)"
        ))
    }

    /// One-shot recovery line when a drop episode ends (the first event that
    /// enqueues successfully). Returns `None` when no episode was active, and
    /// resets the episode counters so the next episode starts fresh.
    pub fn report_recovery(&self) -> Option<String> {
        if self.dropping.swap(false, Ordering::Relaxed) {
            let dropped = self.dropped.swap(0, Ordering::Relaxed);
            self.reports.store(0, Ordering::Relaxed);
            self.last_report_ms.store(0, Ordering::Relaxed);
            Some(format!(
                "remote: event publish recovered; dropped {dropped} events during the backlog"
            ))
        } else {
            None
        }
    }
}

impl Default for DropCounters {
    fn default() -> Self {
        Self::new()
    }
}
impl DropCounters {
    #[cfg(any(test, feature = "test-support"))]
    pub fn reset_for_test(&self) {
        self.dropping.store(false, Ordering::Relaxed);
        self.dropped.store(0, Ordering::Relaxed);
        self.reports.store(0, Ordering::Relaxed);
        self.last_report_ms.store(0, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod drop_tests {
    use super::*;

    /// The reported total out of a progress line: `dropped N events so far`.
    fn reported_total(line: &str) -> u64 {
        line.split_whitespace()
            .skip_while(|word| *word != "dropped")
            .nth(1)
            .and_then(|word| word.parse().ok())
            .unwrap_or_else(|| panic!("no reported total in: {line}"))
    }

    /// A burst arrives inside one millisecond. The old rule reported at 2, 4, 8
    /// … 2048 here, i.e. a dozen lines in the same millisecond whose values read
    /// as a doubling counter; the totals themselves never said how many events
    /// were dropped. Progress is on the clock now: one line, then nothing until
    /// the interval elapses.
    #[test]
    fn drop_progress_is_reported_on_the_clock_not_at_powers_of_two() {
        let counters = DropCounters::new();
        let burst_at = 1_700_000_000_000;
        let mut lines = Vec::new();
        for _ in 0..4_096 {
            if let Some(line) =
                counters.record_drop("NATS not connected", "tool_delta", "s1", burst_at)
            {
                lines.push(line);
            }
        }
        assert_eq!(
            lines.len(),
            1,
            "a one-millisecond burst must produce exactly the opening line, got: {lines:?}"
        );
        assert!(
            lines[0].contains("dropping tool_delta for s1"),
            "{}",
            lines[0]
        );

        // Ten seconds later the real cumulative count is reported once. The
        // interval is part of the line, so a value twice the previous one can
        // only mean "twice as many drops happened", never a shifted counter.
        let mut next = Vec::new();
        for _ in 0..250 {
            if let Some(line) = counters.record_drop(
                "NATS not connected",
                "tool_delta",
                "s1",
                burst_at + DROP_REPORT_INTERVAL_MS,
            ) {
                next.push(line);
            }
        }
        assert_eq!(next.len(), 1, "one interval, one line, got: {next:?}");
        assert_eq!(reported_total(&next[0]), 4_097);
        assert!(
            next[0].contains(&format!("{DROP_REPORT_INTERVAL_MS} ms since")),
            "{}",
            next[0]
        );
    }

    /// Successive progress lines are the real running total: each one differs
    /// from its predecessor by exactly the drops of that interval, so the log
    /// cannot be mistaken for a doubling (or bit-shifting) counter.
    #[test]
    fn reported_totals_are_running_counts_not_doublings() {
        let counters = DropCounters::new();
        let start = 5_000;
        let per_interval = 7_u64;
        let mut totals = Vec::new();
        if let Some(line) = counters.record_drop("queue full", "tool_delta", "s1", start) {
            assert!(line.contains("dropping tool_delta"), "{line}");
        }
        for interval in 1..=5_u64 {
            for drop in 0..per_interval {
                // The first drop of an interval is the one whose timestamp
                // opens the interval; the rest of the interval keeps quiet.
                let at = start + interval * DROP_REPORT_INTERVAL_MS + drop.min(1);
                if let Some(line) = counters.record_drop("queue full", "tool_delta", "s1", at) {
                    totals.push(reported_total(&line));
                }
            }
        }
        assert_eq!(totals.len(), 5, "one line per interval: {totals:?}");
        for (index, total) in totals.iter().copied().enumerate() {
            let expected = 2 + per_interval * index as u64;
            assert_eq!(total, expected, "the total is the real running count");
            if index > 0 {
                let previous = totals[index - 1];
                assert!(total > previous, "the total never goes backwards");
                assert_ne!(total, previous * 2, "no line may look like a doubling");
            }
        }
    }

    /// Two drops with the same timestamp never produce two lines, whatever the
    /// interval state: the timestamp is claimed atomically.
    #[test]
    fn two_drops_in_one_millisecond_never_emit_two_progress_lines() {
        let counters = DropCounters::new();
        let start = 9_000_000;
        assert!(counters
            .record_drop("queue full", "tool_delta", "s1", start)
            .is_some());
        let later = start + DROP_REPORT_INTERVAL_MS;
        let lines: Vec<_> = (0..2)
            .filter_map(|_| counters.record_drop("queue full", "tool_delta", "s1", later))
            .collect();
        assert_eq!(lines.len(), 1, "got: {lines:?}");
        assert_eq!(reported_total(&lines[0]), 2);
    }

    #[test]
    fn a_prolonged_episode_is_capped_and_starts_fresh_after_recovery() {
        let counters = DropCounters::new();
        let start = 1_000;
        let mut lines = 0_usize;
        if counters
            .record_drop("NATS not connected", "tool_delta", "s1", start)
            .is_some()
        {
            lines += 1;
        }
        for interval in 1..=60_u64 {
            if counters
                .record_drop(
                    "NATS not connected",
                    "tool_delta",
                    "s1",
                    start + interval * DROP_REPORT_INTERVAL_MS,
                )
                .is_some()
            {
                lines += 1;
            }
        }
        assert_eq!(lines, MAX_DROP_REPORTS as usize, "a capped episode");

        let recovery = counters.report_recovery().expect("recovery line");
        assert!(recovery.contains("dropped 61 events"), "{recovery}");
        // The next episode reports again from its own clock, not from the
        // outage that just ended.
        assert!(counters
            .record_drop("queue full", "tool_delta", "s1", 50_000)
            .is_some());
    }

    #[test]
    fn drop_log_reports_recovery_and_resets() {
        let counters = DropCounters::new();

        counters.record_drop("NATS not connected", "tool_delta", "s1", 1_000);
        let line = counters
            .report_recovery()
            .expect("recovery after an active episode reports");
        assert!(line.contains("dropped 1 events"), "got: {line}");

        // No episode active: recovery is silent and counters stay zero.
        assert!(counters.report_recovery().is_none());

        // The next episode starts fresh: the first drop logs again.
        assert!(counters
            .record_drop("queue full", "tool_delta", "s1", 2_000)
            .is_some());
    }
}
