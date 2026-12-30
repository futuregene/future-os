//! GUI adapter over the shared in-process Agent host. External Agents retain
//! their ownership; successful full cleanup is required before relaunch.
use future_agent::service::AgentActivity;
use future_host::agent_host::OwnedWork;
use future_rpc::supervision::{LocalAgentState, ReadinessLoss};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};
use tauri::Manager;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

static QUIT_CONFIRMED: AtomicBool = AtomicBool::new(false);
static QUIT_DIALOG_OPEN: AtomicBool = AtomicBool::new(false);
/// Whether automatic Agent recovery has stopped for good.
static RECOVERY_GAVE_UP: AtomicBool = AtomicBool::new(false);
/// The one dialog for a give-up episode, shown at most once.
static GAVE_UP_DIALOG_SHOWN: AtomicBool = AtomicBool::new(false);
/// Why recovery gave up, kept for the status page.
static GAVE_UP_REASON: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// How many recovery attempts the give-up episode spent, for `attempt N/limit`.
static GAVE_UP_ATTEMPTS: AtomicU32 = AtomicU32::new(0);

/// How many recovery attempts this process will make before it gives up.
///
/// The status text names it, so the two cannot drift apart in the UI.
pub fn recovery_attempt_limit() -> u32 {
    future_rpc::supervision::RestartBudget::new().limit()
}

/// How long an owned Agent that reports work in flight may go without any
/// observed progress before the watchdog stops it anyway.
///
/// **Progress** is one specific thing and it is not the probe: the in-process
/// control handle answered with a work snapshot (`AgentHost::owned_work_reading`,
/// which reads `AgentHandle::activity_snapshot`, never the socket). A failed
/// probe says the RPC side is not being scheduled; a snapshot that still comes
/// back says the Agent's own state is readable and the work it reports is still
/// there. That is the answer a loaded Agent gives and a wedged one does not, so
/// it is the evidence a stop is allowed to wait on.
///
/// Why the probe alone cannot decide — measured 2026-12-03: the probe timed out
/// with 4 and then 5 runs in flight while the process was demonstrably alive (330
/// `history paging` lines in 3.5 minutes), because the storage channel was
/// saturated — `event_journal` writes queued up to 9054 ms, `reclaim` 9087 ms,
/// `wal_checkpoint_passive` 5744 ms — and the Agent's five runtime workers carry
/// RPC, every run's model stream and persistence alike. The old wall was a fixed
/// 120 s: at that mark it stopped the Agent and killed every run
/// (`interrupted_by_restart` / `system_shutdown`), which on 2026-12-02 left a
/// day's nasdaq collection with 2 symbols instead of the usual 206–420.
///
/// What this signal misses, said plainly: an Agent whose control plane also stops
/// answering — locks stuck, executor gone, shutdown latched — looks exactly like a
/// healthy-but-momentarily-unreadable one, and `activity_snapshot`'s `try_read`
/// contention produces a single unreadable look. Both therefore spend waiting
/// time instead of earning a stop, which is why the limit is this large and why
/// the wait is logged while it lasts. The error this can make is leaving a wedged
/// Agent alone until the limit instead of for two minutes; the error the old wall
/// made was killing live work, and that is the one that costs data.
///
/// The number: the longest legitimate run measured on this machine completed in
/// 21054 s ≈ 5.85 h (a normal collection day runs 8280–21054 s, i.e. 2.3–5.85 h,
/// once per day). 12 h is more than twice the longest, and more than one
/// collection plus a queued successor, so no legitimate spell is cut, while a
/// genuinely wedged Agent is still restarted the same day it wedged.
const BUSY_NO_PROGRESS_LIMIT: Duration = Duration::from_secs(12 * 60 * 60);

/// How often the watchdog looks; the loop below sleeps this between probes.
const WATCHDOG_LOOK_INTERVAL: Duration = Duration::from_secs(3);

/// A gap between two looks larger than this means the watchdog itself was not
/// running — the machine slept, the process was paused — so the instants it
/// would compare are not evidence of anything and the spell starts over.
/// Without this, waking from a long sleep with a probe that fails once would read
/// as "no progress for longer than the limit" and stop an Agent that never
/// stalled.
const MAX_LOOK_GAP: Duration = Duration::from_secs(60);

/// The probe's verdict as a stable log category.
///
/// `LocalAgentState` is a shared type (`future_rpc::supervision`) and its
/// `Debug` output is not a log contract, so the mapping from "what the probe
/// said" to "what the watchdog calls it" is written here: a log line has to stay
/// greppable by category (`busy`, `unresponsive`, `blocked`) after that enum
/// grows a variant or renames a field.
///
/// Measured 2026-12-02: four same-pid restarts in one day, and the log could not
/// say which of a stalled handshake, a full accept queue and a held instance lock
/// it had been — the probe's own text never reached a line.
fn probe_state_kind(observed: &LocalAgentState) -> &'static str {
    match observed {
        LocalAgentState::Attached => "attached",
        LocalAgentState::Startable => "startable",
        LocalAgentState::Busy(_) => "busy",
        LocalAgentState::Unresponsive(_) => "unresponsive",
        LocalAgentState::Incompatible(_) => "incompatible",
        LocalAgentState::Blocked(_) => "blocked",
    }
}

/// The probe's own words, when it had any.
///
/// The three failing variants carry the message that produced them ("handshake
/// timeout", "instance lock held by pid N", "connection refused"), and that text
/// is what tells the causes apart after the fact. `Attached` and `Startable` were
/// not failures and have nothing to add.
fn probe_state_detail(observed: &LocalAgentState) -> &str {
    match observed {
        LocalAgentState::Busy(detail)
        | LocalAgentState::Unresponsive(detail)
        | LocalAgentState::Incompatible(detail)
        | LocalAgentState::Blocked(detail) => detail,
        LocalAgentState::Attached | LocalAgentState::Startable => "-",
    }
}

/// The readiness window the watchdog drives, plus the read-out its log needs.
///
/// `ReadinessLoss` keeps its start instant and failure count private to
/// `future_rpc`, and widening that shared contract for a log field is not this
/// loop's call. The read-out is therefore kept beside the window, on the same
/// calls and the same instants: `reset` clears both, and `confirmed` asks the
/// window and mirrors its counting, so the log can only describe the spell the
/// decision acted on rather than a second, drifting opinion.
#[derive(Default)]
struct LossWindow {
    loss: ReadinessLoss,
    /// How many failed probes this spell has counted.
    failures: u32,
    /// The spell's first failed probe, the origin of `lost_for_ms`.
    since: Option<Instant>,
    /// This spell's first confirmation has already been logged.
    announced: bool,
}

impl LossWindow {
    fn reset(&mut self) {
        self.loss.reset();
        self.failures = 0;
        self.since = None;
        self.announced = false;
    }

    /// The window's verdict for this probe, and whether this call is the spell's
    /// first confirmation — the moment the watchdog stops being quiet.
    fn confirmed(&mut self, now: Instant) -> (bool, bool) {
        self.since.get_or_insert(now);
        self.failures = self.failures.saturating_add(1);
        let confirmed = self.loss.confirmed(now);
        let first = confirmed && !self.announced;
        if first {
            self.announced = true;
        }
        (confirmed, first)
    }

    /// How long this spell has lasted, in the unit the log records.
    fn lost_for_ms(&self, now: Instant) -> u64 {
        self.since.map_or(0, |since| {
            u64::try_from(now.saturating_duration_since(since).as_millis()).unwrap_or(u64::MAX)
        })
    }
}

/// What one look at a busy Agent says the watchdog may do next.
#[derive(Debug, PartialEq, Eq)]
enum BusyDecision {
    /// No work in flight (or nothing owned): the stop proceeds on its own
    /// evidence.
    NotBusy,
    /// Work in flight and progress inside [`BUSY_NO_PROGRESS_LIMIT`]: wait.
    Wait,
    /// Work in flight and no progress for the whole limit: the stop is due.
    Stalled,
}

