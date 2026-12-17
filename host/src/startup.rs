//! Startup phases and a watchdog that keeps a stalled launch diagnosable.
//!
//! A launch that blocks inside the kernel — a dead network home, a filesystem
//! filter driver, a wedged child-process spawn — cannot be interrupted from
//! Rust, and pretending otherwise would be worse than saying so. What a host
//! *can* guarantee is that the stall is attributable: every step records its
//! name and start time, and a watchdog reports the step that stopped moving
//! into the host log while the window is still blank. Without that, the only
//! evidence of a failed launch is the user's "it never came up".
//!
//! The tracker is a plain value type (cloned through an `Arc`) so the phase
//! rules are testable without the process-global instance the entry points use.

use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

use future_remote_protocol::diagnostics::Level;

/// How long a launch may run before the watchdog calls it stalled.
pub const STALL_AFTER: Duration = Duration::from_secs(20);

/// How often an already-stalled launch re-reports where it is stuck. Long
/// enough to stay readable in the log, short enough to see the same step across
/// a user's repeated attempts.
pub const STALL_REPEAT: Duration = Duration::from_secs(30);

/// Where a startup is right now: the whole launch and the current step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Where {
    pub step: &'static str,
    /// Since the launch began.
    pub total: Duration,
    /// Since `step` began.
    pub step_elapsed: Duration,
}

#[derive(Clone)]
pub struct Tracker(Arc<Shared>);

/// One report sink, shared between the tracked launch, the watchdog thread and
/// the entry's error path. The level rides with the line because the sink
/// carries two kinds of them: the step a launch reached (narration) and a
/// launch that stopped moving (the one worth acting on).
type Report = Arc<dyn Fn(Level, &str) + Send + Sync + 'static>;

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

struct State {
    step: &'static str,
    started: Instant,
    step_started: Instant,
    finished: bool,
    /// Installed by [`Tracker::arm`]; reports each step as it is entered.
    reporter: Option<Report>,
}

impl Default for Tracker {
    fn default() -> Self {
        Self::new()
    }
}

impl Tracker {
    pub fn new() -> Self {
        let now = Instant::now();
        Self(Arc::new(Shared {
            state: Mutex::new(State {
                step: "process start",
                started: now,
                step_started: now,
                finished: false,
                reporter: None,
            }),
            changed: Condvar::new(),
        }))
    }

    /// Record the step that is running now.
    ///
    /// A launch that dies *inside* a step is the case the stall watchdog cannot
    /// describe: it reports only once the budget expires, so anything that ends
    /// the process in the first few seconds leaves no step name at all. Reporting
    /// the step as it is entered puts the last row of the log inside the window
    /// where such a death happens.
    pub fn enter(&self, step: &'static str) {
        let mut state = self.lock();
        if state.finished {
            return;
        }
        state.step = step;
        state.step_started = Instant::now();
        let total = state.started.elapsed();
        let reporter = state.reporter.clone();
        drop(state);
        self.0.changed.notify_all();
        if let Some(report) = reporter {
            // `Info`: a step being reached is what a healthy launch says.
            report(
                Level::Info,
                &format!(
                    "startup step '{step}' reached after {:.1}s",
                    total.as_secs_f64()
                ),
            );
        }
    }

    /// Startup completed; stop the watchdog. Idempotent.
    pub fn ready(&self) {
        self.finish();
    }

    /// Startup ended in a failure whose reason is reported elsewhere; stop the
    /// watchdog rather than describing a launch that gave up.
    pub fn failed(&self) {
        self.finish();
    }

    fn finish(&self) {
        self.lock().finished = true;
        self.0.changed.notify_all();
    }

    /// Where the launch is, or `None` once it finished.
    pub fn current(&self) -> Option<Where> {
        let state = self.lock();
        (!state.finished).then(|| Where {
            step: state.step,
            total: state.started.elapsed(),
            step_elapsed: state.step_started.elapsed(),
        })
    }

    /// Whether a still-running launch has exceeded `after` in total.
    pub fn stalled(&self, after: Duration) -> Option<Where> {
        self.current().filter(|at| at.total >= after)
    }

