//! TEMPORARY: per-segment timing for one remote send.
//!
//! Delete this module and its callers after the measurement it exists for.
//!
//! Enabled only by `FUTURE_SEND_PROBE=1` (read once, so a hot path pays an
//! `Option` check when it is off and nothing else). One row per `prompt` /
//! `continue_run` command lands in the Host's component log — `desktop.log` when
//! embedded in Desktop — carrying every segment, their sum, and the residual
//! between that sum and the command's own wall clock. A non-zero residual is
//! what says "a segment is missing", so the row shows it instead of hiding it.
//!
//! The relay health gate comes first: numbers taken while the link was failing
//! describe the outage, not the send, and a reader has no way to tell them apart
//! afterwards. When the gate is closed the row says so and carries no durations.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long after a relay failure its evidence still disqualifies a measurement.
const HEALTH_WINDOW: Duration = Duration::from_secs(10 * 60);

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("FUTURE_SEND_PROBE").ok().as_deref() == Some("1"))
}

/// Segments collected for the send currently being handled.
static SEGMENTS: Mutex<Vec<(&'static str, u128)>> = Mutex::new(Vec::new());

/// Start a measurement for one command. A no-op unless the probe is on.
pub(crate) fn begin() {
    if !enabled() {
        return;
    }
    if let Ok(mut rows) = SEGMENTS.lock() {
        rows.clear();
    }
}

fn push(name: &'static str, elapsed: Duration) {
    if let Ok(mut rows) = SEGMENTS.lock() {
        rows.push((name, elapsed.as_millis()));
    }
}

/// A step timer: each [`Segmenter::step`] closes the segment before it.
///
/// Separate instances may run in the same send (the remote layer's own
/// preparation, then the Agent bridge's chain); they all append to the one row,
/// in the order the code runs.
pub(crate) struct Segmenter {
    last: Option<Instant>,
}

impl Segmenter {
    pub(crate) fn new() -> Self {
        Self {
            last: enabled().then(Instant::now),
        }
    }

    /// Close the segment that has been running since the previous step.
    #[track_caller]
    pub(crate) fn step(&mut self, name: &'static str) {
        let Some(last) = self.last.replace(Instant::now()) else {
            return;
        };
        push(name, last.elapsed());
    }

    /// Close the last segment without opening a new one.
    pub(crate) fn close(&mut self, name: &'static str) {
        if let Some(last) = self.last.take() {
            push(name, last.elapsed());
        }
    }
}

/// Report one send: every segment, their sum, and the residual against `total`.
pub(crate) fn finish(command: &str, session: &str, total: Duration) {
    if !enabled() {
        return;
    }
    let rows = SEGMENTS
        .lock()
        .map(|mut rows| std::mem::take(&mut *rows))
        .unwrap_or_default();
    let unhealthy = future_remote_server::health::link_issue_age()
        .filter(|age| *age <= HEALTH_WINDOW);
    if let Some(age) = unhealthy {
        tracing::warn!(
            target: "future_host::send_probe",
            "send-probe SUPPRESSED: the relay link had an authentication/reconnect failure {}s ago \
             — these numbers describe the outage, not the send (command={command} total={}ms)",
            age.as_secs(),
            total.as_millis()
        );
        return;
    }
    let sum: u128 = rows.iter().map(|(_, millis)| *millis).sum();
    let detail = rows
        .iter()
        .map(|(name, millis)| format!("{name}={millis}ms"))
        .collect::<Vec<_>>()
        .join(" ");
    tracing::warn!(
        target: "future_host::send_probe",
        "send-probe {command} session={session} total={}ms sum={sum}ms residual={}ms [{detail}]",
        total.as_millis(),
        total.as_millis().saturating_sub(sum)
    );
}