/// One busy spell: when it began, and the last moment it showed progress.
struct BusySpell {
    /// First look of this spell — the start of the wait the log reports.
    since: Instant,
    /// The last moment the control handle answered; the limit is measured from
    /// here, so waiting never turns into a wall counted from the start.
    progressed_at: Instant,
    /// The work the control handle last reported, for the log line.
    work: Option<AgentActivity>,
    /// Consecutive looks the control handle could not answer.
    unanswered: u32,
    /// The stall has already been logged. Every later look in the same stall is
    /// still a stall — the clock must not restart because a recovery cooldown
    /// deferred the stop by a minute — but the line is written once.
    stall_reported: bool,
}

/// Whether this probe failure is a *loaded* Agent rather than an absent one, and
/// whether it is still making progress.
///
/// Stopping is the one thing a supervisor must not do on a guess, because a stop
/// that cannot drain its runs is terminal for the process: measured 2026-11-19,
/// the Agent was serving three concurrent runs with 0.2–3.2 MB request bodies,
/// its endpoint timed out for tens of seconds, and the watchdog's stop then read
/// "Agent shutdown deadline exceeded during runs and native background work" and
/// latched the window into "restart FutureOS" — six times in one afternoon. An
/// Agent that says it is working is not one to kill.
///
/// So the wait is bounded by *progress*, not by how long the spell has lasted:
/// every look whose control handle answers moves [`BusySpell::progressed_at`],
/// and only a look that finds nothing moved for the whole
/// [`BUSY_NO_PROGRESS_LIMIT`] lets the stop through. Kept free of the loop so the
/// policy is testable with instants instead of threads and a real service, and so
/// the log line and the verdict read the same numbers.
#[derive(Default)]
struct BusyWatch {
    spell: Option<BusySpell>,
    /// The previous look, for recognizing that the watchdog itself paused.
    last_look: Option<Instant>,
}

impl BusyWatch {
    /// Record one look and say what may happen next.
    ///
    /// `work` and `activity` come from one `owned_work_reading`, so `Busy` carries
    /// the snapshot that made it busy and `Unknown` carries none.
    fn observe(
        &mut self,
        work: OwnedWork,
        activity: Option<&AgentActivity>,
        now: Instant,
    ) -> BusyDecision {
        // A gap this large means this watchdog was not looking, not that the
        // Agent stopped working: the machine slept or the process was paused.
        // Neither instants nor the spell survive it — restart the measurement
        // rather than stop an Agent on time it spent suspended.
        if self
            .last_look
            .is_some_and(|at| now.saturating_duration_since(at) > MAX_LOOK_GAP)
        {
            self.spell = None;
        }
        self.last_look = Some(now);
        match work {
            OwnedWork::NotOwned | OwnedWork::Idle => {
                self.spell = None;
                BusyDecision::NotBusy
            }
            // Unknown is not idle: an unanswerable snapshot must not be the
            // evidence that kills a service which may be busy.
            OwnedWork::Busy | OwnedWork::Unknown => {
                let spell = self.spell.get_or_insert(BusySpell {
                    since: now,
                    progressed_at: now,
                    work: None,
                    unanswered: 0,
                    stall_reported: false,
                });
                match activity {
                    // The control handle answered: the Agent's own state was
                    // read, so this look is progress — the one signal a loaded
                    // Agent produces while its RPC side is starved.
                    Some(activity) => {
                        spell.progressed_at = now;
                        spell.unanswered = 0;
                        spell.stall_reported = false;
                        spell.work = Some(activity.clone());
                    }
                    None => spell.unanswered = spell.unanswered.saturating_add(1),
                }
                if now.saturating_duration_since(spell.progressed_at) >= BUSY_NO_PROGRESS_LIMIT {
                    BusyDecision::Stalled
                } else {
                    BusyDecision::Wait
                }
            }
        }
    }

    /// End the spell — the probe answered, or a stop was decided — and return it
    /// for the line that says the wait is over.
    fn clear(&mut self) -> Option<BusySpell> {
        self.spell.take()
    }

    /// The spell in progress, for the wait's log line.
    fn spell(&self) -> Option<&BusySpell> {
        self.spell.as_ref()
    }

    /// Mark the current spell's stall as logged, returning it the first time.
    ///
    /// Separate from the verdict because the two live on different clocks: the
    /// stall keeps standing (and keeps the stop one budget-check away) while the
    /// line about it belongs in the log exactly once.
    fn report_stall(&mut self) -> Option<&BusySpell> {
        let spell = self.spell.as_mut()?;
        if std::mem::replace(&mut spell.stall_reported, true) {
            return None;
        }
        Some(spell)
    }
}

/// A duration on `Instant` as the millisecond count the log records.
fn elapsed_ms(at: Instant, now: Instant) -> u64 {
    u64::try_from(now.saturating_duration_since(at).as_millis()).unwrap_or(u64::MAX)
}