    /// Report a stalled launch into `report`: the first message once the budget
    /// expires, then again every `repeat` or whenever the step changes. The
    /// watchdog never holds up the launch, and stops as soon as
    /// [`Tracker::ready`] or [`Tracker::failed`] runs.
    pub fn arm(
        &self,
        report: impl Fn(Level, &str) + Send + Sync + 'static,
        after: Duration,
        repeat: Duration,
    ) {
        // Shared so the spawn-failure path below can still report; the closure
        // owns one handle and the fallback the other.
        let report: Report = Arc::new(report);
        // Every later step reports itself as it is entered, for the launch that
        // never reaches the stall budget.
        self.lock().reporter = Some(Arc::clone(&report));
        let for_thread = Arc::clone(&report);
        let tracker = self.clone();
        let spawned = std::thread::Builder::new()
            .name("startup-watchdog".into())
            .spawn(move || {
                let mut reported: Option<(&'static str, Instant)> = None;
                loop {
                    // Wait (without holding the lock) until the launch budget
                    // expires, waking at least once a second so a `ready()` that
                    // lands between steps is noticed promptly.
                    let at = {
                        let mut state = tracker.lock();
                        loop {
                            if state.finished {
                                return;
                            }
                            if state.started.elapsed() >= after {
                                break Where {
                                    step: state.step,
                                    total: state.started.elapsed(),
                                    step_elapsed: state.step_started.elapsed(),
                                };
                            }
                            let budget = after
                                .saturating_sub(state.started.elapsed())
                                .min(Duration::from_secs(1));
                            state = tracker
                                .0
                                .changed
                                .wait_timeout(state, budget)
                                .unwrap_or_else(|poison| poison.into_inner())
                                .0;
                        }
                    };
                    let due = match reported {
                        Some((last, reported_at)) => {
                            last != at.step || reported_at.elapsed() >= repeat
                        }
                        None => true,
                    };
                    if due {
                        reported = Some((at.step, Instant::now()));
                        // `Warn`: the launch is over its budget and a reader has
                        // to know where it stopped.
                        (*for_thread)(
                            Level::Warn,
                            &format!(
                                "startup has not finished after {}s; it is at step '{}' ({}s)",
                                at.total.as_secs(),
                                at.step,
                                at.step_elapsed.as_secs()
                            ),
                        );
                    }
                    // Sleep until the step changes or the repeat interval is due.
                    let deadline = Instant::now() + repeat;
                    let mut state = tracker.lock();
                    while !state.finished && state.step == at.step && Instant::now() < deadline {
                        let budget = deadline
                            .saturating_duration_since(Instant::now())
                            .min(Duration::from_secs(1));
                        state = tracker
                            .0
                            .changed
                            .wait_timeout(state, budget)
                            .unwrap_or_else(|poison| poison.into_inner())
                            .0;
                    }
                }
            });
        if let Err(error) = spawned {
            // `Warn`: no watchdog means a stalled launch goes unreported.
            (*report)(
                Level::Warn,
                &format!("startup watchdog could not start: {error}"),
            );
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

static GLOBAL: LazyLock<Tracker> = LazyLock::new(Tracker::new);

/// The process-wide tracker used by the entry points.
pub fn global() -> &'static Tracker {
    &GLOBAL
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_the_current_step_and_how_long_it_has_run() {
        let tracker = Tracker::new();
        tracker.enter("app store");
        let at = tracker.current().expect("a running launch");
        assert_eq!(at.step, "app store");
        assert!(at.step_elapsed < Duration::from_secs(5));
    }

    #[test]
    fn a_finished_tracker_reports_no_running_step() {
        let tracker = Tracker::new();
        tracker.ready();
        assert!(tracker.current().is_none());
        // Late transitions cannot resurrect a finished launch.
        tracker.enter("app store");
        assert!(tracker.current().is_none());
    }

    #[test]
    fn stalled_needs_the_launch_budget_to_expire() {
        let tracker = Tracker::new();
        tracker.enter("window build");
        assert!(tracker.stalled(Duration::from_secs(60)).is_none());
        assert_eq!(
            tracker.stalled(Duration::ZERO).map(|at| at.step),
            Some("window build")
        );
    }

    #[test]
    fn the_watchdog_reports_a_stalled_launch_and_stops_on_ready() {
        let tracker = Tracker::new();
        tracker.enter("window build");
        let (tx, rx) = std::sync::mpsc::channel();
        tracker.arm(
            move |_level, message| {
                let _ = tx.send(message.to_string());
            },
            Duration::from_millis(20),
            Duration::from_millis(20),
        );
        let first = rx.recv_timeout(Duration::from_secs(5)).expect("a report");
        assert!(first.contains("window build"), "{first}");
        assert!(first.contains("startup"), "{first}");
        tracker.ready();
        // The watchdog stops within a scheduling slice, and a finished launch
        // never reports again.
        let late = rx.recv_timeout(Duration::from_millis(500));
        assert!(late.is_err(), "a ready launch must not keep reporting");
    }

    /// The sink carries two kinds of line, so the level is what tells a reader
    /// which one arrived: a step being reached is narration, a launch over its
    /// budget is the one to act on.
    #[test]
    fn a_step_is_reported_at_info_and_a_stalled_launch_at_warn() {
        let tracker = Tracker::new();
        let (tx, rx) = std::sync::mpsc::channel();
        tracker.arm(
            move |level, message| {
                let _ = tx.send((level, message.to_string()));
            },
            Duration::from_millis(20),
            Duration::from_millis(20),
        );
        tracker.enter("app store");
        let (step_level, step) = rx.recv_timeout(Duration::from_secs(5)).expect("the step");
        assert_eq!(step_level, Level::Info, "{step}");
        assert!(step.contains("app store"), "{step}");
        let (stall_level, stall) = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the stall report");
        assert_eq!(stall_level, Level::Warn, "{stall}");
        assert!(stall.contains("app store"), "{stall}");
        tracker.ready();
    }

    #[test]
    fn a_step_is_reported_as_it_is_entered_before_the_stall_budget_expires() {
        let tracker = Tracker::new();
        let (tx, rx) = std::sync::mpsc::channel();
        tracker.arm(
            move |_level, message| {
                let _ = tx.send(message.to_string());
            },
            Duration::from_secs(3600),
            Duration::from_secs(3600),
        );
        tracker.enter("app store");
        let reported = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the step just entered");
        assert!(reported.contains("startup step"), "{reported}");
        assert!(reported.contains("app store"), "{reported}");
        tracker.ready();
    }

    #[test]
    fn a_step_is_reported_again_once_its_repeat_has_passed() {
        let tracker = Tracker::new();
        tracker.enter("window build");
        let (tx, rx) = std::sync::mpsc::channel();
        tracker.arm(
            move |_level, message| {
                let _ = tx.send(message.to_string());
            },
            Duration::from_millis(20),
            Duration::from_millis(20),
        );
        // The same step reports on its repeat, not only that it is still there:
        // a launch that hangs in one step for an hour must keep appearing in a
        // log nobody was watching when the first line was written.
        let first = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the stall report");
        let repeat = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the same step reports again on its repeat");
        for message in [&first, &repeat] {
            assert!(message.contains("window build"), "{message}");
            assert!(message.contains("startup"), "{message}");
        }
        tracker.ready();
    }

    #[test]
    fn a_new_step_is_reported_even_after_stalling_in_the_previous_one() {
        let tracker = Tracker::new();
        tracker.enter("app store");
        let (tx, rx) = std::sync::mpsc::channel();
        tracker.arm(
            move |_level, message| {
                let _ = tx.send(message.to_string());
            },
            Duration::from_millis(10),
            Duration::from_secs(30),
        );
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
        tracker.enter("agent");
        let second = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the new step");
        assert!(second.contains("agent"), "{second}");
        tracker.failed();
    }

    #[test]
    fn the_watchdog_does_not_outlive_a_failed_launch() {
        let tracker = Tracker::new();
        let (tx, rx) = std::sync::mpsc::channel();
        tracker.arm(
            move |_level, message| {
                let _ = tx.send(message.to_string());
            },
            Duration::from_millis(10),
            Duration::from_millis(10),
        );
        tracker.failed();
        assert!(
            rx.recv_timeout(Duration::from_millis(500)).is_err(),
            "a failed launch stops the watchdog before it reports"
        );
    }

    /// The global tracker is a `Default`: an entry point that only needs one
    /// (the headless mode) must get the same state `new()` produces, starting
    /// from the step every launch begins in rather than an empty one.
    #[test]
    fn the_default_tracker_is_a_launch_at_its_first_step() {
        let tracker = Tracker::default();
        let at = tracker
            .current()
            .expect("a default tracker is a running launch");
        assert_eq!(at.step, "process start");
        tracker.ready();
        assert!(
            tracker.current().is_none(),
            "the default tracker is the one ready() ends"
        );
    }
}