/// The reason automatic recovery stopped, when it has.
///
/// The status page reads this: a machine that has given up on its Agent must not
/// look like one that is still trying, which is what thirteen silent hours of
/// retrying looked like from outside.
pub fn recovery_gave_up() -> Option<String> {
    if !RECOVERY_GAVE_UP.load(Ordering::Acquire) {
        return None;
    }
    Some(
        GAVE_UP_REASON
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .unwrap_or_else(|| "the Agent did not stay reachable".to_string()),
    )
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatus {
    pub phase: String,
    pub desktop_version: String,
    pub agent_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shutdown: Option<crate::desktop_shutdown::StopSnapshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup: Option<future_agent::service::StartupProgress>,
}

pub fn start_agent_supervision<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Result<(), crate::AppError> {
    let result = ensure_agent_running(app);
    spawn_agent_watchdog(app.clone());
    result
}

/// Keep watching the Agent for the life of the app.
///
/// The launch above happens once, and the Agent may live in another process (an
/// external `future agent`, or a headless host that started it). When it dies,
/// the window's status page and every RPC would otherwise fail until the user
/// restarts the app. This notices the absence, starts a replacement when nobody
/// holds the instance lock, and waits for whoever does — bounded, and rate
/// limited so an Agent the host keeps killing cannot become a restart loop.
fn spawn_agent_watchdog<R: tauri::Runtime>(app: tauri::AppHandle<R>) {
    #[cfg(test)]
    {
        let _ = app;
    }
    #[cfg(not(test))]
    crate::runtime::spawn_native(move || {
        use future_rpc::supervision::{probe_local_agent, Attached, RestartBudget};
        let _app = app;
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                tracing::error!(event = "spawn_agent_watchdog", %error, "Agent watchdog unavailable: {error}");
                return;
            }
        };
        let mut budget = RestartBudget::new();
        let mut loss = LossWindow::default();
        let mut reachable_since = None;
        let mut busy = BusyWatch::default();
        let mut last_notice: Option<Instant> = None;
        loop {
            std::thread::sleep(WATCHDOG_LOOK_INTERVAL);
            if crate::desktop_shutdown::is_stopping() {
                return;
            }
            let address = crate::agent_bridge::raw_agent_addr();
            let observed = runtime.block_on(probe_local_agent(
                &address,
                Duration::from_millis(400),
                Duration::from_secs(2),
            ));
            let now = Instant::now();
            if observed == LocalAgentState::Attached {
                loss.reset();
                // The end of a busy spell is as visible as its start: a wait
                // that ended without a restart used to leave the log with only
                // warnings and no verdict.
                if let Some(spell) = busy.clear() {
                    tracing::info!(
                        event = "spawn_agent_watchdog",
                        waited_ms = elapsed_ms(spell.since, now),
                        progressed_ms = elapsed_ms(spell.progressed_at, now),
                        unanswered_looks = spell.unanswered,
                        work = ?spell.work,
                        "Agent answered its probe again; the busy wait ended without a restart",
                    );
                }
                let since = *reachable_since.get_or_insert(now);
                if Attached::of(since, now) == Attached::Stable {
                    budget.reset();
                    crate::commands::confirm_update_startup();
                }
                last_notice = None;
                continue;
            }
            reachable_since = None;
            if let LocalAgentState::Blocked(reason) | LocalAgentState::Incompatible(reason) =
                &observed
            {
                loss.reset();
                busy.clear();
                if last_notice.is_none_or(|at| now.duration_since(at) >= Duration::from_secs(30)) {
                    tracing::warn!(event = "spawn_agent_watchdog", %reason, "Agent recovery blocked: {reason}");
                    last_notice = Some(now);
                }
                continue;
            }
            // A held lock may be our own unresponsive embedded service. Only
            // its owner can drain it. An external owner's lock is never removed.
            let host = crate::agent_host::host();
            if host.recovery_requires_restart() {
                // Nothing in this process may start another Agent once the
                // previous one failed its cleanup: the instance lock, its storage
                // writer and its background work are all still held. Say so out
                // loud instead of skipping the recovery in silence — measured
                // 2026-10-28, that silence is what let the Desktop sit with no
                // Agent for 40 minutes with only "restart Desktop" as the fix.
                if last_notice.is_none_or(|at| now.duration_since(at) >= Duration::from_secs(30)) {
                    tracing::error!(
                        event = "spawn_agent_watchdog",
                        "Agent recovery blocked: the previous Agent did not finish its cleanup; \
                         restart FutureOS",
                    );
                    last_notice = Some(now);
                }
                continue;
            }
            // What the probe said, in the two parts every line below carries: a
            // stable category and the probe's own words. Read here, once, so the
            // log sites cannot disagree about the state they describe — and so
            // the error text that used to be dropped is what the line shows.
            let state = probe_state_kind(&observed);
            let detail = probe_state_detail(&observed);
            let (confirmed, first_confirmation) = loss.confirmed(now);
            if first_confirmation {
                // Until this moment the spell was silent: an unconfirmed loss
                // logged nothing, so a post-mortem saw a restart with no
                // preceding failure. This is the line that says what the
                // watchdog was looking at when it stopped being patient.
                tracing::info!(
                    event = "spawn_agent_watchdog",
                    state,
                    detail,
                    failures = loss.failures,
                    lost_for_ms = loss.lost_for_ms(now),
                    "Agent readiness loss confirmed: the recent probes are failing; \
                     the watchdog acts on this state from here",
                );
            }
            if !confirmed || !(matches!(observed, LocalAgentState::Startable) || host.owns_agent())
            {
                // A spent budget ends the loop instead of waiting out another
                // cooldown: the escalation used to have a ceiling but no
                // terminal state, so an Agent that died on every start was
                // restarted 84 times over thirteen hours and nobody was told.
                if budget.exhausted() {
                    give_up(&_app, &recovery_cause(), budget.failures(), budget.limit());
                    return;
                }
                continue;
            }
            // A loaded Agent is not an absent one, and this is asked *before* a
            // restart attempt is counted: stopping is the one thing a supervisor
            // must not do on a guess, because a stop that cannot drain the runs it
            // did not interrupt is terminal for the process — it latches "restart
            // FutureOS" and refuses every later attempt.
            //
            // The wait is bounded by progress, not by a fixed wall (see
            // `BUSY_NO_PROGRESS_LIMIT`): a loaded Agent keeps answering its control
            // handle and is never stopped however long its run legitimately takes,
            // and a wedged one that stops answering is reached once the limit has
            // passed with nothing moved.
            let (work, activity) = host.owned_work_reading();
            match busy.observe(work, activity.as_ref(), now) {
                BusyDecision::NotBusy => {}
                BusyDecision::Wait => {
                    if last_notice
                        .is_none_or(|at| now.duration_since(at) >= Duration::from_secs(30))
                    {
                        if let Some(spell) = busy.spell() {
                            tracing::warn!(
                                event = "spawn_agent_watchdog",
                                state,
                                detail,
                                waited_ms = elapsed_ms(spell.since, now),
                                progressed_ms = elapsed_ms(spell.progressed_at, now),
                                unanswered_looks = spell.unanswered,
                                work = ?spell.work,
                                limit_ms = u64::try_from(BUSY_NO_PROGRESS_LIMIT.as_millis())
                                    .unwrap_or(u64::MAX),
                                failures = loss.failures,
                                lost_for_ms = loss.lost_for_ms(now),
                                "Agent is not answering its probe but reports work in flight; \
                                 waiting instead of stopping it (waited {}s, last progress {}s ago, \
                                 stopping only after {}s without progress)",
                                elapsed_ms(spell.since, now) / 1000,
                                elapsed_ms(spell.progressed_at, now) / 1000,
                                BUSY_NO_PROGRESS_LIMIT.as_secs(),
                            );
                        }
                        last_notice = Some(now);
                    }
                    continue;
                }
                BusyDecision::Stalled => {
                    // The one state where waiting is over: nothing the Agent could
                    // still show has moved for the whole limit. Say so with the
                    // numbers the wait was measured on, then fall through to the
                    // stop the watchdog always made. The spell stays open: if a
                    // recovery cooldown defers that stop, the next look is still a
                    // stall instead of a fresh twelve hours of waiting.
                    if let Some(spell) = busy.report_stall() {
                        tracing::warn!(
                            event = "spawn_agent_watchdog",
                            state,
                            detail,
                            waited_ms = elapsed_ms(spell.since, now),
                            unanswered_looks = spell.unanswered,
                            work = ?spell.work,
                            limit_ms = u64::try_from(BUSY_NO_PROGRESS_LIMIT.as_millis())
                                .unwrap_or(u64::MAX),
                            "Agent reports work in flight but has shown no progress for {}s; \
                             stopping it to recover",
                            BUSY_NO_PROGRESS_LIMIT.as_secs(),
                        );
                    }
                }
            }
            if !budget.allow(now) {
                if budget.exhausted() {
                    give_up(&_app, &recovery_cause(), budget.failures(), budget.limit());
                    return;
                }
                continue;
            }
            // The read-out is read before the reset: the line has to say how the
            // Agent was answering at the moment the restart was decided, not the
            // zero a fresh window reports.
            let failures = loss.failures;
            let lost_for_ms = loss.lost_for_ms(now);
            loss.reset();
            tracing::info!(
                event = "spawn_agent_watchdog",
                attempt = budget.failures(),
                limit = budget.limit(),
                state,
                detail,
                failures,
                lost_for_ms,
                "Agent recovery: the Agent is gone; starting a replacement (attempt {}/{})",
                budget.failures(),
                budget.limit()
            );
            if let Err(error) = host.recover(address) {
                tracing::error!(event = "spawn_agent_watchdog", %error, "Agent recovery: {error}");
            }
        }
    });
}
pub fn ensure_agent_running<R: tauri::Runtime>(
    _app: &tauri::AppHandle<R>,
) -> Result<(), crate::AppError> {
    #[cfg(not(test))]
    {
        crate::agent_host::host().start(crate::agent_bridge::raw_agent_addr())
    }
    #[cfg(test)]
    {
        Ok(())
    } // Mock Tauri apps must never launch a real default-home Agent.
}

/// Stop trying to recover, once, and tell the user.
///
/// Three things have to happen together and each is why the other two are not
/// enough: the loop must end (otherwise it is the thirteen-hour cycle again), the
/// status must say so (a user who opens the page finds it, and a later
/// investigation reads it from the log), and the user must be told without
/// hunting (nobody watches a status page they have no reason to open).
///
/// One dialog per episode, never one per attempt, and one log line: a give-up is
/// news, not a state to poll.
///
/// `reason` is the caller's reading of why the Agent is gone, because only the
/// watchdog can ask the host. Everything else — the terminal state, the attempt
/// count the status page prints, the one log line, the one dialog — happens here,
/// so a test drives the whole effect instead of writing the statics this is
/// supposed to set. `GAVE_UP_ATTEMPTS` therefore records the budget that was
/// spent rather than the limit, which is what makes `attempt 3/3` honest.
fn give_up<R: tauri::Runtime>(app: &tauri::AppHandle<R>, reason: &str, failures: u32, limit: u32) {
    #[cfg(test)]
    let _ = app;
    if RECOVERY_GAVE_UP.swap(true, Ordering::AcqRel) {
        return;
    }
    GAVE_UP_ATTEMPTS.store(failures, Ordering::Release);
    *GAVE_UP_REASON
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(reason.to_string());
    tracing::error!(event = "agent_recovery_gave_up", failures, limit, %reason,
        "Agent recovery gave up after {failures}/{limit} attempts: {reason}; \
         automatic retries stopped, restart FutureOS"
    );
    // The dialog flag is spent in every build, not only where a dialog can be
    // drawn: that makes the once-per-episode rule code a test can drive, and
    // keeps the dialog itself to the build that has a window to put it in.
    let owe_dialog = !GAVE_UP_DIALOG_SHOWN.swap(true, Ordering::AcqRel);
    #[cfg(not(test))]
    if owe_dialog {
        let handle = app.clone();
        app.dialog()
            .message(format!(
                "FutureOS could not keep its Agent running.\n\n\
                 Cause: {reason}\n\
                 Automatic recovery stopped after {failures} of {limit} attempts.\n\n\
                 Restart FutureOS to recover."
            ))
            .title("Agent unavailable")
            .kind(MessageDialogKind::Error)
            .buttons(MessageDialogButtons::OkCancelCustom(
                "Restart FutureOS".into(),
                "Later".into(),
            ))
            .show(move |confirmed| {
                if confirmed {
                    // One step, from the dialog: the same path the quit menu
                    // takes, so the Agent's work is drained rather than cut.
                    request_quit(handle, true);
                }
            });
    }
    #[cfg(test)]
    let _ = owe_dialog;
}

/// How many recovery attempts the give-up episode spent.
///
/// The status page prints it against the limit (`attempt 3/3`): a budget that
/// ran out says how far it got, not just that it is over.
fn recovery_gave_up_attempts() -> u32 {
    GAVE_UP_ATTEMPTS.load(Ordering::Acquire)
}

/// Why the Agent is gone, as the give-up reports it.
///
/// A host that never came up names its own failure; one that came up and left
/// names the reason it yielded. Neither is a guess, and an unrecognised state
/// falls back to a line that says what is known instead of an empty cause.
#[cfg(not(test))]
fn recovery_cause() -> String {
    crate::agent_host::host()
        .yield_reason()
        .or_else(|| match crate::agent_host::host().phase() {
            crate::agent_host::Phase::Failed(error) => Some(error),
            _ => None,
        })
        .unwrap_or_else(|| "the Agent did not stay reachable".to_string())
}
pub async fn ensure_agent_ready_for_login<R: tauri::Runtime>(app: tauri::AppHandle<R>) -> bool {
    if !matches!(
        future_host::runtime::run_blocking(move || ensure_agent_running(&app)).await,
        Ok(Ok(()))
    ) {
        return false;
    }
    crate::agent_bridge::get_agent_readiness().await.is_ok()
}
pub async fn agent_status() -> AgentStatus {
    let mut status = AgentStatus {
        phase: "unavailable".into(),
        desktop_version: crate::build_info::VERSION.into(),
        agent_version: None,
        shutdown: crate::desktop_shutdown::snapshot(),
        error: None,
        startup: None,
    };
    if let Some(shutdown) = &status.shutdown {
        status.phase = "stopping".into();
        if shutdown.state == "failed" {
            status.error = Some(shutdown.errors.join("; "));
        }
        return status;
    }
    if crate::desktop_shutdown::is_stopping() {
        status.phase = "stopping".into();
        return status;
    }
    if let Some(reason) = recovery_gave_up() {
        // Recovery stopped by its own budget, not by a shutdown: the page says
        // so in the same terms as an incomplete cleanup, because the user's next
        // step is the same one.
        status.phase = "restart_required".into();
        status.error = Some(format!(
            "Agent recovery stopped at attempt {}/{}: {reason}. Restart FutureOS.",
            recovery_gave_up_attempts(),
            crate::agent_supervisor::recovery_attempt_limit()
        ));
        return status;
    }
    if crate::agent_host::host().recovery_requires_restart() {
        status.phase = "restart_required".into();
        status.error = Some("Agent cleanup is incomplete; restart FutureOS".into());
        return status;
    }
    match crate::agent_host::host().phase() {
        crate::agent_host::Phase::Starting => {
            status.phase = "starting".into();
            status.startup = Some(crate::agent_host::host().startup_progress());
            return status;
        }
        crate::agent_host::Phase::Failed(error) => {
            status.error = Some(error);
        }
        // A start that yielded to another process ends in `Stopped`, not
        // `Failed`. The page still has to name that process rather than
        // substitute the transport error a probe of the unserved endpoint
        // produces.
        crate::agent_host::Phase::Stopped => {
            status.error = crate::agent_host::host().yield_reason();
        }
        _ => {}
    }
    match crate::agent_bridge::get_agent_readiness().await {
        Ok(Some(info)) => {
            status.phase = "ready".into();
            status.agent_version = Some(info.version);
            status.error = None;
            #[cfg(not(test))]
            crate::commands::confirm_update_startup();
        }
        Err(crate::AppError::AgentIncompatible {
            agent_version,
            reason,
        }) => {
            status.phase = "incompatible".into();
            status.agent_version = agent_version;
            status.error = Some(reason);
        }
        Err(error) if status.error.is_none() => status.error = Some(error.to_string()),
        _ => {}
    }
    status
}

/// The invoke signature remains stable. Recovery requires a completed native
/// stop; a status poll never replaces a failed or externally owned service.
pub async fn agent_status_with_recovery<R: tauri::Runtime>(
    _app: tauri::AppHandle<R>,
) -> AgentStatus {
    agent_status().await
}

#[derive(Debug, PartialEq, Eq)]
pub enum QuitDecision {
    Proceed,
    Confirm { open_dialog: bool },
}
/// The work the quit decision counted, split the way the confirmation dialog
/// has to say it apart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ActiveWork {
    /// Sessions with a run in flight — what "still generating a reply" means.
    streaming: usize,
    /// Everything else the Agent counts as work: queued runs, an approval
    /// waiting, compaction, in-flight commands, background tasks.
    other: usize,
}

impl ActiveWork {
    fn total(self) -> usize {
        self.streaming + self.other
    }
}

/// The one mapping from an activity snapshot to the two counts. Separate from
/// the host read so the split itself is testable, and so the total cannot drift
/// from what the quit decision already counted.
fn split_activity(activity: &future_agent::service::AgentActivity) -> ActiveWork {
    ActiveWork {
        streaming: activity.running,
        other: activity.queued
            + activity.approvals
            + activity.compactions
            + activity.commands
            + activity.background,
    }
}

fn active_work() -> Result<ActiveWork, crate::AppError> {
    let phase = crate::agent_host::host().phase();
    if matches!(phase, crate::agent_host::Phase::Stopped) {
        return Ok(ActiveWork::default());
    }
    if matches!(phase, crate::agent_host::Phase::Starting) {
        return Err("Agent is still starting".into());
    }
    match crate::agent_host::host().activity()? {
        Some(activity) => Ok(split_activity(&activity)),
        // An attached Agent keeps its own work; only the runs this Desktop
        // submitted are ours to interrupt, and each of those is a conversation
        // still waiting on this Desktop's reply.
        None => Ok(ActiveWork {
            streaming: crate::desktop_shutdown::owned_count(),
            other: 0,
        }),
    }
}

pub(crate) fn active_work_count() -> Result<usize, crate::AppError> {
    active_work().map(ActiveWork::total)
}
pub fn on_close_requested() -> QuitDecision {
    // Never inspect Agent/SQLite locks again after exit was authorized.
    if QUIT_CONFIRMED.load(Ordering::Acquire) {
        return QuitDecision::Proceed;
    }
    quit_decision(
        QUIT_CONFIRMED.load(Ordering::Acquire),
        QUIT_DIALOG_OPEN.load(Ordering::Acquire),
        active_work_count(),
    )
}
fn quit_decision(
    confirmed: bool,
    dialog_open: bool,
    activity: Result<usize, crate::AppError>,
) -> QuitDecision {
    if confirmed {
        return QuitDecision::Proceed;
    }
    if dialog_open {
        return QuitDecision::Confirm { open_dialog: false };
    }
    match activity {
        Ok(0) => QuitDecision::Proceed,
        _ => QuitDecision::Confirm { open_dialog: true },
    }
}
pub fn confirm_quit<R: tauri::Runtime>(app: tauri::AppHandle<R>) {
    prepare_quit_confirmation(&app).show(move |confirmed| {
        QUIT_DIALOG_OPEN.store(false, Ordering::Release);
        if confirmed {
            request_quit(app, true);
        }
    });
}

/// What the quit decision counted, said the way the confirmation says it.
fn quit_work(work: Result<ActiveWork, crate::AppError>) -> crate::native_dialog::QuitWork {
    match work {
        Ok(work) if work.streaming > 0 => crate::native_dialog::QuitWork::Streaming(work.streaming),
        Ok(_) => crate::native_dialog::QuitWork::Other,
        Err(_) => crate::native_dialog::QuitWork::Unknown,
    }
}

pub(crate) fn prepare_quit_confirmation<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> tauri_plugin_dialog::MessageDialogBuilder<R> {
    QUIT_DIALOG_OPEN.store(true, Ordering::Release);
    let confirmation = crate::native_dialog::quit_confirmation(
        crate::native_dialog::locale(),
        quit_work(active_work()),
        crate::agent_host::host().owns_agent(),
    );
    let mut dialog = app
        .dialog()
        .message(confirmation.message)
        .title(confirmation.title)
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            confirmation.confirm,
            confirmation.defer,
        ));
    if let Some(window) = app.get_webview_window("main") {
        dialog = dialog.parent(&window);
    }
    dialog
}

static QUIT_PENDING: AtomicBool = AtomicBool::new(false);
static FORCE_QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);

fn spawn_force_exit_watchdog(
    budget: std::time::Duration,
    exit: impl FnOnce() + Send + 'static,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("desktop-force-exit".into())
        .spawn(move || {
            std::thread::sleep(budget);
            exit();
        })
}

fn force_exit_process() {
    // Only an explicit Force quit / Exit anyway reaches this fallback. A
    // blocked UI event loop or native cleanup cannot veto process termination.
    #[cfg(not(test))]
    {
        crate::process_watchdog::mark_clean_exit();
        std::process::exit(0);
    }
}

fn arm_force_exit() {
    if !FORCE_QUIT_REQUESTED.swap(true, Ordering::AcqRel)
        && spawn_force_exit_watchdog(std::time::Duration::from_secs(25), force_exit_process)
            .is_err()
    {
        force_exit_process();
    }
}

/// What the failed-exit dialog says, and why it says that.
///
/// The raw error is a diagnostic string assembled from every stage of the stop,
/// and it used to be shown verbatim under an error icon titled "Cleanup failed".
/// Measured 2026-11-09: a user read one deferred sandbox-permission revoke as a
/// broken install — "更新、重置和重启已阻止" on top of five lines of Rust error text,
/// with the same sentence twice. Nothing had failed in a way that mattered: the
/// leftovers are this instance's own capability ACEs, and the next start revokes
/// them.
///
/// So the dialog leads with what is true (the app is closing; one housekeeping
/// step did not finish) and keeps the diagnostic on its own line for a bug
/// report. It is a warning, not an error: the exit path the buttons offer is the
/// same one, and the wording has to match that.
fn cleanup_failed_message(error: &str) -> String {
    format!(
        "FutureOS is closing. One cleanup step did not finish in time, so some temporary \
         permissions will be removed the next time FutureOS starts.\n\n\
         Your conversations and settings are not affected. Exiting now is safe; the only thing \
         that changed is that updating or resetting needs a fresh start.\n\n\
         Details for a bug report: {error}"
    )
}

/// Intercept ordinary exits while the event loop can still render progress.
/// This waiter is deliberately outside the task registry it must shut down.
pub(crate) fn request_quit<R: tauri::Runtime>(app: tauri::AppHandle<R>, force: bool) {
    // Arm before every potentially blocking lock, including the singleflight
    // gate. A force request also upgrades an already pending ordinary quit.
    if force {
        arm_force_exit();
    }
    if QUIT_PENDING.swap(true, Ordering::AcqRel) {
        return;
    }
    let operation = if force {
        Some(crate::desktop_shutdown::begin("quit"))
    } else {
        crate::desktop_shutdown::begin_quit()
    };
    let Some(operation) = operation else {
        QUIT_PENDING.store(false, Ordering::Release);
        return;
    };
    let fallback = app.clone();
    if let Err(error) = std::thread::Builder::new().name("desktop-quit".into()).spawn(move || {
        let result = operation.wait();
        if let Err(error) = result {
            tracing::error!(event = "request_quit", %error, "FutureOS exit cleanup failed: {error}");
            if !FORCE_QUIT_REQUESTED.load(Ordering::Acquire) {
                app.dialog().message(cleanup_failed_message(&error))
                    .title("FutureOS could not finish closing")
                    .kind(MessageDialogKind::Warning)
                    .buttons(MessageDialogButtons::OkCancelCustom("Exit anyway".into(), "Keep open".into()))
                    .show(move |confirmed| {
                        QUIT_PENDING.store(false, Ordering::Release);
                        if confirmed { crate::process_watchdog::mark_clean_exit(); arm_force_exit(); QUIT_CONFIRMED.store(true, Ordering::Release); crate::gui::exit_after_native_fullscreen(app); }
                    });
                return;
            }
        }
        QUIT_CONFIRMED.store(true, Ordering::Release);
        crate::process_watchdog::mark_clean_exit();
        crate::gui::exit_after_native_fullscreen(app);
    }) {
        QUIT_PENDING.store(false, Ordering::Release);
        fallback.dialog().message(format!("Cannot start exit waiter: {error}. Cleanup status remains available."))
            .kind(MessageDialogKind::Error).show(|_| {});
    }
}

pub(crate) fn authorize_exit() {
    QUIT_CONFIRMED.store(true, Ordering::Release);
    // `app.restart()` re-execs the process itself; leave the supervisor clean.
    crate::process_watchdog::mark_clean_exit();
}
pub(crate) fn exit_authorized() -> bool {
    QUIT_CONFIRMED.load(Ordering::Acquire)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The incident this policy exists for, at run scale: the probe times out
    /// while the control handle keeps answering, and the Agent is serving a
    /// collection that legitimately runs for hours. Nothing about how long the
    /// spell lasts may stop it — only the absence of progress may.
    ///
    /// Six hours is far past the old fixed 120 s wall, which is what makes this
    /// the regression test for the fix: a wall restored to `BusyWatch::observe`
    /// turns the first look past 120 s red, with this message.
    #[test]
    fn a_busy_agent_that_keeps_progressing_is_never_stopped() {
        let running = AgentActivity {
            running: 1,
            ..Default::default()
        };
        let start = Instant::now();
        let mut watch = BusyWatch::default();
        let mut now = start;
        let end = start + Duration::from_secs(6 * 60 * 60);
        while now < end {
            assert_eq!(
                watch.observe(OwnedWork::Busy, Some(&running), now),
                BusyDecision::Wait,
                "a look that reads the control handle is progress: the run must not be \
                 stopped, waited {:?}",
                now.duration_since(start)
            );
            now += WATCHDOG_LOOK_INTERVAL;
        }
        // The wait is visible and measured: six hours in, the spell still knows
        // when it began and that its last look was three seconds ago.
        let spell = watch.spell().expect("the spell is still open");
        assert_eq!(spell.since, start);
        assert_eq!(spell.work, Some(running));
        assert_eq!(elapsed_ms(spell.progressed_at, now), 3_000);
        // The spell the end-of-wait line reports is the one it ended, and it is
        // gone afterwards: a wait that is over cannot be reported twice.
        assert_eq!(watch.clear().map(|spell| spell.since), Some(start));
        assert!(watch.clear().is_none());
    }

    /// A wedged Agent keeps its work reported but stops answering even its own
    /// control handle. Nothing moved for the whole limit, so the stop the
    /// watchdog always made is still reached — that is the recovery this bounds.
    #[test]
    fn a_busy_agent_with_no_progress_is_stopped_at_the_limit() {
        let start = Instant::now();
        let mut watch = BusyWatch::default();
        // `Unknown` is the unanswerable control handle: never progress, and never
        // evidence of an idle Agent either.
        assert_eq!(
            watch.observe(OwnedWork::Unknown, None, start),
            BusyDecision::Wait
        );
        let step = Duration::from_secs(30);
        let mut now = start;
        while now + step < start + BUSY_NO_PROGRESS_LIMIT {
            now += step;
            assert_eq!(
                watch.observe(OwnedWork::Unknown, None, now),
                BusyDecision::Wait,
                "still inside the limit at {:?}",
                now.duration_since(start)
            );
        }
        assert_eq!(
            watch.observe(
                OwnedWork::Unknown,
                None,
                start + BUSY_NO_PROGRESS_LIMIT - Duration::from_secs(1)
            ),
            BusyDecision::Wait,
            "one second inside the limit is still waiting"
        );
        assert_eq!(
            watch.observe(OwnedWork::Unknown, None, start + BUSY_NO_PROGRESS_LIMIT),
            BusyDecision::Stalled,
            "the limit is reached: the stop is the fallback, not silence"
        );
        // The stall stands until something moves: a deferred stop (the recovery
        // budget's cooldown) must not restart the clock, and the line about it
        // belongs in the log once.
        assert!(watch.report_stall().is_some());
        assert!(watch.report_stall().is_none(), "one stall line per spell");
        assert_eq!(
            watch.observe(
                OwnedWork::Unknown,
                None,
                start + BUSY_NO_PROGRESS_LIMIT + WATCHDOG_LOOK_INTERVAL
            ),
            BusyDecision::Stalled
        );
    }

    /// The limit is measured from the last progress, not from the start of the
    /// spell: a run that answers for five hours and then wedges gets the whole
    /// limit after its last answer, not the remainder of a twelve-hour clock.
    #[test]
    fn progress_restarts_the_no_progress_clock() {
        let busy = AgentActivity {
            running: 2,
            queued: 1,
            ..Default::default()
        };
        let start = Instant::now();
        let mut watch = BusyWatch::default();
        let step = Duration::from_secs(30);
        let mut now = start;
        let mut last_progress = start;
        while now < start + Duration::from_secs(5 * 60 * 60) {
            now += step;
            assert_eq!(
                watch.observe(OwnedWork::Busy, Some(&busy), now),
                BusyDecision::Wait
            );
            last_progress = now;
        }
        while now + step < last_progress + BUSY_NO_PROGRESS_LIMIT {
            now += step;
            assert_eq!(
                watch.observe(OwnedWork::Unknown, None, now),
                BusyDecision::Wait,
                "waited is measured from the last progress at {:?}, not the spell's start",
                now.duration_since(last_progress)
            );
        }
        assert_eq!(
            watch.observe(
                OwnedWork::Unknown,
                None,
                last_progress + BUSY_NO_PROGRESS_LIMIT
            ),
            BusyDecision::Stalled
        );
    }

    /// An idle (or unowned) Agent is the fault the watchdog stops for, and it
    /// ends whatever spell was open: the next busy spell starts its own clock,
    /// so a spell from an hour ago cannot licence a stop now.
    #[test]
    fn an_idle_agent_is_stopped_at_once() {
        let running = AgentActivity {
            running: 1,
            ..Default::default()
        };
        let start = Instant::now();
        let mut watch = BusyWatch::default();
        assert_eq!(
            watch.observe(OwnedWork::Busy, Some(&running), start),
            BusyDecision::Wait
        );
        assert_eq!(
            watch.observe(
                OwnedWork::Idle,
                Some(&AgentActivity::default()),
                start + Duration::from_secs(89)
            ),
            BusyDecision::NotBusy
        );
        assert!(watch.spell().is_none(), "an idle answer ends the spell");
        assert_eq!(
            watch.observe(OwnedWork::NotOwned, None, start + Duration::from_secs(92)),
            BusyDecision::NotBusy
        );
        // A new busy spell is measured from its own first look.
        assert_eq!(
            watch.observe(
                OwnedWork::Busy,
                Some(&running),
                start + Duration::from_secs(95)
            ),
            BusyDecision::Wait
        );
        assert_eq!(
            watch.spell().map(|spell| spell.since),
            Some(start + Duration::from_secs(95))
        );
    }

    /// A watchdog that was not looking cannot testify that nothing progressed:
    /// the machine slept, so the Agent slept with it. The spell restarts after
    /// the pause instead of stopping an Agent on suspended time.
    #[test]
    fn a_pause_of_the_watchdog_is_not_a_stall() {
        let start = Instant::now();
        let mut watch = BusyWatch::default();
        assert_eq!(
            watch.observe(OwnedWork::Unknown, None, start),
            BusyDecision::Wait
        );
        let wake = start + Duration::from_secs(86_400);
        assert_eq!(
            watch.observe(OwnedWork::Unknown, None, wake),
            BusyDecision::Wait,
            "a day-long gap is the watchdog paused, not twelve hours of no progress"
        );
        assert_eq!(
            watch.spell().map(|spell| spell.since),
            Some(wake),
            "the measurement restarts with the look after the pause"
        );
    }

    /// The log has to name the probe it waited on. `state` is a stable category
    /// (the shared enum's `Debug` is not), and `detail` is the probe's own words:
    /// after the fact, "handshake timeout" is the only thing that separates a
    /// wedged handshake from a full accept queue or a foreign instance lock.
    ///
    /// Both parts come from the two functions the three watchdog log sites read,
    /// so a mapping that dropped either half fails here instead of silently
    /// leaving a category with no cause.
    #[test]
    fn the_watchdog_log_names_the_probe_it_waited_on() {
        let busy = LocalAgentState::Busy("handshake timeout".into());
        assert_eq!(probe_state_kind(&busy), "busy");
        assert_eq!(
            probe_state_kind(&LocalAgentState::Unresponsive("connection refused".into())),
            "unresponsive"
        );
        assert_eq!(
            probe_state_kind(&LocalAgentState::Blocked("protocol mismatch".into())),
            "blocked"
        );
        assert_eq!(
            probe_state_kind(&LocalAgentState::Incompatible("version mismatch".into())),
            "incompatible"
        );
        assert_eq!(probe_state_kind(&LocalAgentState::Attached), "attached");
        assert_eq!(probe_state_kind(&LocalAgentState::Startable), "startable");
        // The shape the log records, from the same two helpers the log sites
        // call: `state=… detail=…`.
        let fields = format!(
            "state={} detail={}",
            probe_state_kind(&busy),
            probe_state_detail(&busy)
        );
        assert!(fields.contains("state=busy"), "{fields}");
        assert!(
            fields.contains("detail=handshake timeout"),
            "the probe's own error text must survive into the log, not just its category: {fields}"
        );
        assert_eq!(
            probe_state_detail(&LocalAgentState::Attached),
            "-",
            "an attached Agent was not a failure and has no error text to report"
        );
    }

    /// The read-out has to describe the same spell the window decided on: a line
    /// saying `failures = 0` while the watchdog acts on a confirmed loss is worse
    /// than no line at all, because it reads as evidence of a healthy Agent.
    #[test]
    fn the_loss_readout_belongs_to_the_window_it_mirrors() {
        let start = Instant::now();
        let mut loss = LossWindow::default();
        let (confirmed, first) = loss.confirmed(start);
        assert!(!confirmed, "one failed probe is not a loss");
        assert!(!first);
        assert_eq!(loss.failures, 1);
        let (confirmed, _) = loss.confirmed(start + Duration::from_secs(15));
        assert!(!confirmed, "two failures is still not enough");
        assert_eq!(loss.failures, 2);
        let (confirmed, first) = loss.confirmed(start + Duration::from_secs(16));
        assert!(confirmed, "three failures over 15s is the confirmed loss");
        assert!(first, "the spell is announced exactly once");
        assert_eq!(loss.failures, 3);
        assert_eq!(
            loss.lost_for_ms(start + Duration::from_secs(20)),
            20_000,
            "the spell is measured from its first failed probe"
        );
        let (confirmed, first) = loss.confirmed(start + Duration::from_secs(21));
        assert!(confirmed);
        assert!(!first, "a second confirmation is not news to log again");
        loss.reset();
        assert_eq!(loss.failures, 0);
        assert_eq!(loss.lost_for_ms(start + Duration::from_secs(30)), 0);
        let (confirmed, first) = loss.confirmed(start + Duration::from_secs(31));
        assert!(!confirmed);
        assert!(!first);
        assert_eq!(loss.failures, 1, "a new spell counts from one again");
        assert_eq!(
            loss.lost_for_ms(start + Duration::from_secs(32)),
            1_000,
            "and is measured from its own first failure, not the old one"
        );
    }

    #[test]
    fn forced_exit_deadline_does_not_depend_on_agent_cleanup_or_the_ui_loop() {
        let (send, receive) = std::sync::mpsc::channel();
        let worker = spawn_force_exit_watchdog(std::time::Duration::from_millis(1), move || {
            send.send(()).unwrap();
        })
        .unwrap();
        receive
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        worker.join().unwrap();
    }
    #[test]
    fn unknown_or_busy_activity_requires_confirmation() {
        assert_eq!(
            quit_decision(false, false, Err("unknown".into())),
            QuitDecision::Confirm { open_dialog: true }
        );
        assert_eq!(
            quit_decision(false, false, Ok(1)),
            QuitDecision::Confirm { open_dialog: true }
        );
        assert_eq!(quit_decision(false, false, Ok(0)), QuitDecision::Proceed);
        assert_eq!(
            quit_decision(false, true, Ok(1)),
            QuitDecision::Confirm { open_dialog: false }
        );
        assert_eq!(quit_decision(true, false, Ok(1)), QuitDecision::Proceed);
    }

    /// The confirmation counts conversations, so the split must keep exactly the
    /// total the quit decision (and the update flow, which reads
    /// `active_work_count`) already counted — a split that dropped a category
    /// would let a loaded Agent quit without a prompt.
    #[test]
    fn the_quit_split_keeps_the_total_the_decision_counts() {
        let activity = future_agent::service::AgentActivity {
            running: 1,
            queued: 2,
            approvals: 3,
            compactions: 4,
            commands: 5,
            background: 6,
            stopping: false,
        };
        let work = split_activity(&activity);
        assert_eq!(
            work.streaming, 1,
            "only a session with a run in flight is 'still generating'"
        );
        assert_eq!(work.other, 2 + 3 + 4 + 5 + 6);
        assert_eq!(work.total(), 21, "every category the decision counts");
    }

    /// Three states, three sentences: a counted reply, work that is not a reply,
    /// and a status that could not be read. `Streaming(0)` is not a state the
    /// dialog can be handed.
    #[test]
    fn the_confirmation_names_streaming_runs_and_the_other_states() {
        use crate::native_dialog::QuitWork;
        assert_eq!(
            quit_work(Ok(ActiveWork {
                streaming: 2,
                other: 5
            })),
            QuitWork::Streaming(2),
            "the counted conversations are the ones with a reply in flight"
        );
        assert_eq!(
            quit_work(Ok(ActiveWork {
                streaming: 0,
                other: 5
            })),
            QuitWork::Other
        );
        assert_eq!(
            quit_work(Ok(ActiveWork::default())),
            QuitWork::Other,
            "zero work proceeds and never reaches a dialog"
        );
        assert_eq!(
            quit_work(Err("Agent is still starting".into())),
            QuitWork::Unknown,
            "an unreadable status is not evidence of idle"
        );
    }
    /// The dialog that follows a failed exit must read as "one step was
    /// deferred", not as a broken install, while still carrying the diagnostic
    /// a bug report needs. Pinned because the two properties pull against each
    /// other: the easy way to reassure is to drop the error, and the easy way to
    /// stay diagnosable is to show nothing else.
    #[test]
    fn the_failed_exit_dialog_reassures_and_keeps_the_diagnostic() {
        let error = "Agent failed to stop: Agent shutdown deadline exceeded during Windows \
                     sandbox permissions; instance ownership retained";
        let message = cleanup_failed_message(error);
        assert!(
            message.contains("not affected"),
            "the user must be told their data is safe: {message}"
        );
        assert!(
            message.contains("next time FutureOS starts"),
            "the deferral must say when it is retried: {message}"
        );
        assert!(
            message.contains(error),
            "the diagnostic must survive for a bug report: {message}"
        );
        assert!(
            !message.starts_with("FutureOS could not"),
            "the dialog must not open with a failure: {message}"
        );
    }

    #[test]
    fn mock_gui_does_not_start_an_agent() {
        let app = tauri::test::mock_builder()
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        ensure_agent_running(app.handle()).unwrap();
    }

    /// The GUI entry point is not a second, weaker path to the same decision:
    /// it routes through `ensure_agent_running`, so a mock app cannot start a
    /// real Agent through it either.
    #[test]
    fn supervision_through_the_gui_entry_point_is_also_safe_for_a_mock_app() {
        let app = tauri::test::mock_builder()
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        start_agent_supervision(app.handle()).unwrap();
    }

    /// `authorize_exit` is what an already-confirmed quit reads: the close
    /// handler must proceed *without* reopening the confirmation dialog, and the
    /// decision must not have to consult the Agent to know that.
    #[test]
    fn an_authorized_exit_proceeds_without_a_dialog() {
        authorize_exit();
        assert!(exit_authorized());
        assert_eq!(on_close_requested(), QuitDecision::Proceed);
    }

    /// The recovery status is the same status: it never replaces a service it
    /// cannot own, so a poll through it cannot disagree with the plain poll.
    #[tokio::test]
    async fn the_recovery_poll_reports_the_same_phase_as_the_plain_poll() {
        // Both polls compare the same service, not a sibling fixture changing
        // readiness or shutdown state between two reads of global state.
        let _home = crate::auth_store::test_support::HomeGuard::new("supervision-recovery-poll");
        let _mock = crate::agent_bridge::test_support::mock_agent();
        let app = tauri::test::mock_builder()
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let recovered = agent_status_with_recovery(app.handle().clone()).await;
        let plain = agent_status().await;
        assert_eq!(recovered.phase, plain.phase);
        assert_eq!(
            recovered.phase, "ready",
            "the isolated RPC fixture is ready"
        );
        assert_eq!(recovered.desktop_version, crate::build_info::VERSION);
        assert_eq!(recovered.agent_version, plain.agent_version);
        assert_eq!(recovered.error, plain.error);
    }

    /// The status type is the webview's contract: every field is serialized in
    /// camelCase and absent optionals are omitted rather than sent as null.
    #[test]
    fn the_status_serialization_matches_the_webview_contract() {
        let status = AgentStatus {
            phase: "unavailable".into(),
            desktop_version: "1.2.3".into(),
            agent_version: None,
            shutdown: None,
            error: None,
            startup: None,
        };
        let value = serde_json::to_value(&status).unwrap();
        assert_eq!(value["phase"], "unavailable");
        assert_eq!(value["desktopVersion"], "1.2.3");
        assert!(
            value["agentVersion"].is_null(),
            "the webview reads the field as JSON, so an unknown version is null: {value}"
        );
        assert!(
            value.get("shutdown").is_none(),
            "an absent shutdown snapshot is omitted, not null: {value}"
        );
        assert!(
            value.get("error").is_none(),
            "an absent error is omitted, not null: {value}"
        );
        assert!(value.get("startup").is_none());
        let busy = AgentStatus {
            phase: "incompatible".into(),
            desktop_version: "1.2.3".into(),
            agent_version: Some("9.9.9".into()),
            shutdown: None,
            error: Some("protocol mismatch".into()),
            startup: None,
        };
        let value = serde_json::to_value(&busy).unwrap();
        assert_eq!(value["agentVersion"], "9.9.9");
        assert_eq!(value["error"], "protocol mismatch");
    }
}

#[cfg(test)]
mod block_fixtures {
    //! The `agent_supervisor` residual block. Every case re-executes this test
    //! binary with its own `FUTURE_HOME` and agent socket: the Agent host, the
    //! shutdown coordinator and the quit flags are process-wide and one-way, so
    //! the only honest way to drive them is a fresh process per state.
    use super::*;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const CASE: &str = "FUTURE_AGENT_SUPERVISOR_CASE";

    #[test]
    fn a_starting_host_is_reported_as_starting_and_refuses_a_quit_decision() {
        run_case("starting");
    }

    #[test]
    fn a_failed_host_reports_the_workers_error_on_the_status() {
        run_case("failed");
    }

    #[test]
    fn an_unreachable_agent_is_an_error_not_a_ready_status() {
        run_case("unreachable");
    }

    #[test]
    fn an_owned_host_counts_its_activity_and_a_stopped_host_reports_none() {
        run_case("owned");
    }

    #[test]
    fn a_failed_stop_is_a_stopping_status_with_its_reason() {
        run_case("failed-stop");
    }

    #[test]
    fn a_spent_recovery_budget_is_reported_as_restart_required() {
        run_case("gave-up");
    }

    #[test]
    fn a_quit_while_another_action_owns_the_barrier_starts_no_stop() {
        run_case("quit-barrier");
    }

    #[test]
    fn a_forced_quit_can_join_cleanup_during_maintenance() {
        run_case("force-maintenance");
    }

    #[test]
    fn a_repeated_quit_is_answered_without_starting_a_second_stop() {
        run_case("quit-repeat");
    }

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime for the status poll")
            .block_on(future)
    }

    fn mock_app() -> tauri::App<tauri::test::MockRuntime> {
        tauri::test::mock_builder()
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap()
    }

    fn run_case(case: &str) {
        let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/host-fixtures");
        std::fs::create_dir_all(&parent).unwrap();
        let home = tempfile::tempdir_in(&parent).unwrap();
        // A unix `sun_path` is 104 bytes on macOS, so the socket lives in the
        // short system temp dir rather than beside the fixture home.
        let socket = tempfile::tempdir().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "agent_supervisor::block_fixtures::host_fixture",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CASE, case)
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .env("FUTURE_HOME", home.path().join(".future"))
            .env("FUTURE_DESKTOP_AGENT_MODE", "auto")
            .env("FUTURE_AGENT_SOCKET", socket.path().join("agent.sock"))
            .env_remove("FUTURE_AGENT_GRPC_ADDR")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(120);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                child.kill().unwrap();
                let output = child.wait_with_output().unwrap();
                panic!(
                    "{case} timed out: {} {}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let output = child.wait_with_output().unwrap();
        // Hoisted for the same reason as the host fixture: a passing
        // assertion never evaluates its message arguments.
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{case}: {stdout} {stderr}");
    }

    #[test]
    fn host_fixture() {
        let Ok(case) = std::env::var(CASE) else {
            return;
        };
        if case == "starting" {
            let endpoint = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            endpoint.set_nonblocking(true).unwrap();
            let address = endpoint.local_addr().unwrap();
            let starter = crate::agent_host::host().clone();
            let thread = std::thread::spawn(move || starter.start(format!("http://{address}")));
            // Accepting without answering keeps the host in `Starting`, which is
            // the phase the status poll and the quit decision have to report.
            let deadline = Instant::now() + Duration::from_secs(5);
            let _peer = loop {
                match endpoint.accept() {
                    Ok((peer, _)) => break peer,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "the probe did not connect");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("accept probe: {error}"),
                }
            };
            let status = block_on(agent_status());
            assert_eq!(status.phase, "starting");
            assert_eq!(
                status.startup.as_ref().unwrap().stage,
                future_agent::service::StartupStage::Preparing,
            );
            assert!(status.error.is_none());
            assert!(status.shutdown.is_none());
            // Starting is *not* "no work": the count cannot be read yet, so the
            // close request must confirm rather than exit.
            assert_eq!(
                on_close_requested(),
                QuitDecision::Confirm { open_dialog: true }
            );
            crate::agent_host::host().request_stop();
            let _ = crate::agent_host::host().stop();
            assert!(thread.join().unwrap().is_err());
            return;
        }
        if case == "failed" {
            let root = future_rpc::home::future_home();
            std::fs::create_dir_all(root.join("agent")).unwrap();
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(root.join("agent/agent-instance.lock"))
                .unwrap();
            fs2::FileExt::try_lock_exclusive(&file).unwrap();
            let error = crate::agent_host::host()
                .start("auto".into())
                .unwrap_err()
                .to_string();
            let status = block_on(agent_status());
            assert_eq!(status.phase, "unavailable");
            assert_eq!(
                status.error.as_deref(),
                Some(error.as_str()),
                "the status carries the worker's own refusal, not a substitute"
            );
            return;
        }
        if case == "unreachable" {
            // No Agent is running and none is startable from a status poll: the
            // poll must report the transport error instead of a phase.
            let status = block_on(agent_status());
            assert_eq!(status.phase, "unavailable");
            assert!(
                status.error.is_some(),
                "an unreachable Agent is an error, not silence: {status:?}"
            );
            assert!(status.shutdown.is_none());
            return;
        }
        if case == "owned" {
            crate::agent_host::host().start("auto".into()).unwrap();
            assert!(crate::agent_host::host().owns_agent());
            let status = block_on(agent_status());
            // The status carries the reason when it is not ready; without it a
            // red run says only "unavailable" and the reader has to guess which
            // of the transport, handshake or data-root checks refused it.
            assert_eq!(status.phase, "ready", "{status:?}");
            assert_eq!(
                status.agent_version.as_deref(),
                Some(crate::build_info::VERSION)
            );
            // An owned but idle Agent has zero active work: the quit proceeds.
            assert_eq!(on_close_requested(), QuitDecision::Proceed);
            crate::agent_host::host().stop().unwrap();
            assert_eq!(
                crate::agent_host::host().phase(),
                crate::agent_host::Phase::Stopped
            );
            // A stopped host cannot report activity at all, which is also zero.
            assert_eq!(on_close_requested(), QuitDecision::Proceed);
            return;
        }
        if case == "failed-stop" {
            crate::desktop_shutdown::fail_for_test("fixture stop failure");
            let error = crate::desktop_shutdown::stop("fixture").unwrap_err();
            assert!(error.to_string().contains("fixture stop failure"));
            let status = block_on(agent_status());
            assert_eq!(status.phase, "stopping");
            assert_eq!(status.error.as_deref(), Some("fixture stop failure"));
            assert!(status.shutdown.is_some());
            return;
        }
        if case == "gave-up" {
            // A budget that ran out is a state the page must name, not a phase
            // that still reads "starting" while nothing is being started. Driven
            // through `give_up` itself: writing these fields here would pass even
            // if the watchdog never called it, which is the defect this case is
            // meant to catch.
            let app = mock_app();
            give_up(app.handle(), "Embedded Agent worker panicked", 3, 3);
            assert_eq!(
                recovery_gave_up().as_deref(),
                Some("Embedded Agent worker panicked")
            );
            assert_eq!(recovery_gave_up_attempts(), 3);
            assert!(
                GAVE_UP_DIALOG_SHOWN.load(Ordering::Acquire),
                "the episode owes its one dialog"
            );
            let status = block_on(agent_status());
            assert_eq!(status.phase, "restart_required");
            let error = status.error.unwrap_or_default();
            assert!(error.contains("Embedded Agent worker panicked"), "{error}");
            assert!(error.contains("attempt 3/3"), "{error}");
            assert!(error.contains("Restart FutureOS"), "{error}");
            return;
        }
        if case == "quit-barrier" {
            let app = mock_app();
            let action = crate::desktop_shutdown::claim_action("update").unwrap();
            // Another maintenance action owns the barrier, so the quit is
            // refused: no stop operation may be published by it.
            request_quit(app.handle().clone(), false);
            drop(action);
            assert!(
                crate::desktop_shutdown::snapshot().is_none(),
                "a refused quit must not begin a stop"
            );
            assert!(!exit_authorized());
            return;
        }
        if case == "force-maintenance" {
            let app = mock_app();
            let _action = crate::desktop_shutdown::claim_action("update").unwrap();
            request_quit(app.handle().clone(), true);
            assert!(FORCE_QUIT_REQUESTED.load(Ordering::Acquire));
            assert!(crate::desktop_shutdown::snapshot().is_some());
            return;
        }
        if case == "quit-repeat" {
            let app = mock_app();
            request_quit(app.handle().clone(), true);
            assert!(
                crate::desktop_shutdown::snapshot().is_some(),
                "the first request publishes the shared stop"
            );
            assert!(crate::desktop_shutdown::is_stopping());
            // The second request is answered by the first: no second waiter and
            // no second stop.
            request_quit(app.handle().clone(), true);
            return;
        }
        panic!("unknown case {case}");
    }
}
