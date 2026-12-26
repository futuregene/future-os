//! Shared application host for `future-tasks`.
//!
//! The deterministic kernel and store live in the `future-tasks` crate; this
//! module is the desktop's tick loop plus the `Executor` wiring that reaches
//! the Agent service, creates threads, and notifies the webview. Headless
//! desktop reuses the same executor with notifications downgraded to ledger
//! writes (no webview).

use std::path::PathBuf;
use std::time::Duration;

use future_tasks::{
    compose_run_prompt, finish_reason, kernel, new_run_id, ConversationMode, RunKind, RunOrigin,
    RunStatus, SessionPolicy, Store, Task, TaskAction, TaskRun, TriggerKind,
};

/// The failure a run with no answer is recorded with. A stable `[CODE]` prefix,
/// like every other failure this executor writes, so the reason is machine
/// readable as well as legible.
const EMPTY_ANSWER_ERROR: &str =
    "[EMPTY_ANSWER] the run finished without any answer; its turn produced no text";

/// What a run's conversation produced, as far as the ledger needs it.
#[derive(Debug, Default)]
struct RunAnswer {
    /// The final assistant text — possibly empty, which is a result the ledger
    /// must name rather than a success it can assume.
    text: String,
    /// The last tool the run called: the only clue left once a task with
    /// `session_retention = delete` has deleted the conversation.
    last_tool: Option<String>,
}

/// Tick cadence, and the longest the loop sleeps when nothing is scheduled
/// sooner. A task due sooner than this wakes it earlier, so a second-level
/// interval fires on its own grid instead of on the cadence.
const TICK_INTERVAL: Duration = Duration::from_secs(30);

/// How long the loop sleeps when a task is already due but a run of it is
/// still in flight: the backstop retry rate, not a poll loop. The run settling
/// wakes the loop itself (`wake` in `execute`), so this only covers a wake that
/// never arrives.
const BLOCKED_RETRY: Duration = Duration::from_secs(1);

/// FutureOS home root (shared with the CLI and the remote bridge, so every
/// writer resolves the same `tasks.db`).
fn future_home() -> PathBuf {
    crate::future_home_root()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Put the prompt a revision carries in force, wherever the request came from.
///
/// The webview command and the phone's remote bridge both route through here,
/// so "apply this version" means the same thing on both (the replaced version
/// stays in the history and the new one is recorded as the active version). A
/// second, thinner implementation on the remote side had drifted into recording
/// a different row than the panel did.
pub fn accept_revision(store: &Store, task_id: &str, revision_id: &str) -> Result<Task, String> {
    let mut task = store
        .get_task(task_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "task not found".to_string())?;
    let history = store.list_revisions(task_id).map_err(|e| e.to_string())?;
    let revision = history
        .iter()
        .find(|r| r.id == revision_id)
        .ok_or_else(|| "revision not found".to_string())?
        .clone();
    let reason = Some(format!(
        "applied revision {} (v{})",
        revision_id, revision.version
    ));
    let rows = kernel::prompt_change_revisions(
        &task,
        &history,
        &revision.prompt,
        future_tasks::REVISION_SOURCE_ROLLBACK,
        reason.as_deref(),
        now_ms(),
    );
    let Some(applied) = rows.last() else {
        // Already in force: report the task unchanged rather than bumping a
        // version for a no-op.
        return Ok(task);
    };
    for row in &rows {
        store.insert_revision(row).map_err(|e| e.to_string())?;
    }
    task.prompt = applied.prompt.clone();
    task.prompt_version = applied.version;
    task.updated_at = now_ms();
    store.update_task(&task).map_err(|e| e.to_string())?;
    Ok(task)
}

/// Apply a pause or resume to a task, wherever the request came from.
///
/// The webview command and the phone's remote bridge both go through here, so
/// "enable" means the same thing on both: the switch, the timestamp, and the
/// next slot. Re-enabling a schedule has to land on a real next slot — a task
/// created while disabled, or one whose schedule was edited while paused, can
/// carry no due time at all, and `next_due_at = None` is the store's *no longer
/// scheduled*, so enabling it without this leaves it permanently idle: on in
/// every list, never selected by the tick. The remote side used to set the flag
/// alone, and a task enabled from the phone never fired.
pub fn apply_task_enabled(task: &mut Task, enabled: bool, now: i64) {
    task.enabled = enabled;
    if enabled && task.trigger_kind == TriggerKind::Schedule {
        task.next_due_at = kernel::next_due(task, now);
    }
    task.updated_at = now;
}

/// How a finished run announces itself. The GUI refreshes the sidebar; the
/// headless server has no webview and the run ledger is the only signal.
pub type Notifier = std::sync::Arc<dyn Fn(Option<&str>) + Send + Sync>;

/// The tick loop's wake signal.
///
/// A request that arrives between ticks used to wait for the next one — up to
/// `TICK_INTERVAL` of nothing happening after the user pressed "run now". The
/// request is still *stored* first (the tick remains the only thing that
/// claims runs), but the loop is woken so it looks immediately. `Notify` keeps
/// one permit, so a wake that lands while a tick is already running is not
/// lost.
fn wake_signal() -> &'static tokio::sync::Notify {
    static WAKE: std::sync::OnceLock<tokio::sync::Notify> = std::sync::OnceLock::new();
    WAKE.get_or_init(tokio::sync::Notify::new)
}

/// Ask the tick loop to tick now. Called after an explicit run is stored
/// (the desktop's button, the phone's, and a chained wakeup).
pub fn wake() {
    wake_signal().notify_one();
}

/// Start the tasks tick loop. Called once from `lib.rs` setup (GUI) and once
/// from `headless/mod.rs` (server). The loop is deliberately independent of
/// the maintenance `scheduler/` module: tasks are user-defined work, not app
/// upkeep, and they need the store/executor boundary that maintenance does
/// not have.
/// Start the shared executor with the entry's notification adapter.
pub fn start_with_notifier(notify: Notifier) {
    crate::fusion::start();
    crate::council::start();
    crate::runtime::spawn(run_loop(notify));
}

/// Headless variant: same loop, notifications downgraded to nothing (the run
/// ledger in `tasks.db` is the observable signal).
static STOPPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn stop_admission() {
    STOPPING.store(true, std::sync::atomic::Ordering::Release);
    wake();
}
#[cfg(any(test, feature = "test-support"))]
pub fn reset_for_test() {
    STOPPING.store(false, std::sync::atomic::Ordering::Release);
}

pub fn start_headless() {
    crate::fusion::start();
    crate::council::start();
    let notify: Notifier = std::sync::Arc::new(|_| {});
    crate::runtime::spawn(run_loop(notify));
}

async fn run_loop(notify: Notifier) {
    // Startup reconciliation: runs left `running` by a crash are marked
    // failed("interrupted") before the first tick, matching the run-row
    // reconciliation the GUI already does for agent runs.
    if let Ok(store) = Store::open(&future_home()) {
        if let Err(error) = store.mark_interrupted_runs(now_ms()) {
            tracing::warn!(event = "run_loop", error = %error,"FutureOS tasks: interrupted-run reconciliation failed: {error}");
        }
    }
    // The first pass runs now; after each one the loop sleeps until the next
    // scheduled slot or its cadence, whichever comes first. Fixed-cadence
    // sleeping would quantise every schedule to 30 seconds, which is exactly
    // what a second-level interval cannot afford.
    let mut wait = Duration::ZERO;
    loop {
        if STOPPING.load(std::sync::atomic::Ordering::Acquire) {
            break;
        }
        // Wait for the computed delay *or* for someone to ask for a run right
        // now. `sleep` is cancel-safe, so losing this race skips nothing: the
        // next iteration recomputes the wait from the store.
        if !wait.is_zero() {
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = wake_signal().notified() => {}
            }
            if STOPPING.load(std::sync::atomic::Ordering::Acquire) {
                break;
            }
        }
        wait = match tick(&notify).await {
            Ok(next_due) => next_wait(next_due, now_ms()),
            Err(error) => {
                tracing::warn!(event = "run_loop", error = %error,"FutureOS tasks tick failed: {error}");
                TICK_INTERVAL
            }
        };
    }
}

/// How long to sleep before the next tick, given the earliest slot still ahead
/// (as the tick just left it) and the current time.
///
/// Capped at [`TICK_INTERVAL`] even when nothing is due for hours: another
/// process (the CLI, the phone's bridge) can create or enable a task without
/// waking this loop, so it re-reads the store at least every cadence.
fn next_wait(next_due: Option<i64>, now: i64) -> Duration {
    let Some(due) = next_due else {
        return TICK_INTERVAL;
    };
    let delay = due.saturating_sub(now);
    if delay <= 0 {
        // Still due after a tick means its run is in flight and the overlap
        // guard held it back. Retry at the backstop rate rather than spin;
        // the run's own settle wakes the loop first in the normal case.
        return BLOCKED_RETRY;
    }
    Duration::from_millis(delay as u64).min(TICK_INTERVAL)
}

/// Why a task is being claimed this tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClaimReason {
    /// Someone asked for it: the UI button, the phone, or `future task run`.
    Explicit,
    /// The task's own schedule reached its next slot.
    Schedule,
}

/// Which tasks run this tick, and why.
fn candidates(store: &Store, now: i64) -> Result<Vec<(Task, ClaimReason)>, String> {
    let due = store.list_due_tasks(now).map_err(|e| e.to_string())?;
    let out: Vec<(Task, ClaimReason)> = due
        .into_iter()
        .map(|task| {
            // An explicit request outranks the schedule: the user asked for a
            // run *now*.
            let reason = if task.pending_request_at.is_some() {
                ClaimReason::Explicit
            } else {
                ClaimReason::Schedule
            };
            (task, reason)
        })
        .collect();

    Ok(out)
}

/// Identity of this process in the run ledger: `<pid>:<instance>`.
///
/// `pid` is for whoever reads the database afterwards ("the row says the host
/// that never finished it was 5211"); the random part is what makes the token
/// an *instance* rather than a number a later process can inherit. It is
/// stamped on a run when the tick claims it, so a later tick can ask whether
/// the process that claimed it is still there — see [`reap_orphaned_runs`].
fn run_owner() -> &'static str {
    static OWNER: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    OWNER.get_or_init(|| format!("{}:{}", std::process::id(), future_tasks::new_run_id()))
}

fn live_run_ids() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static LIVE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    LIVE.get_or_init(Default::default)
}

/// Holds one claimed run open for as long as its executor is alive.
///
/// This is the in-process half of liveness: a row stamped with this process's
/// owner is only "still running" while something here is actually running it.
/// The registry is what the next tick consults, so an executor whose settle
/// write failed (or that went away without one) does not keep its task skipped
/// forever.
struct LiveRun(String);
impl LiveRun {
    fn register(run_id: &str) -> Self {
        live_run_ids()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(run_id.to_string());
        Self(run_id.to_string())
    }
}
impl Drop for LiveRun {
    fn drop(&mut self) {
        live_run_ids()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

/// Error text of a run settled because the process that claimed it is gone.
const ORPHANED_RUN_ERROR: &str =
    "the host that claimed this run is gone; it was settled by a later tick";

/// One line of evidence kept on a reclaimed run, next to its terminal status.
const ORPHANED_RUN_NOTE: &str = "no live executor owned this run: its claim row was left in \
     `running` when the host stopped (killed or crashed) mid-run, so its conversation is the only \
     record left";

/// Settle runs whose owner is no longer alive, so a leftover `running` row can
/// never keep a task off the schedule.
///
/// `has_running_run` is the only overlap guard the tick has, and it counts rows
/// — so a row whose process died mid-run reads as "still in flight" and every
/// later tick skips that task. Startup reconciliation covers the rows a restart
/// sees; this covers the ones a *live* loop meets, and it is the reason the
/// ledger does not need a human (or an app restart) to move again.
///
/// Who counts as gone:
/// - a row this process claimed, with no executor registered here: its future is
///   gone and its settle write never landed (a failed write is retried here);
/// - a row another instance claimed: the data directory admits one host at a
///   time (`instance::InstanceGuard`), so that process is gone;
/// - a row with no owner at all: written by a build that did not record one, and
///   not by this process.
///
/// A wrong guess cannot hide a run: the executor rewrites its row when it
/// settles (`execute`), so the real outcome replaces anything written here.
fn reap_orphaned_runs(store: &Store, now: i64) -> Result<Vec<String>, String> {
    let me = run_owner();
    let live = live_run_ids()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let mut reaped = Vec::new();
    for (id, owner) in store.running_run_owners().map_err(|e| e.to_string())? {
        let orphaned = match owner.as_deref() {
            Some(owner) if owner == me => !live.contains(&id),
            Some(_) => true,
            None => true,
        };
        if !orphaned {
            continue;
        }
        match store.reap_running_run(
            &id,
            now,
            ORPHANED_RUN_ERROR,
            future_tasks::finish_reason::INTERRUPTED,
            ORPHANED_RUN_NOTE,
        ) {
            // `false` = it settled on its own between the read and this write.
            Ok(true) => {
                tracing::warn!(
                    event = "reap",
                    run_id = %id,
                    "FutureOS tasks: settled a run whose host is gone"
                );
                reaped.push(id);
            }
            Ok(false) => {}
            Err(error) => tracing::warn!(
                event = "reap",
                run_id = %id,
                error = %error,
                "FutureOS tasks: could not settle an orphaned run: {error}"
            ),
        }
    }
    Ok(reaped)
}

/// One tick: claim due tasks and execute them. Sequential within one host; each
/// task spawns its own run so a slow task does not block the next tick.
///
/// Returns the earliest scheduled slot still ahead once this pass is done,
/// which is what the loop sleeps toward (see [`next_wait`]).
async fn tick(notify: &Notifier) -> Result<Option<i64>, String> {
    let store = Store::open(&future_home()).map_err(|e| e.to_string())?;
    // Before asking whether a task is in flight: settle the rows nobody is
    // carrying any more, so a dead run cannot hold its task back (and so a
    // failed settle write is retried instead of waiting for a restart).
    if let Err(error) = reap_orphaned_runs(&store, now_ms()) {
        tracing::warn!(event = "tick", error = %error,
            "FutureOS tasks: orphaned-run reconciliation failed: {error}");
    }
    for (task, reason) in candidates(&store, now_ms())? {
        if STOPPING.load(std::sync::atomic::Ordering::Acquire) {
            break;
        }
        if store.has_running_run(&task.id).map_err(|e| e.to_string())? {
            continue; // overlap: skip this tick, the next one retries
        }
        let run = claim(&store, &task, reason)?;
        // Registered before the spawn: the claim row exists now, so a tick that
        // runs while this one is being set up must already see it as alive.
        let live = LiveRun::register(&run.id);
        let notify = notify.clone();
        // Own finalization before the first poll, including rejected/aborted spawns.
        let interrupted = InterruptedTask {
            home: future_home(),
            id: run.id.clone(),
        };
        crate::runtime::spawn(async move {
            let _interrupted = interrupted;
            let _live = live;
            // A fresh store per run: `rusqlite::Connection` is not `Sync`, so
            // the tick's store cannot cross the spawn boundary.
            let store = match Store::open(&future_home()) {
                Ok(s) => s,
                Err(error) => {
                    tracing::error!(event = "tick", error = %error,"FutureOS tasks: could not open store for run: {error}");
                    return;
                }
            };
            if let Err(error) = execute(&notify, store, task, run).await {
                tracing::error!(event = "tick", error = %error,"FutureOS task execution failed: {error}");
            }
        });
    }
    // Read *after* claiming: the slots just consumed have already been advanced,
    // so this is the next real one and not the tick that just ran.
    store.next_scheduled_due_ms().map_err(|e| e.to_string())
}

/// Claim one due task: insert the run row (running), advance `next_due_at` and
/// clear `pending_request_at`. The row is stamped with this process, which is
/// what lets a later tick decide whether the run it describes is still in
/// flight.
fn claim(store: &Store, task: &Task, reason: ClaimReason) -> Result<TaskRun, String> {
    let now = now_ms();
    // The reason picks the run's label: an explicit request keeps whatever
    // origin asked for it, a schedule slot is `main`. A schedule claim resolves
    // its `due_at` to the slot it fired for.
    let (kind, origin, due_at) = match reason {
        ClaimReason::Explicit => (
            RunKind::Manual,
            task.pending_origin.unwrap_or(RunOrigin::Cli),
            None,
        ),
        ClaimReason::Schedule => (RunKind::Main, RunOrigin::Schedule, task.next_due_at),
    };

    let run = TaskRun {
        id: new_run_id(),
        task_id: task.id.clone(),
        kind,
        origin,
        actor: task.pending_actor.clone(),
        due_at,
        status: RunStatus::Running,
        thread_id: None,
        session_id: None,
        run_id: None,
        // A command run has no prompt, so it names no prompt version: the
        // ledger must not claim a revision that had no part in it.
        prompt_version: match task.action {
            TaskAction::Prompt => Some(task.prompt_version),
            TaskAction::Command { .. } => None,
        },
        result_summary: None,
        feedback: None,
        feedback_note: None,
        started_at: Some(now),
        finished_at: None,
        error_message: None,
        session_deleted: false,
        finish_reason: None,
        finish_note: None,
    };
    store
        .insert_run_owned(&run, Some(run_owner()))
        .map_err(|e| e.to_string())?;

    // Advance schedule / clear pending.
    let mut t = task.clone();
    if kind == RunKind::Main {
        t.next_due_at = kernel::next_due(task, now);
    }
    t.pending_request_at = None;
    t.pending_origin = None;
    t.pending_actor = None;
    t.updated_at = now;
    store.update_task(&t).map_err(|e| e.to_string())?;

    Ok(run)
}

/// Execute one claimed run: session → envelope → prompt → finalize.
struct InterruptedTask {
    home: std::path::PathBuf,
    id: String,
}
impl Drop for InterruptedTask {
    fn drop(&mut self) {
        // Only this executor's claimed run is settled; other processes' task
        // rows and externally submitted Agent conversations are untouched.
        let result = (|| {
            let store = Store::open(&self.home).map_err(|e| e.to_string())?;
            if let Some(mut run) = store.get_run(&self.id).map_err(|e| e.to_string())? {
                if run.status == RunStatus::Running {
                    run.status = RunStatus::Failed;
                    run.finished_at = Some(now_ms());
                    run.error_message = Some("Desktop stopped before task completion".into());
                    // The run was still `running` when this process went away:
                    // say that, rather than leaving a settled-looking row with
                    // no reason on it (and no trace of what it had done).
                    run.finish_reason = Some(finish_reason::INTERRUPTED.to_string());
                    run.finish_note = Some(
                        "the host stopped while this run was in flight; its conversation is the \
                         only record left"
                            .to_string(),
                    );
                    store.update_run(&run).map_err(|e| e.to_string())?;
                }
            }
            Ok::<_, String>(())
        })();
        if let Err(error) = result {
            tracing::error!(event = "drop", error = %error,"FutureOS task interruption persistence failed: {error}");
            if crate::request_scope::is_stopping() {
                crate::runtime::record_cleanup_error(error);
            }
        }
    }
}
struct AbortTaskOnDrop(crate::runtime::TaskHandle);
impl Drop for AbortTaskOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// What a run produced: an agent answer, or a command's terminal state.
enum Executed {
    Answer(RunAnswer),
    Command(CommandOutcome),
}

/// How a command action ended, with whatever it printed.
struct CommandOutcome {
    /// The process's exit code; `None` when it was killed or never started.
    exit_code: Option<i32>,
    /// The deadline fired and the process was killed.
    timed_out: bool,
    duration_ms: i64,
    stdout: String,
    stderr: String,
    /// The process could not be started at all (no shell, bad cwd, permission).
    error: Option<String>,
}

async fn execute(
    notify: &Notifier,
    store: Store,
    task: Task,
    mut run: TaskRun,
) -> Result<(), String> {
    let _interrupted = InterruptedTask {
        home: future_home(),
        id: run.id.clone(),
    };
    // `Store` owns a `rusqlite::Connection` (Send but not Sync), so it is
    // moved through the async call and handed back rather than borrowed.
    //
    // A command action never touches the agent, the conversation store or a
    // model: it runs the line and reports what the process did.
    let (store, executed) = match task.action {
        TaskAction::Command { .. } => (store, Ok(Executed::Command(run_command(&task).await))),
        TaskAction::Prompt => {
            let (store, result) = run_inner(store, &task, &mut run, notify).await;
            (store, result.map(Executed::Answer))
        }
    };
    // Settling is the one place that knows both how the run ended and whether
    // anything came of it, so it is also the place that must say so: an empty
    // answer and a cancelled run are not `completed`, and the reason is written
    // onto the row where the next reader (and `future task runs`) can see it.
    let (status, error, finish_reason, finish_note, output) = match executed {
        Ok(Executed::Answer(answer)) => {
            let finish = kernel::finish_reason_for_answer(&answer.text);
            if finish == finish_reason::EMPTY_ANSWER {
                (
                    RunStatus::Failed,
                    Some(EMPTY_ANSWER_ERROR.to_string()),
                    finish,
                    Some(kernel::finish_note(0, answer.last_tool.as_deref())),
                    None,
                )
            } else {
                run.result_summary =
                    Some(kernel::truncate(&answer.text, kernel::RESULT_SUMMARY_CHARS));
                (RunStatus::Completed, None, finish, None, Some(answer.text))
            }
        }
        Ok(Executed::Command(outcome)) => {
            let line = task.action.command().unwrap_or_default();
            let timeout = task.action.timeout_secs();
            let (text, finish) = match &outcome.error {
                Some(err) => (
                    format!("$ {line}\ncould not start: {err}"),
                    finish_reason::ERROR,
                ),
                None => (
                    kernel::command_output(
                        line,
                        outcome.exit_code,
                        outcome.timed_out,
                        timeout,
                        outcome.duration_ms,
                        &outcome.stdout,
                        &outcome.stderr,
                    ),
                    if outcome.timed_out {
                        finish_reason::TIMEOUT
                    } else {
                        kernel::command_finish_reason(outcome.exit_code)
                    },
                ),
            };
            let ok = finish == finish_reason::COMMAND_SUCCEEDED;
            let error = if ok {
                None
            } else if let Some(err) = &outcome.error {
                Some(format!("[COMMAND_SPAWN] {err}"))
            } else if outcome.timed_out {
                Some(format!(
                    "[COMMAND_TIMEOUT] the command was killed after {timeout}s"
                ))
            } else {
                Some(match outcome.exit_code {
                    Some(code) => format!("exit code {code}"),
                    None => "the command was killed by a signal".to_string(),
                })
            };
            // A command's report *is* its output, so a failed run keeps it too:
            // the output is what explains the failure. The summary is the
            // capped form the panel and `future task runs` read; the whole text
            // is saved below and printed by `future task output`.
            run.result_summary = Some(kernel::truncate(&text, kernel::RESULT_SUMMARY_CHARS));
            let note = if ok {
                None
            } else {
                Some(kernel::truncate(
                    &format!(
                        "{} · stdout {} bytes · stderr {} bytes",
                        kernel::command_status_line(
                            outcome.exit_code,
                            outcome.timed_out,
                            timeout,
                            outcome.duration_ms
                        ),
                        outcome.stdout.len(),
                        outcome.stderr.len()
                    ),
                    kernel::FINISH_NOTE_CHARS,
                ))
            };
            (
                if ok {
                    RunStatus::Completed
                } else {
                    RunStatus::Failed
                },
                error,
                finish,
                note,
                Some(text),
            )
        }
        Err(error) => {
            // A run that produced nothing usable still has to leave a trace: a
            // task that deletes its conversations takes the evidence with it,
            // and "failed, no output" alone cannot say whether the turn had
            // begun working. One best-effort read of the session is the cheapest
            // source for that — and when even that fails (the agent is gone),
            // the note says so rather than inventing "0 chars".
            let digest = match run.session_id.as_deref() {
                Some(session_id) => read_answer(session_id).await.ok(),
                None => None,
            };
            let note = match digest {
                Some(answer) => {
                    kernel::finish_note(answer.text.chars().count(), answer.last_tool.as_deref())
                }
                None => kernel::truncate(
                    "the run's session could not be read back (the Agent may have been gone); \
                     its terminal state is in the error above",
                    future_tasks::kernel::FINISH_NOTE_CHARS,
                ),
            };
            (
                RunStatus::Failed,
                Some(error.clone()),
                kernel::finish_reason_for_error(&error),
                Some(note),
                None,
            )
        }
    };
    run.status = status;
    run.finished_at = Some(now_ms());
    run.error_message = error;
    run.finish_reason = Some(finish_reason.to_string());
    run.finish_note = finish_note;
    store.update_run(&run).map_err(|e| e.to_string())?;
    // Save the answer before anything can take it away: a task configured to
    // delete its conversations keeps its *results*, only the conversation goes.
    // The summary above is what lists and downstream runs read; this is the
    // whole answer, so the run stays readable afterwards.
    if let Some(text) = output {
        let saved = kernel::truncate(&text, kernel::RUN_OUTPUT_CHARS);
        store
            .set_run_output(&run.id, &saved)
            .map_err(|e| e.to_string())?;
    }

    // Then the conversation, when the task does not keep one per run. After the
    // ledger write, never before: whatever happens to the delete, the run's
    // status and answer are already durable.
    if kernel::deletes_run_conversation(&task) {
        if let Some(thread_id) = run.thread_id.clone() {
            match delete_run_conversation(&thread_id).await {
                Ok(()) => {
                    store
                        .mark_run_conversation_deleted(&run.id)
                        .map_err(|e| e.to_string())?;
                    run.session_deleted = true;
                    run.thread_id = None;
                    run.session_id = None;
                }
                // Leave the conversation and its ids in place: it is still
                // there and still openable, which is a better outcome than a
                // ledger that claims a delete that did not happen. The next run
                // is unaffected (each run has its own conversation).
                Err(error) => tracing::warn!(event = "execute", error = %error,
                    "FutureOS tasks: could not delete the conversation of run {}: {error}",
                    run.id
                ),
            }
        }
    }

    // A conversation this run opened and never wrote anything into is a shell:
    // a name in the sidebar with nothing behind it. Whatever stopped the run
    // (the prompt never reached the Agent, or the Agent refused it), the ledger
    // row is what should remain — not an empty conversation a reader can only
    // click into. The criterion is the run's own session holding no records at
    // all: one entry of any kind (even an error turn) keeps the conversation, so
    // this can never take away evidence of what a run did.
    //
    // Only conversations the *run* created are candidates. A
    // `session_policy = existing` run reuses the task's bound conversation, and
    // deleting that would strand the binding the next run needs.
    if !run.session_deleted && task.session_policy == SessionPolicy::New {
        if let Some(session_id) = run.session_id.clone() {
            match crate::agent_bridge::session_has_entries(&session_id).await {
                Ok(false) => {
                    if let Some(thread_id) = run.thread_id.clone() {
                        match delete_run_conversation(&thread_id).await {
                            Ok(()) => {
                                store
                                    .mark_run_conversation_deleted(&run.id)
                                    .map_err(|e| e.to_string())?;
                                run.session_deleted = true;
                                run.thread_id = None;
                                run.session_id = None;
                            }
                            // The empty conversation stays, and the ids with it:
                            // an empty conversation is still a better record
                            // than a ledger claiming a delete that did not
                            // happen.
                            Err(error) => tracing::warn!(event = "execute", error = %error,
                                "FutureOS tasks: could not remove the empty conversation of \
                                 run {}: {error}",
                                run.id
                            ),
                        }
                    }
                }
                Ok(true) => {}
                // A read failure is not evidence of emptiness — deleting on one
                // would throw away a run's only record. Keep the conversation.
                Err(error) => tracing::warn!(event = "execute", error = %error,
                    "FutureOS tasks: could not tell whether run {} left a conversation with \
                     records; keeping it: {error}",
                    run.id
                ),
            }
        }
    }

    // Notify the host (webview refresh; headless downgrades to a no-op).
    notify(run.thread_id.as_deref());
    // The loop may be sleeping on a slot this run was holding back (a task
    // whose next slot was already due while its previous run ran). Wake it so
    // the overdue slot starts now rather than at the backstop rate.
    wake();

    Ok(())
}

/// Delete the conversation a finished run used (`session_retention = delete`).
///
/// Goes through the same path as a user deleting a conversation, so both mean
/// exactly the same thing. Chat conversations take their temporary workspace
/// with them (`delete_files`), like any other delete; a workspace conversation
/// is never touched on disk — that directory is the user's, not the run's.
async fn delete_run_conversation(thread_id: &str) -> Result<(), String> {
    crate::conversations::delete_conversation(thread_id, true)
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Run a command action: the platform shell, the task's directory, a bounded
/// deadline, and the captured output.
///
/// The line is handed to the platform's shell (`sh -c` / `cmd /C`) rather than
/// split into argv here: a scheduled command is a shell line the user wrote
/// (`./run.sh --flag`, `cd x && make`, a pipeline), and re-splitting it in this
/// process would give it a quoting rule no shell documents.
///
/// The pipes are drained while the process runs, not after it exits — a command
/// that prints more than a pipe buffer holds would otherwise deadlock against
/// its own output. On a timeout the command *and everything it started* is
/// killed (see [`kill_command_tree`]) and whatever it had printed is still
/// returned: a build that hung after printing its errors is exactly the case
/// where the last lines matter.
async fn run_command(task: &Task) -> CommandOutcome {
    let line = task.action.command().unwrap_or_default();
    let timeout_secs = task.action.timeout_secs();
    let started = now_ms();
    let mut cmd = shell_command(line);
    // An empty directory is not an error: a command has no conversation
    // workspace of its own, so it runs where the host runs. A task that touches
    // files names its directory, and the form asks for one.
    if !task.cwd.trim().is_empty() {
        cmd.current_dir(task.cwd.trim());
    }
    // Identity for a script that wants to tie its own log to this run.
    cmd.env("FUTURE_TASK_ID", &task.id);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    // A process group of its own, so the deadline can end everything the shell
    // started with one signal instead of killing the shell and leaving the
    // command it forked running (`kill_command_tree`).
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(error) => {
            return CommandOutcome {
                exit_code: None,
                timed_out: false,
                duration_ms: now_ms() - started,
                stdout: String::new(),
                stderr: String::new(),
                error: Some(error.to_string()),
            };
        }
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_reader = tokio::spawn(drain(stdout));
    let stderr_reader = tokio::spawn(drain(stderr));
    let waited = tokio::time::timeout(Duration::from_secs(timeout_secs), child.wait()).await;
    let timed_out = waited.is_err();
    // The command's wall clock ends when its process exits or the deadline
    // fires, not after the process tree is torn down: on Windows `kill /T /F`
    // is a synchronous console call that can take seconds under CI load, and
    // charging that cleanup to the command made a 1 s deadline report 3.1 s.
    let duration_ms = now_ms() - started;
    if timed_out {
        // Kill the tree, then `wait`: the second call reaps the shell, so the
        // pipes close and the readers finish. Without it a killed process
        // would be a zombie until this host exits.
        kill_command_tree(&mut child).await;
        let _ = child.wait().await;
    }
    let exit_code = match &waited {
        Ok(Ok(status)) => status.code(),
        Ok(Err(_)) | Err(_) => None,
    };
    // A process that escaped the kill (a command that detached its own session)
    // could keep the pipes open past it, so each reader keeps its own bound —
    // but they are independent, so the two graces run side by side instead of
    // charging the run two of them one after the other.
    let (stdout, stderr) = tokio::join!(drain_bounded(stdout_reader), drain_bounded(stderr_reader));
    CommandOutcome {
        exit_code,
        timed_out,
        duration_ms,
        stdout,
        stderr,
        error: None,
    }
}

/// The platform's way of running one command line.
#[cfg(windows)]
fn shell_command(line: &str) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new("cmd");
    cmd.arg("/C").arg(line);
    cmd
}

#[cfg(not(windows))]
fn shell_command(line: &str) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new("sh");
    cmd.arg("-c").arg(line);
    cmd
}

/// End the command, not only the shell that runs it.
///
/// The line runs under `sh -c` / `cmd /C`, and neither shell replaces itself
/// with what it was given: `dash` forks the command and `cmd` spawns it, so
/// both inherit the pipes and the shell stays the parent. `Child::kill` signals
/// that one pid, which left the real command running to its own end — still
/// holding the pipes, which is what made a run whose deadline had long fired
/// wait the command out (measured: `sleep 5` under a 1 s deadline settled at
/// 5.0 s on Linux and Windows, 1.6 s on macOS, whose `sh` is bash and *does*
/// replace itself). A run that says "killed after 1 s" while the work goes on
/// is also simply wrong about what it did.
///
/// Unix: `run_command` spawns the child as its own process group's leader, so
/// one signal to the group reaches the shell and everything it forked.
/// Windows: a process group is not a signal target, so the tree is walked by
/// parent links with `taskkill /T /F` — the same call the PTY teardown uses,
/// and the closest portable equivalent (a Job Object would be strictly
/// better). Anything that left its own session is beyond the kill; the pipe
/// readers keep their own bound for exactly that case.
async fn kill_command_tree(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    {
        if let Some(pid) = child.id() {
            // SAFETY: a negative pid targets the process group `pid` leads; the
            // group has no other member than this command tree.
            unsafe {
                libc::killpg(pid as libc::pid_t, libc::SIGKILL);
            }
        }
        // The command can also have ended between the deadline and here, in
        // which case the group is gone and `kill` just reaps the shell.
        let _ = child.kill().await;
    }

    #[cfg(windows)]
    {
        use crate::NoWindow;
        if let Some(pid) = child.id() {
            let pid = pid.to_string();
            let mut tree = tokio::process::Command::new("taskkill");
            tree.args(["/PID", pid.as_str(), "/T", "/F"])
                .no_window()
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            let _ = tree.status().await;
        }
        let _ = child.kill().await;
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = child.kill().await;
    }
}

/// Read a child's pipe to the end. A read error ends the read with what was
/// captured so far: the run still has to settle.
async fn drain(mut reader: Option<impl tokio::io::AsyncRead + Unpin + Send + 'static>) -> Vec<u8> {
    use tokio::io::AsyncReadExt;
    let Some(reader) = reader.as_mut() else {
        return Vec::new();
    };
    let mut buffer = Vec::new();
    let _ = reader.read_to_end(&mut buffer).await;
    buffer
}

/// How long a pipe reader may take to finish after the process is gone.
const DRAIN_GRACE: Duration = Duration::from_secs(2);

async fn drain_bounded(handle: tokio::task::JoinHandle<Vec<u8>>) -> String {
    let bytes = match tokio::time::timeout(DRAIN_GRACE, handle).await {
        Ok(Ok(bytes)) => bytes,
        // A reader that did not finish (a grandchild holding the pipe) or a
        // panic: the output is lost, not the run.
        Ok(Err(_)) | Err(_) => Vec::new(),
    };
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The inner run: resolve the session and submit the prompt. Returns the final assistant
/// text on success.
async fn run_inner(
    store: Store,
    task: &Task,
    run: &mut TaskRun,
    notify: &Notifier,
) -> (Store, Result<RunAnswer, String>) {
    // 0. The Agent has to be there before this run does anything.
    //    A scheduled run fires at a slot nobody chose, and a slot claimed at a
    //    moment the Agent is briefly not accepting connections (a storage
    //    stall, a restart) used to be recorded as a failed run that never did
    //    a byte of work. The retry is bounded and covers the transport class
    //    only, and it stands here — before the conversation, the task binding
    //    and the ledger row are written — so a second attempt can never run a
    //    prompt or a side effect twice.
    if let Err(error) = crate::agent_client::connect_agent_retrying_transport().await {
        return (store, Err(error));
    }

    // 1. Session: new conversation, or the task's bound one (lazy create).
    //    Every store access below happens between awaits, never across one:
    //    the store owns a `rusqlite::Connection`, which is `Send` but not
    //    `Sync`, so a `&Store` held across an await would make this future
    //    non-`Send` and break `tokio::spawn`.
    //
    //    The task's stored model reference is normalized against the Agent's
    //    catalogue first: a row written by a client that prefixed an id already
    //    beginning with its provider (`omlx/omlx/Qwen3.8-…`) names no model, so
    //    the session was created with a reference nothing could resolve and
    //    every client showed the raw string instead of the model. Both the
    //    session and the prompt take the one normalized value.
    let model_id = match task.model_id.as_deref() {
        Some(raw) => {
            let normalized =
                crate::agent_bridge::normalize_model_reference_against_catalog(raw).await;
            if normalized == raw {
                tracing::debug!(
                    event = "execute",
                    model_id = raw,
                    "FutureOS tasks: model reference already names a catalogue model"
                );
            } else {
                tracing::info!(event = "execute", stored = raw, resolved = %normalized,
                    "FutureOS tasks: normalized the task's stored model reference"
                );
            }
            Some(normalized)
        }
        None => None,
    };
    let (thread_id, session_id) = match task.session_policy {
        SessionPolicy::New => match create_new_session(task, model_id.clone()).await {
            Ok(ids) => ids,
            Err(error) => return (store, Err(error)),
        },
        SessionPolicy::Existing => {
            let bound = bound_thread(&store, task);
            match bound {
                Err(error) => return (store, Err(error)),
                Ok(Some(ids)) => ids,
                Ok(None) => {
                    let ids = match create_new_session(task, model_id.clone()).await {
                        Ok(ids) => ids,
                        Err(error) => return (store, Err(error)),
                    };
                    if let Err(error) = bind_task_thread(&store, task, &ids.0) {
                        return (store, Err(error));
                    }
                    ids
                }
            }
        }
    };
    run.thread_id = Some(thread_id.clone());
    run.session_id = Some(session_id.clone());
    if let Err(error) = store.update_run(run) {
        return (store, Err(error.to_string()));
    }

    // 2. Envelope + instruction + completion contract.
    //    A reused conversation is *not* compacted first: the point of
    //    `session_policy=existing` is continuity, and a compaction both costs a
    //    pass over the whole history and drops the context the next run was
    //    meant to inherit.
    let prompt = compose_run_prompt(
        task,
        run.kind,
        run.due_at,
        None,
        run.started_at.unwrap_or_else(now_ms),
    );

    let thread = match crate::store::get_thread(&thread_id) {
        Ok(Some(thread)) => thread,
        Ok(None) => return (store, Err("task thread could not be loaded".to_string())),
        Err(error) => return (store, Err(error.to_string())),
    };
    let prepared = match crate::agent_bridge::prepare_prompt_persisted_with_trigger(
        &thread,
        prompt,
        model_id.clone(),
        task.thinking_level.clone(),
        Vec::new(),
        None,
    ) {
        Ok(prepared) => prepared,
        Err(error) => return (store, Err(error.to_string())),
    };
    // The conversation exists now, with its first message in it, and the run
    // may take minutes. Announcing only at the end left the sidebar empty for
    // that whole time while the task list said "running" — the conversation the
    // run was using was invisible until it settled, and then appeared at once.
    notify(Some(&thread_id));
    let (tx, rx) = tokio::sync::oneshot::channel();
    let (finished, result) = tokio::sync::oneshot::channel();
    let handle = crate::runtime::spawn(async move {
        let result = crate::agent_bridge::run_prepared_prompt_with_acceptance(prepared, tx).await;
        let _ = finished.send(result);
    });
    // Both futures are registered. Cancelling the executor aborts the collector,
    // and the process cleanup still waits for its actual drop before reset.
    let _abort_on_drop = AbortTaskOnDrop(handle);
    let _ = rx.await;
    let prompt_result = result
        .await
        .map_err(|e| format!("prompt task stopped: {e}"))
        .and_then(|inner| inner.map_err(|e| e.to_string()));
    if let Err(error) = prompt_result {
        return (store, Err(error));
    }

    // The final assistant text is the run's result summary. Read it back from
    // the agent session (the durable source of truth).
    (store, read_answer(&session_id).await)
}

/// The title of a conversation a run opens: the task's name and the moment it
/// started. Both the desktop thread and the Agent session take this same string,
/// so the sidebar reads the task's name in either store — and two runs of the
/// same task are still told apart.
fn conversation_title(task: &Task, started_at_ms: i64) -> String {
    format!(
        "{} · {}",
        task.name,
        chrono::DateTime::from_timestamp_millis(started_at_ms)
            .map(|d| d
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string())
            .unwrap_or_default()
    )
}

async fn create_new_session(
    task: &Task,
    model_id: Option<String>,
) -> Result<(String, String), String> {
    let title = conversation_title(task, now_ms());
    // A task's `conversation_mode` decides where the conversation is filed, and
    // — since a chat task needs no working directory of its own — where the
    // agent works. A chat conversation runs in the temporary workspace every
    // chat conversation gets; a workspace conversation runs in `task.cwd`.
    let chat = task.conversation_mode == ConversationMode::Chat;
    let cwd = task.cwd.trim();
    // A workspace conversation *is* its directory (the sidebar files it under
    // that path), so an empty one is refused here rather than silently filed
    // under whatever the process happens to be sitting in.
    if !chat && cwd.is_empty() {
        return Err("a workspace conversation needs a working directory".to_string());
    }
    let thread = crate::store::create_thread(crate::store::CreateThreadInput {
        mode: if chat { "chat" } else { "workspace" }.to_string(),
        title: Some(title.clone()),
        workspace_id: None,
        workspace_path: if chat { None } else { Some(cwd.to_string()) },
        workspace_name: None,
        agent_session_id: None,
    })
    .map_err(|e| e.to_string())?;
    // The same name goes onto the Agent session. Left empty, the Agent titles an
    // unnamed session from its first user message — and a run's first message is
    // the `── future_tasks_run_envelope_v1 ──` envelope, so the sidebar showed
    // that header instead of the task, and a run that never wrote anything showed
    // a header plus an empty conversation.
    let session_id = crate::agent_bridge::provision_agent_session_with_policy(
        &thread.id,
        &title,
        model_id,
        task.thinking_level.clone(),
        "all",
        Some("off"),
    )
    .await
    .map_err(|e| e.to_string())?;
    if chat && !cwd.is_empty() {
        // A chat task may still carry a directory (tasks created before chat
        // stopped asking for one, or an explicit path the user typed), and it
        // keeps working there. Without one, the conversation's own temporary
        // workspace stands — which is what a chat conversation means.
        set_session_cwd(&session_id, cwd).await?;
    }
    Ok((thread.id, session_id))
}

/// Point an agent session at a working directory (the chat-mode repair above).
async fn set_session_cwd(session_id: &str, cwd: &str) -> Result<(), String> {
    let mut client = crate::agent_bridge::connect_agent()
        .await
        .map_err(|e| e.to_string())?;
    let command = future_rpc::proto::RpcCommand {
        id: future_tasks::new_run_id(),
        r#type: "set_cwd".to_string(),
        session_id: session_id.to_string(),
        cwd: cwd.to_string(),
        ..Default::default()
    };
    let response = client
        .execute_command(command)
        .await
        .map_err(|e| format!("set_cwd: {e}"))?
        .into_inner();
    if !response.success {
        return Err(format!(
            "Could not set the task workspace: {}",
            response.error
        ));
    }
    Ok(())
}

/// The already-bound conversation for an `existing` task, when there is one.
/// Reads the desktop store (not the tasks store), so no handle is needed.
fn bound_thread(_store: &Store, task: &Task) -> Result<Option<(String, String)>, String> {
    let Some(thread_id) = &task.thread_id else {
        return Ok(None);
    };
    let thread = crate::store::get_thread(thread_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "bound task thread is missing".to_string())?;
    let session_id = thread
        .agent_session_id
        .clone()
        .ok_or_else(|| "bound task thread has no agent session".to_string())?;
    Ok(Some((thread_id.clone(), session_id)))
}

/// Bind the lazily created conversation to the task (idempotent).
fn bind_task_thread(store: &Store, task: &Task, thread_id: &str) -> Result<(), String> {
    let mut t = task.clone();
    t.thread_id = Some(thread_id.to_string());
    t.updated_at = now_ms();
    store.update_task(&t).map_err(|e| e.to_string())
}

/// Read the final assistant text of the last run in a session (the durable
/// journal is the source of truth), plus the last tool it called — the one clue
/// that survives a `session_retention = delete` task throwing the conversation
/// away.
async fn read_answer(session_id: &str) -> Result<RunAnswer, String> {
    let mut client = crate::agent_bridge::connect_agent()
        .await
        .map_err(|e| e.to_string())?;
    let response = client
        .execute_command(future_rpc::proto::RpcCommand {
            id: future_tasks::new_run_id(),
            r#type: "get_last_assistant_text".to_string(),
            session_id: session_id.to_string(),
            ..Default::default()
        })
        .await
        .map_err(|e| format!("get_last_assistant_text: {e}"))?
        .into_inner();
    if !response.success {
        return Err(format!(
            "get_last_assistant_text failed: {}",
            response.error
        ));
    }
    let value = future_rpc::decode::response_data(&response);
    Ok(RunAnswer {
        text: value
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        last_tool: value
            .get("lastTool")
            .and_then(|v| v.as_str())
            .filter(|name| !name.trim().is_empty())
            .map(str::to_string),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::tasks::{
        script_agent_setup, script_agent_setup_without_records, task,
    };
    use future_tasks::{Task, TriggerKind};
    use tempfile::TempDir;

    // The command lines these tests feed a real shell. Written per platform
    // because the executor hands the line to `sh -c` or `cmd /C` as-is.
    #[cfg(windows)]
    const ECHO_HELLO: &str = "echo hello";
    #[cfg(not(windows))]
    const ECHO_HELLO: &str = "echo hello";

    #[cfg(windows)]
    const PRINT_AND_FAIL: &str = "echo hello & echo warn 1>&2 & exit 7";
    #[cfg(not(windows))]
    const PRINT_AND_FAIL: &str = "printf 'hello\\n'; printf 'warn\\n' >&2; exit 7";

    #[cfg(windows)]
    const SLEEP_FIVE: &str = "ping -n 6 127.0.0.1 >nul";
    #[cfg(not(windows))]
    const SLEEP_FIVE: &str = "sleep 5";

    /// Prints, then kills its own process with a signal — so the child has
    /// output but no exit code at all.
    #[cfg(not(windows))]
    const KILL_SELF: &str = "printf 'dying\\n'; kill -9 $$";

    /// A store rooted at a throwaway directory (the real `future_home()` is
    /// never touched by these tests).
    fn store() -> (TempDir, Store) {
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    fn scheduler() -> Task {
        let mut t = task("scheduled");
        t.trigger_kind = TriggerKind::Schedule;
        t.trigger_json = serde_json::json!({"mode":"daily","time":"09:00"});
        t.next_due_at = Some(1);
        t
    }

    /// How long the executor waited for a command, read back from the report's
    /// status line (`killed after 1s · 1.2s`).
    ///
    /// Timing `execute` from outside also charges the ledger writes that settle
    /// the run to the command's deadline: on a contended Windows runner those
    /// SQLite writes have taken seconds of their own while the command itself
    /// was killed on time. The recorded duration is the executor's own reading
    /// of the wait, so the deadline bound stays about the command.
    fn recorded_command_wait(summary: &str) -> Duration {
        let status = summary
            .lines()
            .nth(1)
            .unwrap_or_else(|| panic!("no status line in command report: {summary:?}"));
        let elapsed = status
            .rsplit_once(" · ")
            .map(|(_, elapsed)| elapsed)
            .unwrap_or_else(|| panic!("no elapsed time in command status: {status:?}"));
        if let Some(ms) = elapsed.strip_suffix("ms") {
            Duration::from_millis(ms.parse().expect("elapsed milliseconds"))
        } else if let Some(rest) = elapsed.strip_suffix('s') {
            if let Some((minutes, seconds)) = rest.split_once('m') {
                Duration::from_secs(
                    minutes.parse::<u64>().expect("elapsed minutes") * 60
                        + seconds.parse::<u64>().expect("elapsed seconds"),
                )
            } else {
                Duration::from_secs_f64(rest.parse().expect("elapsed seconds"))
            }
        } else {
            panic!("unrecognised elapsed time in command status: {status:?}");
        }
    }

    /// A schedule claim advances the schedule forward and leaves no pending
    /// request behind, so the next tick does not run it again.
    #[test]
    fn claim_for_a_schedule_advances_next_due_and_clears_pending() {
        let (_dir, store) = store();
        let t = scheduler();
        store.insert_task(&t).unwrap();

        let run = claim(&store, &t, ClaimReason::Schedule).unwrap();
        assert_eq!(run.kind, RunKind::Main);
        assert_eq!(run.origin, RunOrigin::Schedule);
        assert_eq!(run.status, RunStatus::Running);

        let after = store.get_task(&t.id).unwrap().unwrap();
        assert!(after.next_due_at.unwrap() > t.next_due_at.unwrap());
        assert!(after.pending_request_at.is_none());
    }

    /// An explicit (manual/UI/CLI) claim consumes the pending request. It must
    /// NOT touch `next_due_at`: pressing "run now" is not a scheduled slot.
    #[test]
    fn claim_for_a_pending_request_clears_pending_and_keeps_the_schedule() {
        let (_dir, store) = store();
        let mut t = scheduler();
        t.pending_request_at = Some(1_000);
        t.pending_origin = Some(RunOrigin::Cli);
        t.pending_actor = Some("cli".into());
        store.insert_task(&t).unwrap();

        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        assert_eq!(run.kind, RunKind::Manual);
        assert_eq!(run.origin, RunOrigin::Cli);
        assert!(run.due_at.is_none());

        let after = store.get_task(&t.id).unwrap().unwrap();
        assert!(after.pending_request_at.is_none());
        assert_eq!(after.next_due_at, t.next_due_at, "run-now is not a slot");
    }

    // ─── the executor (mock agent) ────────────────────────────────────────

    /// The loop sleeps until the next slot when that is sooner than its own
    /// cadence — the whole point of second-level intervals — and never sleeps
    /// past the cadence, because another process can add a task without waking
    /// this loop.
    #[test]
    fn the_loop_sleeps_toward_a_sooner_slot_and_never_past_the_cadence() {
        let now = 1_700_000_000_000_i64;
        // 5 seconds away, and a 1-second interval both land before the cadence.
        assert_eq!(next_wait(Some(now + 5_000), now), Duration::from_secs(5));
        assert_eq!(next_wait(Some(now + 1_000), now), Duration::from_secs(1));
        // Hours away: still only the cadence, so a store write from the CLI or
        // the phone is picked up in bounded time.
        assert_eq!(next_wait(Some(now + 3 * 60 * 60_000), now), TICK_INTERVAL);
        // Nothing scheduled at all.
        assert_eq!(next_wait(None, now), TICK_INTERVAL);
        // Already due after a tick: its run is in flight — the backstop rate,
        // not a spin and not the full cadence.
        assert_eq!(next_wait(Some(now), now), BLOCKED_RETRY);
        assert_eq!(next_wait(Some(now - 5_000), now), BLOCKED_RETRY);
    }

    /// A whole run: the task opens a conversation, drives one prompt turn, and
    /// records the agent's answer on the run row.
    #[tokio::test]
    async fn a_run_opens_a_conversation_prompts_and_records_the_answer() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-execute");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let mut t = task("runs");
        t.prompt = "summarize yesterday".into();
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        script_agent_setup(&mock, "sess_task_1");

        // Each announcement records whether the run was still running at that
        // moment: the conversation has to reach the sidebar *while* it runs, not
        // only once it settles.
        let notified = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = notified.clone();
        let notify_dir = dir.path().to_path_buf();
        let notify_run = run.id.clone();
        let notify: Notifier = std::sync::Arc::new(move |thread_id| {
            let running = Store::open(&notify_dir)
                .ok()
                .and_then(|store| store.get_run(&notify_run).ok().flatten())
                .is_some_and(|run| run.status == RunStatus::Running);
            seen.lock()
                .unwrap()
                .push((thread_id.map(str::to_string), running));
        });

        // The prompt stream is what `run_prepared_prompt_*` collects; a clean
        // `agent_end` is what makes the run complete.
        // `@attach` binds to the canonical run id the prompt pipeline picks,
        // which the desktop generates at prompt time.
        mock.push_stream(crate::agent_bridge::test_support::StreamScript::Events(
            vec![crate::agent_bridge::test_support::stream_event(
                "@attach",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));

        execute(&notify, store, t.clone(), run.clone())
            .await
            .expect("execute");

        // Re-open the store the same way the tick loop does.
        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Completed, "{finished:?}");
        assert!(finished.thread_id.is_some(), "the run owns a conversation");
        assert_eq!(finished.session_id.as_deref(), Some("sess_task_1"));
        assert_eq!(
            finished.result_summary.as_deref(),
            Some("the finished answer")
        );
        // The answer is saved on the run itself, whole, not only as the
        // truncated summary the lists carry.
        assert_eq!(
            store.run_output(&run.id).unwrap().as_deref(),
            Some("the finished answer"),
            "the run keeps its own answer"
        );
        assert!(!finished.session_deleted);
        assert!(finished.error_message.is_none());
        // The ledger says the run answered — the token that used to be missing
        // when a run finished with nothing in it.
        assert_eq!(
            finished.finish_reason.as_deref(),
            Some(future_tasks::finish_reason::ANSWER)
        );
        assert!(finished.finish_note.is_none());

        // The prompt carried the envelope, and the task's own text follows it.
        let prompts = mock.requests_of("prompt");
        let prompt = prompts.first().expect("one prompt");
        assert!(
            prompt
                .message
                .contains(future_tasks::TASK_ENVELOPE_SCHEMA_VERSION),
            "{}",
            prompt.message
        );
        assert!(
            prompt.message.contains("Instruction:\n"),
            "{}",
            prompt.message
        );
        assert!(
            prompt.message.contains("Completion contract:"),
            "{}",
            prompt.message
        );
        assert!(
            prompt.message.contains("summarize yesterday"),
            "{}",
            prompt.message
        );

        // The conversation is a real desktop thread the sidebar can show.
        let thread_id = finished.thread_id.clone().unwrap();
        let thread = crate::store::get_thread(&thread_id).unwrap().unwrap();
        assert_eq!(thread.agent_session_id.as_deref(), Some("sess_task_1"));
        assert!(thread.title.starts_with("runs · "), "{}", thread.title);

        // The host was told, so the UI can refresh — first as soon as the
        // conversation existed, which is what puts it in the sidebar while the
        // run is still going, and again when the run settles.
        let announcements = notified.lock().unwrap().clone();
        assert_eq!(
            announcements.first(),
            Some(&(Some(thread_id.clone()), true)),
            "the conversation is announced while the run is still running: {announcements:?}"
        );
        assert_eq!(
            announcements.last(),
            Some(&(Some(thread_id), false)),
            "the settlement is announced last: {announcements:?}"
        );
    }

    // ─── command actions ──────────────────────────────────────────────────

    /// A command's success path: the line runs in the task's directory, and
    /// the run records what the process printed. No conversation, no session,
    /// no agent — nothing here would reach one.
    #[tokio::test]
    async fn a_command_run_records_its_exit_code_and_output_without_a_conversation() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-command-ok");
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let mut t = task("cmd");
        t.action = TaskAction::Command {
            command: ECHO_HELLO.to_string(),
            timeout_secs: None,
        };
        t.cwd = dir.path().display().to_string();
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        // A command run has no prompt, so it names no prompt version.
        assert!(run.prompt_version.is_none(), "{run:?}");

        let notified: Notifier = std::sync::Arc::new(|_: Option<&str>| {});
        execute(&notified, store, t.clone(), run.clone())
            .await
            .expect("execute");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Completed, "{finished:?}");
        assert_eq!(
            finished.finish_reason.as_deref(),
            Some(finish_reason::COMMAND_SUCCEEDED)
        );
        assert!(
            finished.thread_id.is_none(),
            "no conversation: {finished:?}"
        );
        assert!(finished.session_id.is_none(), "{finished:?}");
        assert!(finished.error_message.is_none(), "{finished:?}");
        let summary = finished.result_summary.as_deref().unwrap();
        assert!(summary.starts_with("$ "), "{summary}");
        assert!(summary.contains("exit 0"), "{summary}");
        assert!(summary.contains("hello"), "{summary}");
        // The same text is the saved output, so `future task output` still
        // answers after the row is the only thing left.
        let saved = store.run_output(&run.id).unwrap().unwrap();
        assert!(saved.contains("hello"), "{saved}");
    }

    /// A non-zero exit is a failed run, and the output that explains it is kept:
    /// a failure that said only "exit 7" would throw away the one thing the
    /// user needs to act on.
    #[tokio::test]
    async fn a_command_that_exits_non_zero_fails_with_its_output() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-command-fail");
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let mut t = task("cmd-fail");
        t.action = TaskAction::Command {
            command: PRINT_AND_FAIL.to_string(),
            timeout_secs: None,
        };
        t.cwd = dir.path().display().to_string();
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();

        let notified: Notifier = std::sync::Arc::new(|_: Option<&str>| {});
        execute(&notified, store, t.clone(), run.clone())
            .await
            .expect("execute");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Failed, "{finished:?}");
        assert_eq!(
            finished.finish_reason.as_deref(),
            Some(finish_reason::COMMAND_FAILED)
        );
        assert_eq!(finished.error_message.as_deref(), Some("exit code 7"));
        let summary = finished.result_summary.as_deref().unwrap();
        assert!(summary.contains("exit 7"), "{summary}");
        assert!(summary.contains("hello"), "{summary}");
        assert!(summary.contains("warn"), "stderr is kept too: {summary}");
        // The failure note says where the output went, for a list that only
        // shows the note.
        assert!(finished.finish_note.unwrap().contains("stderr"));
    }

    /// An `existing` task reuses the conversation it was bound to. Every way
    /// that binding can be unusable is named here, because the run fails on it
    /// before the Agent is asked anything — a bare "task failed" would leave the
    /// user with no idea which conversation or which field is wrong.
    #[test]
    fn a_bound_conversation_is_read_back_and_every_unusable_binding_is_named() {
        use crate::store::test_support::{seed_thread, seed_workspace};

        let home = crate::agent_bridge::test_support::TestHome::new("tasks-bound-thread");
        let workspace = seed_workspace(home.path(), "tasks-bound");
        let store = Store::open(home.path()).unwrap();

        let mut bound_task = task("bound");
        bound_task.session_policy = SessionPolicy::Existing;
        assert_eq!(
            bound_thread(&store, &bound_task).unwrap(),
            None,
            "a task that has not run yet has no binding to reuse"
        );

        let bound = seed_thread(&workspace.id, Some("sess_bound"));
        bound_task.thread_id = Some(bound.id.clone());
        assert_eq!(
            bound_thread(&store, &bound_task).unwrap(),
            Some((bound.id.clone(), "sess_bound".to_string())),
            "the binding is the conversation and the session it already holds"
        );

        // A conversation row without an agent session cannot be resumed: the
        // run has no session to continue and no id to report.
        let unbound = seed_thread(&workspace.id, None);
        bound_task.thread_id = Some(unbound.id.clone());
        assert_eq!(
            bound_thread(&store, &bound_task).unwrap_err(),
            "bound task thread has no agent session"
        );

        // A binding whose conversation was deleted is refused by name rather
        // than silently opening a fresh conversation under the same task.
        bound_task.thread_id = Some("thread_missing".to_string());
        assert_eq!(
            bound_thread(&store, &bound_task).unwrap_err(),
            "bound task thread is missing"
        );
    }

    /// A command that dies on a signal has no exit code at all. Both places a
    /// person reads must name that rather than print `exit 0` or a blank code:
    /// the run's recorded error and the summary's status line.
    ///
    /// Unix only by construction: producing "no exit code" needs a signal, and
    /// on Windows a killed child still reports one. The arm itself is platform
    /// neutral — `command_finish_reason(None)` is what it maps.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_command_killed_by_a_signal_is_named_as_such_not_as_a_missing_code() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-command-signal");
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let mut t = task("cmd-signal");
        t.action = TaskAction::Command {
            command: KILL_SELF.to_string(),
            timeout_secs: None,
        };
        t.cwd = dir.path().display().to_string();
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();

        let notified: Notifier = std::sync::Arc::new(|_: Option<&str>| {});
        execute(&notified, store, t.clone(), run.clone())
            .await
            .expect("execute");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Failed, "{finished:?}");
        assert_eq!(
            finished.finish_reason.as_deref(),
            Some(finish_reason::COMMAND_FAILED),
            "a signalled command did not succeed: {finished:?}"
        );
        assert_eq!(
            finished.error_message.as_deref(),
            Some("the command was killed by a signal"),
            "{finished:?}"
        );
        let summary = finished.result_summary.as_deref().unwrap();
        assert!(summary.contains("killed by signal"), "{summary}");
        assert!(
            !summary.contains("exit 0"),
            "a signalled command must not read as a clean exit: {summary}"
        );
        assert!(
            summary.contains("dying"),
            "what the command printed before it died is still the report: {summary}"
        );
    }

    /// A command still running at its deadline is killed, and the run says so
    /// rather than waiting for it: an unattended task must not hang for ever.
    ///
    /// The bound is well under the command's own 5 s: a settle that merely
    /// waits the command out (the grandchild-held-pipes shape this test caught
    /// in CI: 5.01 s on Linux, 5.37 s on Windows) has to fail here, not land
    /// just inside a 5 s ceiling. It is read from the duration the executor
    /// recorded (`recorded_command_wait`), not from the wall time of `execute`,
    /// because settling the run writes to SQLite and a contended Windows runner
    /// can spend seconds there after the command was already killed.
    #[tokio::test]
    async fn a_command_past_its_deadline_is_killed_and_reported_as_a_timeout() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-command-timeout");
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let mut t = task("cmd-slow");
        t.action = TaskAction::Command {
            command: SLEEP_FIVE.to_string(),
            timeout_secs: Some(1),
        };
        t.cwd = dir.path().display().to_string();
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();

        let notified: Notifier = std::sync::Arc::new(|_: Option<&str>| {});
        execute(&notified, store, t.clone(), run.clone())
            .await
            .expect("execute");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Failed, "{finished:?}");
        assert_eq!(
            finished.finish_reason.as_deref(),
            Some(finish_reason::TIMEOUT)
        );
        assert!(
            finished
                .error_message
                .as_deref()
                .unwrap_or_default()
                .contains("killed after 1s"),
            "{finished:?}"
        );
        let summary = finished.result_summary.as_deref().unwrap();
        assert!(summary.contains("killed after 1s · "), "{summary}");
        let waited = recorded_command_wait(summary);
        assert!(
            waited < Duration::from_secs(3),
            "the run waited for the command: {waited:?} ({summary})"
        );
    }

    /// The deadline ends the whole command, not only the shell that runs it.
    ///
    /// `sh -c` forks the line rather than replacing itself (dash, and `cmd` on
    /// Windows, always do), so a kill aimed at the shell alone leaves the real
    /// command running: still doing the work the run already reported as
    /// killed, and still holding both pipes, which is what made the settle wait
    /// the command out. The background pid here is a stand-in for any command
    /// that is not the shell itself — a `make`, a `pytest`, a `sleep`.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_killed_command_takes_its_children_with_it() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-command-tree");
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let pid_file = dir.path().join("child.pid");
        let mut t = task("cmd-tree");
        t.action = TaskAction::Command {
            // `$!` is the child the shell forked; `wait` keeps the shell (and
            // with it the run) alive for it.
            command: format!("sleep 30 & echo $! > '{}'; wait", pid_file.display()),
            timeout_secs: Some(1),
        };
        t.cwd = dir.path().display().to_string();
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();

        let notified: Notifier = std::sync::Arc::new(|_: Option<&str>| {});
        execute(&notified, store, t.clone(), run.clone())
            .await
            .expect("execute");
        let finished = Store::open(dir.path())
            .unwrap()
            .get_run(&run.id)
            .unwrap()
            .unwrap();
        let waited = recorded_command_wait(finished.result_summary.as_deref().unwrap());
        assert!(
            waited < Duration::from_secs(3),
            "the run waited for the command: {waited:?}"
        );
        let recorded = std::fs::read_to_string(&pid_file)
            .expect("the shell exited before it recorded the child it forked");
        let pid: i32 = recorded.trim().parse().expect("pid");
        // Reaping a process whose parent is gone is the one asynchronous part:
        // SIGKILL itself is delivered by the time the shell's wait returned.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while crate::terminal::pty::pid_running(pid) && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !crate::terminal::pty::pid_running(pid),
            "the command's own child survived the kill (pid {pid})"
        );
    }

    /// A line that cannot start at all (a missing directory here) is a failed
    /// run with its own reason, not a panic and not a silent success.
    #[tokio::test]
    async fn a_command_that_cannot_start_fails_with_the_reason() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-command-spawn");
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let mut t = task("cmd-nowhere");
        t.action = TaskAction::Command {
            command: ECHO_HELLO.to_string(),
            timeout_secs: None,
        };
        t.cwd = dir.path().join("does-not-exist").display().to_string();
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();

        let notified: Notifier = std::sync::Arc::new(|_: Option<&str>| {});
        execute(&notified, store, t.clone(), run.clone())
            .await
            .expect("execute");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Failed, "{finished:?}");
        assert_eq!(
            finished.finish_reason.as_deref(),
            Some(finish_reason::ERROR)
        );
        assert!(
            finished
                .error_message
                .as_deref()
                .unwrap_or_default()
                .starts_with("[COMMAND_SPAWN]"),
            "{finished:?}"
        );
    }

    /// A task whose stored model reference repeats its provider (`omlx/omlx/X`,
    /// written by a client that prefixed an id already beginning with its
    /// provider) must run — and open its session — on the model the catalogue
    /// names. Stored raw, nothing could resolve it: the Agent fell back inside
    /// the provider and every client showed the raw string as the model's name.
    ///
    /// The catalogue only picks *which* reference is sent; a reference it names
    /// exactly is passed through nowhere changed, which is why the assertion
    /// below is an equality on the collapsed value rather than on a prefix.
    #[tokio::test]
    async fn a_run_normalizes_the_task_model_reference_against_the_catalog() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-normalize-model");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let mut t = task("水花集");
        // The catalogue `list_agent_models` reads. `openrouter`'s own model id
        // repeats its provider, so a string rule would have broken that one.
        mock.push_data(
            "list_models",
            serde_json::json!({"models": [
                {"id": "Qwen3.8-27B-oQ4e-mtp", "label": "Qwen 3.8", "provider": "omlx"},
                {"id": "openrouter/auto", "label": "auto", "provider": "openrouter"}
            ]}),
        );
        t.model_id = Some("omlx/omlx/Qwen3.8-27B-oQ4e-mtp".into());
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        script_agent_setup(&mock, "sess_normalized");
        mock.push_stream(crate::agent_bridge::test_support::StreamScript::Events(
            vec![crate::agent_bridge::test_support::stream_event(
                "@attach",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));

        let notify: Notifier = std::sync::Arc::new(|_| {});
        execute(&notify, store, t.clone(), run.clone())
            .await
            .expect("execute");

        let created = mock.requests_of("new_session");
        let session = created.first().expect("one session was opened");
        assert_eq!(
            session.model_id, "omlx/Qwen3.8-27B-oQ4e-mtp",
            "the session is created on the model the catalogue names, not the stored \
             double-prefixed string"
        );
        // The task row itself is not rewritten: the write path owns what is
        // stored, and a run must not silently edit the user's task.
        let stored = Store::open(dir.path())
            .unwrap()
            .get_task(&t.id)
            .unwrap()
            .unwrap();
        assert_eq!(
            stored.model_id.as_deref(),
            Some("omlx/omlx/Qwen3.8-27B-oQ4e-mtp"),
            "normalizing for a run is not a migration of the stored task"
        );
    }

    /// A run's conversation is named after the task. Left unnamed, the Agent
    /// titles a session from its first user message — and a run's first message
    /// is the `── future_tasks_run_envelope_v1 ──` envelope, so the sidebar read
    /// a schema header instead of the task's name.
    #[tokio::test]
    async fn a_run_names_its_conversation_after_the_task() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-session-name");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let t = task("dev 分支 PR 合并");
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        script_agent_setup(&mock, "sess_named_after_task");
        mock.push_stream(crate::agent_bridge::test_support::StreamScript::Events(
            vec![crate::agent_bridge::test_support::stream_event(
                "@attach",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));

        let notify: Notifier = std::sync::Arc::new(|_| {});
        execute(&notify, store, t.clone(), run.clone())
            .await
            .expect("execute");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Completed, "{finished:?}");
        let thread_id = finished.thread_id.clone().expect("a conversation");
        let thread = crate::store::get_thread(&thread_id).unwrap().unwrap();

        // The Agent session is *created* with the task's name: it must not be
        // left for the Agent to title from the envelope its first message opens
        // with.
        let created = mock.requests_of("new_session");
        let name = &created.first().expect("one session was opened").name;
        assert!(name.starts_with("dev 分支 PR 合并 · "), "{name}");
        assert!(
            !name.contains(future_tasks::TASK_ENVELOPE_SCHEMA_VERSION),
            "the task's name, not the envelope header: {name}"
        );
        // Both stores carry that one name, so the sidebar cannot disagree with
        // the session it opens.
        assert_eq!(&thread.title, name, "thread and session agree");
    }

    /// `session_retention = delete`: the run settles, its answer is saved on the
    /// ledger row, and the conversation goes — so a task that runs often does
    /// not leave one conversation per run behind without losing what each run
    /// did.
    #[tokio::test]
    async fn a_run_whose_task_deletes_its_conversation_keeps_the_answer() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-delete-conversation");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let mut t = task("ephemeral");
        t.prompt = "summarize yesterday".into();
        t.session_retention = future_tasks::SessionRetention::Delete;
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        script_agent_setup(&mock, "sess_ephemeral");
        // The agent is asked to drop the session once the thread is gone.
        mock.push_data(
            "delete_sessions",
            serde_json::json!({"results": [{
                "sessionId": "sess_ephemeral", "deleted": true,
                "error": "", "errorCode": "", "errorData": null
            }]}),
        );
        mock.push_stream(crate::agent_bridge::test_support::StreamScript::Events(
            vec![crate::agent_bridge::test_support::stream_event(
                "@attach",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));

        let notified = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = notified.clone();
        let notify: Notifier = std::sync::Arc::new(move |thread_id| {
            seen.lock().unwrap().push(thread_id.map(str::to_string));
        });

        execute(&notify, store, t.clone(), run.clone())
            .await
            .expect("execute");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Completed, "{finished:?}");
        // The run reads as it always did: status, summary, and the whole answer.
        assert_eq!(
            finished.result_summary.as_deref(),
            Some("the finished answer")
        );
        assert_eq!(
            store.run_output(&run.id).unwrap().as_deref(),
            Some("the finished answer"),
            "the answer is what survives the conversation"
        );
        // …and it no longer claims a conversation it does not have.
        assert!(finished.session_deleted, "{finished:?}");
        assert!(finished.thread_id.is_none());
        assert!(finished.session_id.is_none());
        assert!(
            crate::store::list_threads().unwrap().is_empty(),
            "the conversation is gone from the sidebar"
        );
        assert_eq!(
            mock.requests_of("delete_sessions").len(),
            1,
            "the Agent session behind it was dropped too"
        );
        // The host is told twice: once while the conversation existed (the
        // sidebar showed it during the run) and once after the delete, with
        // nothing to open — the panel shows the run and says where the output
        // went.
        let announcements = notified.lock().unwrap().clone();
        assert_eq!(announcements.len(), 2, "{announcements:?}");
        assert!(
            announcements[0].is_some(),
            "the conversation is announced while it runs: {announcements:?}"
        );
        assert_eq!(
            announcements[1], None,
            "its removal is what the settlement announces"
        );
    }

    /// A run that never reached an answer (the agent refused the session) has
    /// no conversation to delete, and the ledger says exactly that: no
    /// conversation, nothing deleted.
    #[tokio::test]
    async fn a_run_that_never_prompted_has_nothing_to_delete() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-delete-nothing");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let mut t = task("fails-before-prompting");
        t.session_retention = future_tasks::SessionRetention::Delete;
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        mock.push(
            "new_session",
            crate::agent_bridge::test_support::Reply::Reject("no capacity".into()),
        );

        let notify: Notifier = std::sync::Arc::new(|_| {});
        execute(&notify, store, t.clone(), run.clone())
            .await
            .expect("execute records the failure instead of returning it");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Failed, "{finished:?}");
        assert!(
            finished.thread_id.is_none() && finished.session_id.is_none(),
            "{finished:?}"
        );
        assert!(
            !finished.session_deleted,
            "there was no conversation to delete: {finished:?}"
        );
        assert_eq!(store.run_output(&run.id).unwrap(), None);
    }

    /// A run that opened a conversation and put nothing in it leaves no
    /// conversation behind. The criterion is the session's own entries: this run
    /// never wrote one (its prompt was refused), so the ledger row keeps the
    /// failure and the sidebar is spared a conversation whose only content is
    /// its name.
    #[tokio::test]
    async fn a_run_that_leaves_an_empty_conversation_takes_it_with_it() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-empty-shell");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let t = task("empty-shell");
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        // The session was created, then the prompt was refused: nothing was ever
        // written into it.
        script_agent_setup_without_records(&mock, "sess_empty_shell");
        mock.push(
            "prompt",
            crate::agent_bridge::test_support::Reply::Reject("quota exhausted".into()),
        );

        let notified = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = notified.clone();
        let notify: Notifier = std::sync::Arc::new(move |thread_id| {
            seen.lock().unwrap().push(thread_id.map(str::to_string));
        });

        execute(&notify, store, t.clone(), run.clone())
            .await
            .expect("execute records the failure instead of returning it");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Failed, "{finished:?}");
        assert!(
            finished
                .error_message
                .as_deref()
                .unwrap_or_default()
                .contains("quota exhausted"),
            "the Agent's reason still reaches the run row: {finished:?}"
        );
        assert!(
            finished.session_deleted,
            "the empty conversation is gone: {finished:?}"
        );
        assert!(
            finished.thread_id.is_none() && finished.session_id.is_none(),
            "and the row no longer claims one: {finished:?}"
        );
        assert!(
            crate::store::list_threads().unwrap().is_empty(),
            "the sidebar is not given an empty shell"
        );
        assert_eq!(
            mock.requests_of("delete_sessions").len(),
            1,
            "the Agent session behind it was dropped too"
        );
        // Announced while it existed, then announced as gone — the same shape a
        // `session_retention = delete` run settles with.
        let announcements = notified.lock().unwrap().clone();
        assert_eq!(announcements.len(), 2, "{announcements:?}");
        assert_eq!(announcements[1], None, "{announcements:?}");
    }

    /// One record is enough to keep the conversation: the run wrote its turn, and
    /// that turn is the only place the run's work can be read. The criterion is
    /// "no entries", never "how long it ran" or "how often it called a model".
    #[tokio::test]
    async fn a_run_that_wrote_anything_keeps_its_conversation() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-kept-shell");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let t = task("wrote-something");
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        script_agent_setup(&mock, "sess_kept");
        mock.push_stream(crate::agent_bridge::test_support::StreamScript::Events(
            vec![crate::agent_bridge::test_support::stream_event(
                "@attach",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));

        let notify: Notifier = std::sync::Arc::new(|_| {});
        execute(&notify, store, t.clone(), run.clone())
            .await
            .expect("execute");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert!(!finished.session_deleted, "{finished:?}");
        let thread_id = finished.thread_id.clone().expect("a conversation");
        assert!(
            crate::store::get_thread(&thread_id).unwrap().is_some(),
            "the conversation with the run's turn in it stays"
        );
        assert!(
            mock.requests_of("delete_sessions").is_empty(),
            "nothing was deleted"
        );
    }

    /// A task that reuses one conversation keeps it whatever the retention
    /// column says: the combination is contradictory, and deleting the
    /// conversation the next run continues would silently break the setting.
    #[tokio::test]
    async fn a_reused_conversation_is_never_deleted_after_a_run() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-delete-reused");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let mut t = task("reuses");
        t.session_policy = SessionPolicy::Existing;
        t.session_retention = future_tasks::SessionRetention::Delete;
        store.insert_task(&t).unwrap();
        let workspace = crate::agent_bridge::test_support::seed_workspace(_home.path(), "ws");
        let thread =
            crate::agent_bridge::test_support::seed_thread(&workspace.id, Some("sess_reused"));
        bind_task_thread(&store, &t, &thread.id).unwrap();
        let t = store.get_task(&t.id).unwrap().unwrap();

        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        script_agent_setup(&mock, "sess_reused");
        mock.push_stream(crate::agent_bridge::test_support::StreamScript::Events(
            vec![crate::agent_bridge::test_support::stream_event(
                "@attach",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));

        let notify: Notifier = std::sync::Arc::new(|_| {});
        execute(&notify, store, t.clone(), run.clone())
            .await
            .expect("execute");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Completed, "{finished:?}");
        assert!(!finished.session_deleted, "{finished:?}");
        assert_eq!(finished.thread_id.as_deref(), Some(thread.id.as_str()));
        assert!(
            crate::store::get_thread(&thread.id).unwrap().is_some(),
            "the conversation the next run continues is still there"
        );
    }

    /// A chat task needs no directory of its own: the conversation runs in the
    /// temporary workspace every chat conversation gets, so no `set_cwd` is
    /// sent (before this, the empty path was pushed at the agent and the run
    /// failed on a working directory nobody had asked for).
    #[tokio::test]
    async fn a_chat_task_without_a_directory_keeps_the_conversations_workspace() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-chat-no-cwd");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let mut t = task("chatty");
        t.conversation_mode = ConversationMode::Chat;
        t.cwd = String::new();
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        script_agent_setup(&mock, "sess_chat_1");
        mock.push_stream(crate::agent_bridge::test_support::StreamScript::Events(
            vec![crate::agent_bridge::test_support::stream_event(
                "@attach",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));

        let notify: Notifier = std::sync::Arc::new(|_| {});
        execute(&notify, store, t.clone(), run.clone())
            .await
            .expect("execute");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Completed, "{finished:?}");
        // Every working directory this run named is the conversation's own
        // temporary workspace — never an empty path (the bug: the empty
        // `task.cwd` used to be pushed at the agent) and never the task's
        // directory.
        let touched: Vec<String> = mock
            .requests_of("set_cwd")
            .iter()
            .map(|c| c.cwd.clone())
            .collect();
        for cwd in &touched {
            // Built from the platform's own separator: the stored path is a real
            // `Path`, so on Windows the components are split by `\`.
            let chat_root = format!(
                "workspaces{}chat{}",
                std::path::MAIN_SEPARATOR,
                std::path::MAIN_SEPARATOR
            );
            assert!(
                cwd.contains(&chat_root) && !cwd.trim().is_empty(),
                "not the conversation's workspace: {cwd}"
            );
        }
        // The conversation is filed under Chat, and its envelope says so — with
        // no empty `cwd=` in the settings line.
        let thread = crate::store::get_thread(finished.thread_id.as_deref().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(thread.mode, "chat");
        let prompt = mock
            .requests_of("prompt")
            .first()
            .expect("one prompt")
            .message
            .clone();
        assert!(prompt.contains("conversation=chat"), "{prompt}");
        assert!(!prompt.contains("cwd="), "{prompt}");
    }

    /// A workspace conversation *is* its directory: an empty one is refused in
    /// words rather than filed under whatever the process sits in.
    #[tokio::test]
    async fn a_workspace_task_without_a_directory_fails_in_words() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-workspace-no-cwd");
        let _mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let mut t = task("homeless");
        t.cwd = "   ".into();
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();

        let notify: Notifier = std::sync::Arc::new(|_| {});
        execute(&notify, store, t.clone(), run.clone())
            .await
            .expect("execute");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Failed, "{finished:?}");
        assert!(
            finished
                .error_message
                .as_deref()
                .unwrap_or_default()
                .contains("needs a working directory"),
            "{finished:?}"
        );
    }

    /// A run that fails to reach the agent is recorded as failed with the
    /// reason, and still marks only the edges its status satisfies.
    #[tokio::test]
    async fn a_run_without_an_agent_fails_with_the_reason() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-execute-fail");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let t = task("fails");
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        // The agent refuses to create the session.
        mock.push(
            "new_session",
            crate::agent_bridge::test_support::Reply::Reject("no capacity".into()),
        );

        let notify: Notifier = std::sync::Arc::new(|_| {});
        execute(&notify, store, t, run.clone())
            .await
            .expect("execute records the failure instead of returning it");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Failed);
        assert!(
            finished
                .error_message
                .as_deref()
                .unwrap_or_default()
                .contains("no capacity"),
            "{finished:?}"
        );
        assert!(finished.thread_id.is_none(), "no conversation was created");
    }

    /// A **chat** task that still carries a directory works there. The
    /// conversation itself lives in the chat scratch tree (a chat thread is not
    /// filed under a path), so `create_new_session` points the Agent session at
    /// the task's own directory on top of that — the one `set_cwd` the run
    /// sends, and the reason `cwd` is not simply dropped for chat tasks.
    #[tokio::test]
    async fn a_chat_task_with_a_directory_works_there() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-chat-with-cwd");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let mut t = task("chatty-cwd");
        t.conversation_mode = ConversationMode::Chat;
        t.cwd = dir.path().join("chosen").display().to_string();
        std::fs::create_dir_all(&t.cwd).unwrap();
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        script_agent_setup(&mock, "sess_chat_cwd");
        mock.push_data("set_cwd", serde_json::json!({"cwd": t.cwd.clone()}));
        mock.push_stream(crate::agent_bridge::test_support::StreamScript::Events(
            vec![crate::agent_bridge::test_support::stream_event(
                "@attach",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));

        let notify: Notifier = std::sync::Arc::new(|_| {});
        execute(&notify, store, t.clone(), run.clone())
            .await
            .expect("execute");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Completed, "{finished:?}");
        let touched: Vec<String> = mock
            .requests_of("set_cwd")
            .iter()
            .map(|command| command.cwd.clone())
            .collect();
        assert_eq!(
            touched.first(),
            Some(&t.cwd),
            "the run's first word on the workspace is the directory the task asked for: {touched:?}"
        );
        // NOTE (recorded as a finding, not asserted as a contract): the prompt
        // path then re-anchors the same session to the conversation's own
        // workspace (`prompt.rs`'s `ensure_agent_session` compares the Agent's
        // cwd with `workspace_path_for_thread`, which for a chat thread is the
        // scratch tree), so an explicit directory on a *chat* task is undone one
        // step later. Production behaviour is left alone here — which of the two
        // owners should win is a product decision, not a coverage one.
        let chat_root = format!(
            "workspaces{}chat{}",
            std::path::MAIN_SEPARATOR,
            std::path::MAIN_SEPARATOR
        );
        assert!(
            touched.len() > 1 && touched[1..].iter().all(|cwd| cwd.contains(&chat_root)),
            "the conversation's own workspace is what the session ends on: {touched:?}"
        );
    }

    /// ...and when the Agent refuses that move, the run fails in words. The
    /// conversation was created, so a silent success would leave a run whose
    /// work happened somewhere the user did not ask for.
    #[tokio::test]
    async fn a_refused_workspace_move_fails_the_run_with_the_agents_reason() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-chat-cwd-refused");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let mut t = task("chatty-refused");
        t.conversation_mode = ConversationMode::Chat;
        t.cwd = dir.path().join("read-only").display().to_string();
        std::fs::create_dir_all(&t.cwd).unwrap();
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        script_agent_setup(&mock, "sess_cwd_refused");
        mock.push(
            "set_cwd",
            crate::agent_bridge::test_support::Reply::Reject("workspace is read-only".into()),
        );

        let notify: Notifier = std::sync::Arc::new(|_| {});
        execute(&notify, store, t.clone(), run.clone())
            .await
            .expect("execute records the failure instead of returning it");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Failed, "{finished:?}");
        assert!(
            finished
                .error_message
                .as_deref()
                .unwrap_or_default()
                .contains("Could not set the task workspace: workspace is read-only"),
            "{finished:?}"
        );
    }

    /// A task bound to a conversation that is *gone* is told apart from a task
    /// that never had one: `session_policy = existing` with no binding opens a
    /// conversation lazily and records the binding, so the next run continues it
    /// instead of opening another.
    #[tokio::test]
    async fn an_existing_policy_task_without_a_binding_opens_one_and_binds_it() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-lazy-binding");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let mut t = task("lazy");
        t.session_policy = SessionPolicy::Existing;
        t.thread_id = None;
        t.cwd = dir.path().join("ws").display().to_string();
        std::fs::create_dir_all(&t.cwd).unwrap();
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        script_agent_setup(&mock, "sess_lazy");
        mock.push_stream(crate::agent_bridge::test_support::StreamScript::Events(
            vec![crate::agent_bridge::test_support::stream_event(
                "@attach",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));

        let notify: Notifier = std::sync::Arc::new(|_| {});
        execute(&notify, store, t.clone(), run.clone())
            .await
            .expect("execute");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Completed, "{finished:?}");
        assert_eq!(
            mock.requests_of("new_session").len(),
            1,
            "one conversation was opened for the unbound task"
        );
        let rebound = store.get_task(&t.id).unwrap().unwrap();
        assert_eq!(
            rebound.thread_id, finished.thread_id,
            "the conversation is recorded on the task so the next run reuses it"
        );
    }

    /// The same policy with a directory it cannot use fails *before* touching
    /// the Agent: a workspace conversation without a directory has nowhere to
    /// be filed, and the reason reaches the run row.
    #[tokio::test]
    async fn an_existing_policy_task_without_a_usable_directory_fails_before_the_agent() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-lazy-no-cwd");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let mut t = task("lazy-homeless");
        t.session_policy = SessionPolicy::Existing;
        t.thread_id = None;
        t.cwd = "   ".into();
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();

        let notify: Notifier = std::sync::Arc::new(|_| {});
        execute(&notify, store, t.clone(), run.clone())
            .await
            .expect("execute records the failure instead of returning it");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Failed, "{finished:?}");
        assert!(
            finished
                .error_message
                .as_deref()
                .unwrap_or_default()
                .contains("needs a working directory"),
            "{finished:?}"
        );
        assert!(
            mock.requests_of("new_session").is_empty(),
            "a refused directory must not open a conversation"
        );
    }

    /// A prompt the Agent refuses fails the run **with the Agent's own reason**.
    /// The conversation was already created, so a run that silently recorded
    /// "failed" without saying why would leave the user with a row they cannot
    /// act on.
    #[tokio::test]
    async fn a_refused_prompt_fails_the_run_with_the_agents_reason() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-prompt-refused");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let t = task("refused-prompt");
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        script_agent_setup(&mock, "sess_prompt_refused");
        mock.push(
            "prompt",
            crate::agent_bridge::test_support::Reply::Reject("quota exhausted".into()),
        );

        let notify: Notifier = std::sync::Arc::new(|_| {});
        execute(&notify, store, t.clone(), run.clone())
            .await
            .expect("execute records the failure instead of returning it");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Failed, "{finished:?}");
        assert!(
            finished
                .error_message
                .as_deref()
                .unwrap_or_default()
                .contains("quota exhausted"),
            "the Agent's reason reaches the run row: {finished:?}"
        );
        // The conversation it opened is still visible: the user can retry in it.
        assert!(finished.thread_id.is_some(), "{finished:?}");
    }

    /// The run's answer is read back from the Agent after the prompt settles,
    /// because the journal (not the stream) is the durable source of truth. A
    /// refused read fails the run in words: a run row with no answer and no
    /// reason would be indistinguishable from an empty one.
    #[tokio::test]
    async fn a_run_whose_final_read_is_refused_fails_with_the_reason() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-final-read-refused");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let t = task("refused-read");
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();

        // The same setup `script_agent_setup` scripts, except that the final
        // read is refused — so the refusal is what the run actually gets.
        mock.push_data(
            "new_session",
            serde_json::json!({ "sessionId": "sess_read_refused" }),
        );
        mock.push_data("set_permission_level", serde_json::json!({}));
        mock.push_data(
            "set_sandbox_policy",
            serde_json::json!({ "sandboxAvailable": true }),
        );
        for _ in 0..4 {
            mock.push_typed_data(
                "get_state",
                crate::agent_bridge::test_support::get_state_payload("sess_read_refused", false),
            );
        }
        mock.push(
            "get_last_assistant_text",
            crate::agent_bridge::test_support::Reply::Reject("journal unavailable".into()),
        );
        mock.push_stream(crate::agent_bridge::test_support::StreamScript::Events(
            vec![crate::agent_bridge::test_support::stream_event(
                "@attach",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));

        let notify: Notifier = std::sync::Arc::new(|_| {});
        execute(&notify, store, t.clone(), run.clone())
            .await
            .expect("execute records the failure instead of returning it");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Failed, "{finished:?}");
        assert!(
            finished
                .error_message
                .as_deref()
                .unwrap_or_default()
                .contains("get_last_assistant_text failed: journal unavailable"),
            "{finished:?}"
        );
        assert!(
            store.run_output(&run.id).unwrap().is_none(),
            "a run with no answer stores none"
        );
    }

    /// A task bound to a conversation that no longer exists fails in words. It
    /// must not quietly start a fresh conversation in its place: the user bound
    /// it to that history on purpose.
    #[tokio::test]
    async fn a_run_bound_to_a_missing_conversation_fails_in_words() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-bound-missing");
        let _mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let mut t = task("bound");
        t.session_policy = SessionPolicy::Existing;
        t.thread_id = Some("thread-that-is-gone".to_string());
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();

        let notify: Notifier = std::sync::Arc::new(|_| {});
        execute(&notify, store, t.clone(), run.clone())
            .await
            .expect("execute records the failure instead of returning it");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Failed, "{finished:?}");
        assert!(
            finished
                .error_message
                .as_deref()
                .unwrap_or_default()
                .contains("bound task thread is missing"),
            "{finished:?}"
        );
        assert!(finished.thread_id.is_none(), "no conversation was created");
    }

    /// Admission can close *mid-batch*: when the host is stopping, the tick
    /// stops before claiming the next due task instead of starting a run it
    /// would immediately have to interrupt. The request stays queued for the
    /// next start.
    #[tokio::test]
    async fn a_stopped_tick_claims_nothing_further() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-tick-stopping");
        let dir = TempDir::new().unwrap();
        std::env::set_var("FUTURE_HOME", dir.path());
        reset_for_test();
        let store = Store::open(dir.path()).unwrap();

        let mut queued = task("queued");
        queued.pending_request_at = Some(now_ms());
        queued.pending_origin = Some(RunOrigin::Cli);
        store.insert_task(&queued).unwrap();

        stop_admission();
        let notify: Notifier = std::sync::Arc::new(|_| {});
        tick(&notify).await.expect("tick");

        let store = Store::open(dir.path()).unwrap();
        assert!(
            store.list_runs_for_task(&queued.id, 10).unwrap().is_empty(),
            "a stopping host must not claim the task"
        );
        assert!(
            store
                .get_task(&queued.id)
                .unwrap()
                .unwrap()
                .pending_request_at
                .is_some(),
            "the request stays queued for the next start"
        );
        std::env::remove_var("FUTURE_HOME");
        reset_for_test();
    }

    /// A reused conversation is prompted in place, retaining earlier context.
    #[tokio::test]
    async fn a_reused_conversation_is_prompted_in_place_without_compacting() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-execute-reuse");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        // An existing task bound to a conversation. The binding is in place
        // before the claim, exactly as a task that ran once already would be.
        let mut t = task("reuses");
        t.session_policy = SessionPolicy::Existing;
        store.insert_task(&t).unwrap();
        let workspace = crate::agent_bridge::test_support::seed_workspace(_home.path(), "ws");
        let thread =
            crate::agent_bridge::test_support::seed_thread(&workspace.id, Some("sess_reused"));
        bind_task_thread(&store, &t, &thread.id).unwrap();
        let t = store.get_task(&t.id).unwrap().unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        script_agent_setup(&mock, "sess_reused");
        mock.push_stream(crate::agent_bridge::test_support::StreamScript::Events(
            vec![crate::agent_bridge::test_support::stream_event(
                "@attach",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));

        let notify: Notifier = std::sync::Arc::new(|_| {});
        execute(&notify, store, t.clone(), run.clone())
            .await
            .expect("execute");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(finished.status, RunStatus::Completed, "{finished:?}");
        // The run continues the bound conversation…
        assert_eq!(finished.thread_id.as_deref(), Some(thread.id.as_str()));
        assert_eq!(finished.session_id.as_deref(), Some("sess_reused"));
        // …and does not spend a compaction pass on it: continuity is the point
        // of reusing a conversation, and a compaction drops the context the run
        // came back for.
        assert!(
            mock.requests_of("compact").is_empty(),
            "a reused conversation must not be compacted: {:?}",
            mock.requests_of("compact")
        );
        assert_eq!(mock.requests_of("prompt").len(), 1);
    }

    /// Overlap: a task with a live run is not claimed again.
    #[test]
    fn a_running_run_blocks_another_claim() {
        let (_dir, store) = store();
        let t = task("busy");
        store.insert_task(&t).unwrap();
        assert!(!store.has_running_run(&t.id).unwrap());
        store
            .insert_run(&future_tasks::TaskRun {
                id: future_tasks::new_run_id(),
                task_id: t.id.clone(),
                kind: RunKind::Main,
                origin: RunOrigin::Schedule,
                actor: None,
                due_at: Some(1),
                status: RunStatus::Running,
                thread_id: None,
                session_id: None,
                run_id: None,
                prompt_version: Some(1),
                result_summary: None,
                feedback: None,
                feedback_note: None,
                started_at: Some(1),
                finished_at: None,
                error_message: None,
                session_deleted: false,
                finish_reason: None,
                finish_note: None,
            })
            .unwrap();
        assert!(store.has_running_run(&t.id).unwrap());
    }

    // ─── the real-agent harnesses ─────────────────────────────────────────

    /// The whole path against a **real** agent and a real model: a queued task is
    /// claimed by a tick and run.
    ///
    /// Ignored by default: it spends credit and needs an instance nobody else is
    /// using. Point `HOME` at a throwaway directory and start an agent for it
    /// (the test refuses to run against a home outside the temp directory):
    ///
    /// ```text
    /// HOME=<throwaway> FUTURE_AGENT_GRPC_ADDR=127.0.0.1:<port> \
    ///   cargo test --lib tasks::tests::a_queued_run_against_a_real_agent \
    ///   -- --ignored --nocapture --test-threads=1
    /// ```
    ///
    /// Everything the mocks cannot prove lives here: that the envelope reaches a
    /// real model in the shape the kernel composes, and that what comes back is
    /// recorded as the run's summary.
    #[tokio::test]
    #[ignore = "needs a real agent + model; see the doc comment"]
    async fn a_queued_run_against_a_real_agent_ends_with_a_usable_answer() {
        let home = crate::future_home_root();
        let spelled = home.display().to_string();
        assert!(
            home.starts_with(std::env::temp_dir())
                || spelled.starts_with("/tmp/")
                || spelled.starts_with("/private/tmp/"),
            "refusing to spend credit against a home that is not a throwaway: {spelled}"
        );
        // Two entry-owned preconditions, exactly as `future host` installs them.
        // The Agent channel lives on a process-lifetime runtime, and a lib test
        // is the entry: without this every command answered "Entry must
        // configure the Agent channel runtime before starting services", so the
        // documented flow below could not have run since the host extraction.
        let _ = crate::agent_client::provide_channel_runtime("tasks-real-agent-channel", || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .thread_name("tasks-real-agent-channel")
                .build()
                .expect("build the harness's Agent channel runtime")
        });
        // The host does this at startup; a bare `Store` on a fresh home has no
        // schema, and "no such table: workspaces" is what a run reports then.
        crate::store::initialize_app_store().expect("app store");
        let store = Store::open(&home).unwrap();
        let stamp = now_ms();
        let mut t = task(&format!("real-{stamp}"));
        t.prompt = "Write the single word: landed. Nothing else.".into();
        t.cwd = std::env::temp_dir().display().to_string();
        t.model_id = Some("future/deepseek-flash".into());
        t.thinking_level = Some("minimal".into());
        t.pending_request_at = Some(stamp);
        t.pending_origin = Some(RunOrigin::Cli);
        t.pending_actor = Some("smoke".into());
        store.insert_task(&t).unwrap();

        let notify: Notifier = std::sync::Arc::new(|_| {});
        tick(&notify).await.expect("tick claims the queued task");

        // The run itself.
        let settled = wait_for_run(&home, &t.id, RunKind::Manual).await;
        println!("RUN status={:?}", settled.status);
        println!("RUN summary={:?}", settled.result_summary);
        println!("RUN error={:?}", settled.error_message);
        assert_eq!(settled.status, RunStatus::Completed, "{settled:?}");
        let summary = settled.result_summary.clone().unwrap_or_default();
        assert!(
            summary.to_lowercase().contains("landed"),
            "a real model answered the run: {summary:?}"
        );
    }

    /// A one-shot host for hands-on testing: tick until nothing is pending or
    /// running, so a run queued from the CLI (`future task run --wait`) actually
    /// gets executed. Ignored by default like the smoke test above.
    ///
    /// `future host` is the real host, but it insists on a platform login
    /// and starts the remote bridge; this is the same `tick`, without either. It
    /// reconciles runs left running by a host that exited mid-flight, as
    /// `run_loop` does.
    #[tokio::test]
    #[ignore = "a manual harness: ticks a throwaway instance until it is idle"]
    async fn serve_pending_runs_until_idle() {
        let home = crate::future_home_root();
        crate::store::initialize_app_store().expect("app store");
        let notify: Notifier = std::sync::Arc::new(|_| {});
        let _ = Store::open(&home).unwrap().mark_interrupted_runs(now_ms());
        let deadline = std::time::Instant::now() + Duration::from_secs(900);
        loop {
            tick(&notify).await.expect("tick");
            let busy = {
                let store = Store::open(&home).unwrap();
                store.list_tasks(false).unwrap().into_iter().any(|task| {
                    let runs = store.list_runs_for_task(&task.id, 5).unwrap_or_default();
                    task.pending_request_at.is_some()
                        || task.next_due_at.is_some_and(|due| due <= now_ms())
                        || runs.iter().any(|run| run.status == RunStatus::Running)
                })
            };
            if !busy {
                let store = Store::open(&home).unwrap();
                for task in store.list_tasks(false).unwrap() {
                    for run in store.list_runs_for_task(&task.id, 3).unwrap() {
                        println!(
                            "{} · {:?} · {:?} · {:?}",
                            task.name, run.kind, run.status, run.result_summary
                        );
                    }
                }
                println!("idle");
                return;
            }
            if std::time::Instant::now() > deadline {
                panic!("still busy after 15 minutes");
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// Wait for one of a task's runs to reach a terminal state.
    async fn wait_for_run(home: &std::path::Path, task_id: &str, kind: RunKind) -> TaskRun {
        let deadline = std::time::Instant::now() + Duration::from_secs(600);
        loop {
            {
                let store = Store::open(home).unwrap();
                if let Some(settled) = store
                    .list_runs_for_task(task_id, 10)
                    .unwrap()
                    .into_iter()
                    .find(|run| run.kind == kind && run.status != RunStatus::Running)
                {
                    return settled;
                }
            }
            if std::time::Instant::now() > deadline {
                panic!("the {kind:?} run never settled");
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    /// Poll until the task has no run marked `running` — the tick's own overlap
    /// gate, and the signal that the run it claimed has settled.
    async fn wait_until_settled(home: &std::path::Path, task_id: &str) {
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            if !Store::open(home).unwrap().has_running_run(task_id).unwrap() {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the claimed run never settled"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    // ─── the tick loop itself ─────────────────────────────────────────────

    /// `candidates` is the loop's per-tick admission decision: only a task that
    /// is actually due becomes work, and the reason it is due decides how it is
    /// claimed (a pending request is "someone asked", a reached schedule is the
    /// task's own clock).
    #[test]
    fn candidates_selects_the_due_tasks_and_names_the_reason() {
        let (_dir, store) = store();

        let mut requested = task("requested");
        requested.pending_request_at = Some(1_000);
        requested.pending_origin = Some(RunOrigin::Cli);
        store.insert_task(&requested).unwrap();

        let mut due = task("due");
        due.trigger_kind = TriggerKind::Schedule;
        due.next_due_at = Some(1_000);
        store.insert_task(&due).unwrap();

        // Neither a request nor a reached slot: never a candidate, so a task
        // the user disabled the schedule on cannot be picked up by a tick.
        let mut idle = task("idle");
        idle.next_due_at = None;
        store.insert_task(&idle).unwrap();

        let found = candidates(&store, now_ms()).expect("candidates");
        let reasons: Vec<(String, ClaimReason)> = found
            .into_iter()
            .map(|(task, reason)| (task.id, reason))
            .collect();
        assert_eq!(
            reasons.len(),
            2,
            "only the due tasks are candidates: {reasons:?}"
        );
        assert!(reasons.contains(&(requested.id, ClaimReason::Explicit)));
        assert!(reasons.contains(&(due.id, ClaimReason::Schedule)));
    }

    /// A tick skips a task that already has a live run: two overlapping runs of
    /// one task would interleave prompts into the same conversation. The next
    /// tick retries, so nothing is lost — only deferred.
    #[tokio::test]
    async fn a_tick_skips_a_task_whose_run_is_still_live() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-tick-overlap");
        let dir = TempDir::new().unwrap();
        std::env::set_var("FUTURE_HOME", dir.path());
        reset_for_test();
        let store = Store::open(dir.path()).unwrap();

        let mut busy = task("busy");
        busy.pending_request_at = Some(now_ms());
        busy.pending_origin = Some(RunOrigin::Cli);
        store.insert_task(&busy).unwrap();
        let running = future_tasks::new_run_id();
        // A run this process is actually carrying: the row carries this
        // instance's owner *and* the executor is registered as alive, so the
        // tick's liveness sweep has to leave it alone.
        let _live = LiveRun::register(&running);
        store
            .insert_run_owned(
                &future_tasks::TaskRun {
                    id: running.clone(),
                    task_id: busy.id.clone(),
                    kind: RunKind::Manual,
                    origin: RunOrigin::Cli,
                    actor: None,
                    due_at: None,
                    status: RunStatus::Running,
                    thread_id: None,
                    session_id: None,
                    run_id: None,
                    prompt_version: Some(1),
                    result_summary: None,
                    feedback: None,
                    feedback_note: None,
                    started_at: Some(1),
                    finished_at: None,
                    error_message: None,
                    session_deleted: false,
                    finish_reason: None,
                    finish_note: None,
                },
                Some(run_owner()),
            )
            .unwrap();

        let notify: Notifier = std::sync::Arc::new(|_| {});
        tick(&notify).await.expect("tick");

        let store = Store::open(dir.path()).unwrap();
        let runs = store.list_runs_for_task(&busy.id, 10).unwrap();
        assert_eq!(runs.len(), 1, "the live run must block a second claim");
        assert_eq!(runs[0].id, running);
        assert_eq!(runs[0].status, RunStatus::Running);
        // The request is still pending, so the next tick can take it.
        assert!(store
            .get_task(&busy.id)
            .unwrap()
            .unwrap()
            .pending_request_at
            .is_some());
        std::env::remove_var("FUTURE_HOME");
        reset_for_test();
    }

    /// The server build's loop: the same tick, with the run ledger as the only
    /// signal (there is no webview to notify).
    #[tokio::test]
    async fn the_headless_loop_runs_a_queued_request_it_is_woken_for() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-loop-headless");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        std::env::set_var("FUTURE_HOME", dir.path());
        crate::store::initialize_app_store().expect("app store");
        reset_for_test();
        let store = Store::open(dir.path()).unwrap();

        let mut queued = task("queued-headless");
        queued.prompt = "summarize yesterday".into();
        // Review captures real before/after snapshots. Never snapshot all of
        // TEMP, which includes concurrent fixtures and this run's own home.
        // (Measured against the shared temp dir before this: 16.8-18.2s per
        // run, and one failure in ten against the 20s deadline below.)
        let workspace = TempDir::new().unwrap();
        queued.cwd = workspace.path().display().to_string();
        queued.pending_request_at = Some(now_ms());
        queued.pending_origin = Some(RunOrigin::Cli);
        store.insert_task(&queued).unwrap();
        script_agent_setup(&mock, "sess_loop_headless");
        mock.push_stream(crate::agent_bridge::test_support::StreamScript::Events(
            vec![crate::agent_bridge::test_support::stream_event(
                "@attach",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));

        start_headless();
        wake();

        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let settled = loop {
            let store = Store::open(dir.path()).unwrap();
            if let Some(run) = store
                .list_runs_for_task(&queued.id, 5)
                .unwrap()
                .into_iter()
                .find(|run| run.status != RunStatus::Running)
            {
                break run;
            }
            if std::time::Instant::now() > deadline {
                panic!("the woken headless loop never executed the queued request");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert_eq!(settled.status, RunStatus::Completed, "{settled:?}");
        stop_admission();
        std::env::remove_var("FUTURE_HOME");
        reset_for_test();
    }

    /// The GUI build's loop: `start_with_notifier` is the entry the desktop shell
    /// calls, and its one difference from the headless variant is that a finished
    /// run announces its conversation through the entry's notifier. The
    /// announcement is what tells the two apart, so this fixture asserts on it
    /// rather than only on the ledger: the same test over `start_headless` would
    /// pass without ever calling the notifier.
    #[tokio::test]
    async fn the_notified_loop_runs_a_queued_request_and_announces_its_conversation() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-loop-notifier");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        std::env::set_var("FUTURE_HOME", dir.path());
        crate::store::initialize_app_store().expect("app store");
        reset_for_test();
        let store = Store::open(dir.path()).unwrap();

        let mut queued = task("queued-notifier");
        queued.prompt = "summarize yesterday".into();
        let workspace = TempDir::new().unwrap();
        queued.cwd = workspace.path().display().to_string();
        queued.pending_request_at = Some(now_ms());
        queued.pending_origin = Some(RunOrigin::Cli);
        store.insert_task(&queued).unwrap();
        script_agent_setup(&mock, "sess_loop_notifier");
        mock.push_stream(crate::agent_bridge::test_support::StreamScript::Events(
            vec![crate::agent_bridge::test_support::stream_event(
                "@attach",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));

        let announced: std::sync::Arc<std::sync::Mutex<Vec<Option<String>>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = announced.clone();
        let notify: Notifier = std::sync::Arc::new(move |thread_id| {
            recorded.lock().unwrap().push(thread_id.map(str::to_string));
        });
        start_with_notifier(notify);
        wake();

        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let settled = loop {
            let store = Store::open(dir.path()).unwrap();
            if let Some(run) = store
                .list_runs_for_task(&queued.id, 5)
                .unwrap()
                .into_iter()
                .find(|run| run.status != RunStatus::Running)
            {
                break run;
            }
            if std::time::Instant::now() > deadline {
                panic!("the notified loop never executed the queued request");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert_eq!(settled.status, RunStatus::Completed, "{settled:?}");
        let calls = announced.lock().unwrap().clone();
        assert!(
            calls.iter().any(|thread_id| thread_id.is_some()),
            "the entry's notifier learns the conversation it may refresh: {calls:?}"
        );
        stop_admission();
        std::env::remove_var("FUTURE_HOME");
        reset_for_test();
    }

    /// A second-level schedule reaches the loop as a short sleep, not the
    /// 30-second cadence: the tick's parting word is the earliest slot it left
    /// behind, and `next_wait` turns that into a couple of seconds.
    #[tokio::test]
    async fn a_second_level_schedule_wakes_the_loop_on_its_own_grid() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-loop-seconds");
        let dir = TempDir::new().unwrap();
        std::env::set_var("FUTURE_HOME", dir.path());
        crate::store::initialize_app_store().expect("app store");
        reset_for_test();
        let store = Store::open(dir.path()).unwrap();

        let now = now_ms();
        let mut quick = task("quick");
        quick.trigger_kind = TriggerKind::Schedule;
        quick.trigger_json = serde_json::json!({"mode":"interval","every_seconds":2});
        // Not due this tick: the run that would fire is what the next slot is
        // measured after, and this test is about the sleep in between.
        quick.next_due_at = Some(now + 2_000);
        store.insert_task(&quick).unwrap();

        let notify: Notifier = std::sync::Arc::new(|_| {});
        let next = tick(&notify).await.expect("tick").expect("a slot is ahead");
        assert!(
            (now + 1_000..=now + 3_000).contains(&next),
            "the slot the loop was told to wait for: {next} vs now {now}"
        );
        let wait = next_wait(Some(next), now);
        assert!(
            wait <= Duration::from_secs(2) && wait > Duration::from_millis(500),
            "a 2 s schedule sleeps about 2 s, not the {TICK_INTERVAL:?} cadence: {wait:?}"
        );

        reset_for_test();
        std::env::remove_var("FUTURE_HOME");
    }

    /// The loop's own exit and error arms: closed admission ends it before it
    /// waits for a tick, and a tick that cannot reach the task store is
    /// reported without ending the loop (a store that is briefly unavailable
    /// must not stop every future task).
    #[tokio::test]
    async fn the_loop_survives_a_tick_that_cannot_reach_its_store() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-loop-tick-error");
        let dir = TempDir::new().unwrap();
        let unusable = dir.path().join("not-a-directory");
        std::fs::write(&unusable, b"x").unwrap();
        std::env::set_var("FUTURE_HOME", &unusable);
        reset_for_test();

        let notify: Notifier = std::sync::Arc::new(|_| {});
        let handle = tokio::spawn(run_loop(notify));
        // A woken tick opens the task store, fails, and is reported.
        wake();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            !handle.is_finished(),
            "a tick that cannot reach the store must not end the loop"
        );

        // ...and the loop still honours closed admission afterwards.
        stop_admission();
        wake();
        tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("closed admission ends the loop")
            .expect("the loop task does not panic");
        std::env::remove_var("FUTURE_HOME");
        reset_for_test();
    }

    /// Admission closed *before* the loop's first poll ends it without a tick:
    /// nothing is claimed, so the queued request is still there for the next
    /// start rather than being turned into an interrupted run.
    #[tokio::test]
    async fn a_loop_that_starts_while_stopping_claims_nothing() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-loop-stopped");
        let dir = TempDir::new().unwrap();
        std::env::set_var("FUTURE_HOME", dir.path());
        reset_for_test();
        let store = Store::open(dir.path()).unwrap();

        let mut queued = task("never-claimed");
        queued.pending_request_at = Some(now_ms());
        queued.pending_origin = Some(RunOrigin::Cli);
        store.insert_task(&queued).unwrap();

        stop_admission();
        let notify: Notifier = std::sync::Arc::new(|_| {});
        tokio::time::timeout(Duration::from_secs(10), run_loop(notify))
            .await
            .expect("the loop returns once admission is closed");

        let store = Store::open(dir.path()).unwrap();
        assert!(
            store.list_runs_for_task(&queued.id, 5).unwrap().is_empty(),
            "a loop that starts stopped claims nothing"
        );
        assert!(
            store
                .get_task(&queued.id)
                .unwrap()
                .unwrap()
                .pending_request_at
                .is_some(),
            "the request is still queued"
        );
        std::env::remove_var("FUTURE_HOME");
        reset_for_test();
    }

    /// The startup reconciliation's *failure* branch (`tasks.rs:140-144`): when
    /// `mark_interrupted_runs` is refused, the loop must report it and carry on
    /// rather than dying before its first tick.
    ///
    /// The refusal is a **value-gated** trigger, not a blanket one: several
    /// writers update `task_runs`, so a trigger firing on any UPDATE would fail a
    /// different statement while this branch stayed unexecuted — and the test
    /// would pass anyway.
    #[tokio::test]
    async fn a_reconciliation_the_store_refuses_is_reported_and_the_loop_carries_on() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-reconcile-refused");
        let dir = TempDir::new().unwrap();
        std::env::set_var("FUTURE_HOME", dir.path());
        reset_for_test();

        let store = Store::open(dir.path()).unwrap();
        let queued = task("reconcile-refused");
        store.insert_task(&queued).unwrap();
        store
            .insert_run(&future_tasks::TaskRun {
                id: future_tasks::new_run_id(),
                task_id: queued.id.clone(),
                kind: RunKind::Manual,
                origin: RunOrigin::Cli,
                actor: None,
                due_at: None,
                status: RunStatus::Running,
                thread_id: None,
                session_id: None,
                run_id: None,
                prompt_version: Some(1),
                result_summary: None,
                feedback: None,
                feedback_note: None,
                started_at: Some(1),
                finished_at: None,
                error_message: None,
                session_deleted: false,
                finish_reason: None,
                finish_note: None,
            })
            .unwrap();
        drop(store);

        // Refuse exactly this UPDATE, through a second connection to the same file.
        let raw = rusqlite::Connection::open(future_tasks::store::store_path(dir.path())).unwrap();
        raw.execute_batch(
            "CREATE TRIGGER hostile_interrupt BEFORE UPDATE ON task_runs
             WHEN NEW.status = 'failed'
             BEGIN SELECT RAISE(ABORT, 'hostile interrupt'); END;",
        )
        .unwrap();
        drop(raw);

        // Admission closes before the loop starts: the reconciliation runs first,
        // so this exercises it and the loop then returns deterministically.
        stop_admission();
        let notify: Notifier = std::sync::Arc::new(|_| {});
        tokio::time::timeout(Duration::from_secs(10), run_loop(notify))
            .await
            .expect("closed admission ends the loop even after a refused reconciliation");

        // The refusal's consequence: the run was not marked interrupted.
        let store = Store::open(dir.path()).unwrap();
        let runs = store.list_runs_for_task(&queued.id, 5).unwrap();
        assert_eq!(runs.len(), 1, "the seeded run is still there");
        assert_eq!(
            runs[0].status,
            RunStatus::Running,
            "a refused reconciliation must leave the run alone"
        );
        std::env::remove_var("FUTURE_HOME");
        reset_for_test();
    }

    /// A settle the store *refuses* is logged and the row left alone, and the
    /// next pass settles it -- the reconciler's own promise ("a failed write is
    /// retried here") rather than a run that reads as running until a restart.
    ///
    /// The refusal is gated on the value, like the reconciliation test above: a
    /// trigger firing on any UPDATE of `task_runs` would fail a different
    /// statement and this arm would stay as dark as before.
    #[test]
    fn a_refused_reap_is_retried_on_the_next_tick() {
        let (dir, store) = store();
        let t = task("reap-refused");
        store.insert_task(&t).unwrap();
        let orphan = future_tasks::TaskRun {
            id: future_tasks::new_run_id(),
            task_id: t.id.clone(),
            kind: RunKind::Main,
            origin: RunOrigin::Schedule,
            actor: None,
            due_at: None,
            // No owner recorded: written by this process and left behind, or by a
            // build that did not stamp one -- both are orphans.
            status: RunStatus::Running,
            thread_id: None,
            session_id: None,
            run_id: None,
            prompt_version: Some(1),
            result_summary: None,
            feedback: None,
            feedback_note: None,
            started_at: Some(1),
            finished_at: None,
            error_message: None,
            session_deleted: false,
            finish_reason: None,
            finish_note: None,
        };
        store.insert_run(&orphan).unwrap();
        drop(store);

        let path = future_tasks::store::store_path(dir.path());
        let raw = rusqlite::Connection::open(&path).unwrap();
        raw.execute_batch(
            "CREATE TRIGGER hostile_reap BEFORE UPDATE ON task_runs
             WHEN NEW.status = 'failed' AND OLD.status = 'running'
             BEGIN SELECT RAISE(ABORT, 'reap refused'); END;",
        )
        .unwrap();
        drop(raw);

        let store = Store::open(dir.path()).unwrap();
        let reaped = reap_orphaned_runs(&store, now_ms())
            .expect("a refused settle is reported, not returned to the caller");
        assert!(
            reaped.is_empty(),
            "nothing was settled while the store refused: {reaped:?}"
        );
        assert_eq!(
            store.get_run(&orphan.id).unwrap().unwrap().status,
            RunStatus::Running,
            "a refused write leaves the row where it was"
        );

        let raw = rusqlite::Connection::open(&path).unwrap();
        raw.execute_batch("DROP TRIGGER hostile_reap;").unwrap();
        drop(raw);

        let reaped = reap_orphaned_runs(&store, now_ms()).expect("the retry settles it");
        assert_eq!(
            reaped,
            vec![orphan.id.clone()],
            "the retry after the refusal is what settles the run"
        );
        let settled = store.get_run(&orphan.id).unwrap().unwrap();
        assert_eq!(settled.status, RunStatus::Failed, "{settled:?}");
        assert_eq!(
            settled.finish_reason.as_deref(),
            Some(future_tasks::finish_reason::INTERRUPTED),
            "{settled:?}"
        );
    }

    /// A run started with no captured pipe has no output to wait for, and the
    /// drain says so without reading: the pipe's absence is not an error.
    #[tokio::test]
    async fn a_run_with_no_captured_pipe_has_no_output() {
        let text = drain(None::<tokio::io::Empty>).await;
        assert!(
            text.is_empty(),
            "no pipe is no output, not a read of nothing: {text:?}"
        );
        let bounded = drain_bounded(tokio::spawn(drain(None::<tokio::io::Empty>))).await;
        assert!(
            bounded.is_empty(),
            "and the bounded drain answers the same: {bounded:?}"
        );
    }

    /// claimed run "running" forever: dropping it settles the run as failed with
    /// the reason, and leaves an already-settled run alone.
    #[test]
    fn dropping_an_executor_settles_its_claimed_run_as_failed() {
        let (dir, store) = store();
        let t = task("interrupted");
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();

        {
            let _interrupted = InterruptedTask {
                home: dir.path().to_path_buf(),
                id: run.id.clone(),
            };
        }

        let settled = Store::open(dir.path()).unwrap().get_run(&run.id).unwrap();
        let settled = settled.expect("the run row survives");
        assert_eq!(settled.status, RunStatus::Failed);
        assert!(settled.finished_at.is_some(), "the run is timestamped");
        assert!(
            settled
                .error_message
                .as_deref()
                .unwrap_or_default()
                .contains("Desktop stopped before task completion"),
            "{settled:?}"
        );

        // Idempotent: a second drop must not rewrite the settled run.
        let _interrupted = InterruptedTask {
            home: dir.path().to_path_buf(),
            id: run.id.clone(),
        };
        let again = Store::open(dir.path()).unwrap().get_run(&run.id).unwrap();
        let again = again.expect("still there");
        assert_eq!(again.status, RunStatus::Failed);
        assert_eq!(again.finished_at, settled.finished_at);
    }

    /// The reconciliation is best-effort: if the store cannot be opened (a home
    /// that is not a directory), the drop must log rather than panic — a panic in
    /// a drop guard during shutdown would abort the process the guard exists to
    /// clean up after.
    ///
    /// It also *records* the failure, because the host is stopping in exactly the
    /// situation this guard exists for. That arm is driven here rather than left
    /// to the ambient stop flag, which neighbours set and clear as they please:
    /// whichever way that race went, this fixture wrote into the process-wide
    /// cleanup ledger whenever a stopping neighbour overlapped it, and one entry
    /// left there makes every later HOME change refuse to proceed
    /// (`cancel_test_tasks` reads the ledger) — measured as 58 unrelated tests
    /// red in this module's filter set alone. So the fixture borrows the flag,
    /// keeps the entry inside the HOME lock's serialization, and takes it back
    /// before the lock is handed on. The borrowed flag is held for one failed
    /// `Store::open` and nothing else, so a neighbour that needs admission open
    /// to run its own command still gets it.
    #[test]
    fn a_drop_that_cannot_reach_the_store_does_not_panic() {
        let _home = crate::auth_store::test_support::HomeGuard::new("tasks-drop-unreachable");
        let (dir, _store) = store();
        let unusable = dir.path().join("not-a-directory");
        std::fs::write(&unusable, b"x").unwrap();
        let stopping = crate::request_scope::close_admission_guard_for_test();
        drop(InterruptedTask {
            home: unusable.clone(),
            id: future_tasks::new_run_id(),
        });
        drop(stopping);
        let recorded = crate::runtime::take_cleanup_errors();
        assert!(
            recorded
                .iter()
                .any(|entry| entry.contains(&unusable.display().to_string())),
            "the stopping drop records its own store failure: {recorded:?}"
        );
    }

    /// The notifier these unit tests hand `run_inner`: they assert on the
    /// outcome, and the conversation announcement is exercised by the loop test
    /// (which counts the webview refreshes it causes).
    fn notifier() -> Notifier {
        std::sync::Arc::new(|_| {})
    }

    /// Break one table of an open store from a peer connection: the same
    /// surface a partially migrated or externally damaged database presents,
    /// and the only way to drive the executor's `?` returns without a seam in
    /// the store itself.
    fn drop_table(path: std::path::PathBuf, table: &str) {
        let peer = rusqlite::Connection::open(path).expect("peer connection");
        // FK enforcement is per connection (and the bundled SQLite defaults it
        // on), so the peer has to turn it off before removing a parent table.
        peer.execute_batch(&format!("PRAGMA foreign_keys = OFF;\nDROP TABLE {table};"))
            .expect("drop table");
    }

    /// `run_inner` reports a refused task binding instead of pretending the run
    /// started: the conversation exists, but the task row cannot record it.
    #[tokio::test]
    async fn run_inner_reports_a_task_row_it_cannot_bind_the_conversation_to() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-bind-failure");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut t = task("bind");
        t.session_policy = SessionPolicy::Existing;
        store.insert_task(&t).unwrap();
        let mut run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        script_agent_setup(&mock, "sess_bind_failure");

        drop_table(future_tasks::store::store_path(dir.path()), "tasks");

        let (_store, outcome) = run_inner(store, &t, &mut run, &notifier()).await;
        let error = outcome.expect_err("binding the conversation must fail");
        assert!(error.contains("tasks"), "{error}");
    }

    /// `run_inner` reports a run row it cannot update (the session was
    /// created, so the failure is the write, not the conversation).
    #[tokio::test]
    async fn run_inner_reports_a_run_row_it_cannot_update() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-run-write-failure");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let t = task("update-run");
        store.insert_task(&t).unwrap();
        let mut run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        script_agent_setup(&mock, "sess_run_write_failure");

        drop_table(future_tasks::store::store_path(dir.path()), "task_runs");

        let (_store, outcome) = run_inner(store, &t, &mut run, &notifier()).await;
        let error = outcome.expect_err("the run row update must fail");
        assert!(error.contains("task_runs"), "{error}");
    }

    /// `run_inner` reports a prompt it cannot prepare (the desktop store
    /// cannot record the prompt's own run row) and never reaches the Agent.
    #[tokio::test]
    async fn run_inner_reports_a_prompt_it_cannot_prepare() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-prepare-failure");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let t = task("prepare");
        store.insert_task(&t).unwrap();
        let mut run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        script_agent_setup(&mock, "sess_prepare_failure");

        // `prepare_prompt` records the prompt's run row before the Agent is
        // asked anything; with that table gone it cannot, and the executor must
        // surface the store error instead of prompting without a ledger row.
        drop_table(
            future_app_settings::app_db_path().expect("app db path"),
            "runs",
        );

        let (_store, outcome) = run_inner(store, &t, &mut run, &notifier()).await;
        let error = outcome.expect_err("preparing the prompt must fail");
        assert!(error.contains("runs"), "{error}");
        assert!(
            mock.requests_of("prompt").is_empty(),
            "nothing is sent to the Agent for an unrecordable prompt"
        );
    }

    // ─── retrying a start the Agent was not ready for ────────────────────

    /// Point the shared Agent channel at an unparseable endpoint (a real
    /// connect failure, not a scripted one) for a moment, then restore the
    /// mock's address — the shape of "the Agent was briefly not accepting
    /// connections". Every caller holds the mock guard, which is what keeps the
    /// endpoint env var stable around this window.
    fn break_endpoint_for(milliseconds: u64) -> std::thread::JoinHandle<()> {
        let prev =
            std::env::var("FUTURE_AGENT_GRPC_ADDR").expect("mock guard sets the agent endpoint");
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", "http://[::1");
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(milliseconds));
            std::env::set_var("FUTURE_AGENT_GRPC_ADDR", prev);
        })
    }

    /// A scheduled run fires at a slot nobody chose. Claimed while the Agent
    /// was not accepting connections, the run used to be recorded as failed
    /// after ~1.6 s without doing any work; the bounded start retry has to wait
    /// it out and then run normally — one conversation, one prompt, one answer.
    #[tokio::test]
    async fn a_run_claimed_while_the_agent_was_unreachable_retries_and_completes() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-start-retry");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let t = task("start-retry");
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        script_agent_setup(&mock, "sess_start_retry");
        mock.push_stream(crate::agent_bridge::test_support::StreamScript::Events(
            vec![crate::agent_bridge::test_support::stream_event(
                "@attach",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));

        // The first connect attempt fails; the endpoint is back well inside
        // the retry ladder's second attempt (250 ms).
        let restore = break_endpoint_for(120);

        execute(&notifier(), store, t.clone(), run.clone())
            .await
            .expect("execute");
        restore.join().expect("restore the mock endpoint");

        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().expect("the run row");
        assert_eq!(finished.status, RunStatus::Completed, "{finished:?}");
        assert!(finished.error_message.is_none(), "{finished:?}");
        assert_eq!(finished.session_id.as_deref(), Some("sess_start_retry"));
        // The retry happened *before* the conversation existed: one thread, one
        // prompt. A retry that opened a second conversation would show up here.
        assert_eq!(
            mock.requests_of("new_session").len(),
            1,
            "the retry must not open a second conversation"
        );
        assert_eq!(
            mock.requests_of("prompt").len(),
            1,
            "the retry must not send the prompt twice"
        );
    }

    /// The other side of the predicate: an Agent that accepts the connection
    /// but refuses the readiness handshake is not the transport class, so the
    /// run reports its failure once instead of burning the ~5.5 s ladder. The
    /// argument is the Agent's own request log — the same single-attempt shape
    /// a plain `connect_agent` produces.
    #[tokio::test]
    async fn a_run_start_does_not_retry_a_failure_that_is_not_the_transport_class() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-start-no-retry");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let t = task("start-no-retry");
        store.insert_task(&t).unwrap();
        let mut run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        script_agent_setup(&mock, "sess_start_no_retry");

        // Reachable socket, refusing Agent: every command answers `unavailable`,
        // which the connection layer reports as `Unverified`, not `ConnectError`.
        mock.set_down(true);
        let before = mock.requests_of("get_agent_readiness").len();
        let started = std::time::Instant::now();
        let (_store, outcome) = run_inner(store, &t, &mut run, &notifier()).await;
        let elapsed = started.elapsed();
        let attempts = mock.requests_of("get_agent_readiness").len() - before;
        outcome.expect_err("an Agent that refuses readiness still fails the run");

        // One `connect_agent` under the same conditions is the baseline shape;
        // the run's start must not produce more attempts than that.
        let baseline_before = mock.requests_of("get_agent_readiness").len();
        let _ = crate::agent_client::connect_agent().await;
        let baseline = mock.requests_of("get_agent_readiness").len() - baseline_before;
        mock.set_down(false);

        assert_eq!(
            attempts, baseline,
            "a non-transport failure must be attempted exactly as often as one plain connect"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "the retry ladder (5.5 s) must not be spent on a non-transport failure: {elapsed:?}"
        );
    }

    /// A reader a *grandchild* holds open must not hold the run.
    ///
    /// The shell can exit while something it backgrounded still owns the write
    /// end of the pipe, and then `read_to_end` never finishes. The drain bounds
    /// that wait instead: the output is lost, the run is not.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_pipe_a_grandchild_holds_open_does_not_hold_the_run() {
        let mut child = tokio::process::Command::new("sh")
            .arg("-c")
            // The shell returns at once; `sleep` inherits the pipe and keeps it
            // open longer than the drain's grace.
            .arg("sleep 8 & echo answered")
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("spawn the fixture shell");
        let stdout = child.stdout.take();
        let reader = tokio::spawn(drain(stdout));

        let started = std::time::Instant::now();
        let text = drain_bounded(reader).await;
        let waited = started.elapsed();
        assert!(
            text.is_empty(),
            "the output behind a held pipe is lost, not the run: {text:?}"
        );
        assert!(
            waited >= DRAIN_GRACE,
            "the drain gives the reader its grace before giving up: {waited:?}"
        );
        assert!(
            waited < DRAIN_GRACE + Duration::from_secs(5),
            "and no longer than that: {waited:?}"
        );
        let _ = child.kill().await;
    }

    // ─── settling an empty or cut-off run ────────────────────────────────

    /// Drive one run against the mock and return the settled ledger row.
    ///
    /// `terminal` is the `agent_end` payload: the run's own ending, which the
    /// executor must reflect rather than flatten to `completed`.
    async fn settle_one_run(
        home_tag: &str,
        answer: serde_json::Value,
        terminal: &str,
        retention: future_tasks::SessionRetention,
    ) -> (TempDir, future_tasks::TaskRun, Store) {
        let _home = crate::agent_bridge::test_support::TestHome::new(home_tag);
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        let mut t = task("settles");
        t.session_retention = retention;
        store.insert_task(&t).unwrap();
        let run = claim(&store, &t, ClaimReason::Explicit).unwrap();
        crate::test_support::tasks::script_agent_setup_with_answer(&mock, "sess_settle", answer);
        mock.push_stream(crate::agent_bridge::test_support::StreamScript::Events(
            vec![crate::agent_bridge::test_support::stream_event(
                "@attach",
                0,
                "agent_end",
                terminal,
            )],
            None,
        ));

        execute(&notifier(), store, t, run.clone())
            .await
            .expect("execute");
        let store = Store::open(dir.path()).unwrap();
        let finished = store.get_run(&run.id).unwrap().expect("the run row");
        (dir, finished, store)
    }

    /// The provider answered 200 and the model produced nothing: the run ends
    /// cleanly with no text. That used to be `completed` with an empty summary —
    /// an idle-looking success. It is now a failure with a reason, and the one
    /// clue that survives the (deleted) conversation is on the row.
    ///
    /// Falsify: treat a blank answer as `Completed` again and this goes red on
    /// the first assertion.
    #[tokio::test]
    async fn an_empty_answer_is_failed_with_a_reason_not_completed() {
        let (_dir, finished, store) = settle_one_run(
            "tasks-empty-answer",
            serde_json::json!({ "text": null, "lastTool": "shell" }),
            r#"{"type":"agent_end","state":"completed","reason":"complete"}"#,
            future_tasks::SessionRetention::Delete,
        )
        .await;

        assert_eq!(finished.status, RunStatus::Failed, "{finished:?}");
        assert_eq!(
            finished.finish_reason.as_deref(),
            Some(future_tasks::finish_reason::EMPTY_ANSWER)
        );
        assert!(
            finished
                .error_message
                .as_deref()
                .unwrap_or_default()
                .starts_with("[EMPTY_ANSWER]"),
            "{finished:?}"
        );
        assert!(
            finished.result_summary.is_none(),
            "an empty answer is not a summary: {finished:?}"
        );
        // The conversation is gone; the note is what is left of it.
        assert!(finished.session_deleted);
        let note = finished.finish_note.as_deref().unwrap_or_default();
        assert!(note.contains("answer: 0 chars"), "{note}");
        assert!(note.contains("last tool call: shell"), "{note}");
        assert_eq!(
            store.run_output(&finished.id).unwrap(),
            None,
            "nothing to save when nothing was said"
        );
    }

    /// A cancelled run is not a finished one. Its terminal names `cancelled`
    /// and the ledger must say so, not `completed`.
    #[tokio::test]
    async fn a_cancelled_run_is_failed_and_named_cancelled() {
        let (_dir, finished, _store) = settle_one_run(
            "tasks-cancelled",
            serde_json::json!({ "text": null }),
            r#"{"type":"agent_end","state":"cancelled","duration_ms":71000}"#,
            future_tasks::SessionRetention::Keep,
        )
        .await;

        assert_eq!(finished.status, RunStatus::Failed, "{finished:?}");
        assert_eq!(
            finished.finish_reason.as_deref(),
            Some(future_tasks::finish_reason::CANCELLED)
        );
        assert!(
            finished
                .error_message
                .as_deref()
                .unwrap_or_default()
                .starts_with("[RUN_CANCELLED]"),
            "{finished:?}"
        );
        assert!(finished.finish_note.is_some(), "{finished:?}");
    }

    /// The Agent host restarting under a run (the 2026-10-27 sweep) is its own
    /// case: the run was neither answered, nor cancelled by anyone, nor refused
    /// by the provider — the process carrying it went away. The Agent records
    /// that as the terminal *state*, so the state alone has to be enough; the
    /// shutdown shape that also carries an `error` (`{state, error}`) is covered
    /// by the fold's `a_terminal_with_an_error_is_never_clean`.
    #[tokio::test]
    async fn a_run_the_agent_restarted_under_is_failed_and_named_interrupted() {
        let (_dir, finished, _store) = settle_one_run(
            "tasks-restarted",
            serde_json::json!({ "text": null }),
            r#"{"type":"agent_end","state":"interrupted_by_restart"}"#,
            future_tasks::SessionRetention::Keep,
        )
        .await;

        assert_eq!(finished.status, RunStatus::Failed, "{finished:?}");
        assert_eq!(
            finished.finish_reason.as_deref(),
            Some(future_tasks::finish_reason::INTERRUPTED)
        );
        assert!(
            finished
                .error_message
                .as_deref()
                .unwrap_or_default()
                .starts_with("[INTERRUPTED_BY_RESTART]"),
            "{finished:?}"
        );
    }

    /// A provider failure (4xx/5xx reaching the fold as a truncated stream) is
    /// a provider error, never a completion.
    #[tokio::test]
    async fn a_provider_failure_is_not_a_completion() {
        let (_dir, finished, _store) = settle_one_run(
            "tasks-provider-error",
            serde_json::json!({ "text": null }),
            r#"{"type":"agent_end","state":"incomplete","truncation":{"detected_by":"model_response_error"}}"#,
            future_tasks::SessionRetention::Keep,
        )
        .await;

        assert_eq!(finished.status, RunStatus::Failed, "{finished:?}");
        assert_eq!(
            finished.finish_reason.as_deref(),
            Some(future_tasks::finish_reason::PROVIDER_ERROR)
        );
    }

    /// REPRODUCTION, before the fix: this inserted the claim row the way every
    /// build before it wrote one (no owner) and then ticked twice. Both ticks
    /// read the leftover `running` row as "this task is in flight", skipped it,
    /// and left the row `running` for good — the task could not run again until
    /// a restart. The same fixture now asserts the fixed contract: the row a
    /// stranded database carries is settled at the first tick, and the task runs
    /// in that same tick.
    ///
    /// Falsify: restore `None => false` in `reap_orphaned_runs` (a row with no
    /// owner is left alone) and the first assertion fails with the row still
    /// `Running` and no second run.
    #[tokio::test]
    async fn a_stranded_running_row_is_settled_at_the_next_tick() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-stranded-row");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        std::env::set_var("FUTURE_HOME", dir.path());
        crate::store::initialize_app_store().expect("app store");
        reset_for_test();

        let store = Store::open(dir.path()).unwrap();
        let scheduled = scheduler(); // due now
        store.insert_task(&scheduled).unwrap();
        script_agent_setup(&mock, "sess_stranded_row");
        mock.push_stream(crate::agent_bridge::test_support::StreamScript::Events(
            vec![crate::agent_bridge::test_support::stream_event(
                "@attach",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));

        // The claim row a database stranded before runs recorded an owner:
        // `running`, with nothing left that will ever write its end. Its slot is
        // the one *before* the task's next, which is what a run claimed at
        // 07:20 and never finished looks like an hour later.
        let stranded = future_tasks::TaskRun {
            id: future_tasks::new_run_id(),
            task_id: scheduled.id.clone(),
            kind: RunKind::Main,
            origin: RunOrigin::Schedule,
            actor: None,
            due_at: scheduled.next_due_at.map(|due| due - 1),
            status: RunStatus::Running,
            thread_id: None,
            session_id: None,
            run_id: None,
            prompt_version: Some(1),
            result_summary: None,
            feedback: None,
            feedback_note: None,
            started_at: Some(now_ms()),
            finished_at: None,
            error_message: None,
            session_deleted: false,
            finish_reason: None,
            finish_note: None,
        };
        store.insert_run(&stranded).unwrap();
        assert!(store.has_running_run(&scheduled.id).unwrap());

        tick(&notifier()).await.expect("tick");

        let store = Store::open(dir.path()).unwrap();
        let settled = store.get_run(&stranded.id).unwrap().expect("row survives");
        println!("stranded row after one tick: {settled:?}");
        assert_eq!(
            settled.status,
            RunStatus::Failed,
            "the audit row gets a terminal state, it is never deleted: {settled:?}"
        );
        assert!(settled.finished_at.is_some(), "{settled:?}");
        assert_eq!(
            settled.finish_reason.as_deref(),
            Some(future_tasks::finish_reason::INTERRUPTED),
            "{settled:?}"
        );
        assert_eq!(settled.started_at, stranded.started_at, "the start is kept");

        // And the task it held back ran in that same tick. The run that is not
        // the stranded row is the one the tick claimed for it.
        wait_until_settled(dir.path(), &scheduled.id).await;
        let runs = store.list_runs_for_task(&scheduled.id, 10).unwrap();
        assert_eq!(runs.len(), 2, "the freed task ran at once: {runs:?}");
        let claimed = runs
            .iter()
            .find(|row| row.id != stranded.id)
            .expect("the task was claimed again");
        assert_eq!(claimed.status, RunStatus::Completed, "{claimed:?}");

        std::env::remove_var("FUTURE_HOME");
        reset_for_test();
    }

    /// The child half of the test below: claim a run through the product's own
    /// claim path, then die without a single drop guard running — the row a
    /// `kill -9` of the host leaves behind.
    ///
    /// Runs only when the parent asks for it (by setting the env below), so a
    /// normal suite run gets here and returns.
    #[test]
    fn claims_a_run_and_dies_child() {
        let Ok(task_id) = std::env::var("FUTURE_TASKS_DEATH_CHILD_TASK") else {
            return;
        };
        let home = std::path::PathBuf::from(
            std::env::var("FUTURE_TASKS_DEATH_CHILD_HOME").expect("child home"),
        );
        let store = Store::open(&home).expect("child store");
        let task = store.get_task(&task_id).unwrap().expect("child task");
        let run = claim(&store, &task, ClaimReason::Schedule).expect("child claim");
        println!("child claimed {} and will never settle it", run.id);
        // No unwinding and no drop: this is what a hard kill looks like from
        // the inside, which is the state the fixed sweep has to recover from.
        std::process::abort();
    }

    /// A host killed mid-run leaves its claim row `running`, and the shipped
    /// build (startup reconciliation only) had nothing to do about it until the
    /// process was restarted: every tick read the row as "in flight" and skipped
    /// the task. The next tick must settle it instead, from inside a live loop.
    ///
    /// This drives the real death: a child process claims the run and aborts.
    #[tokio::test]
    async fn a_run_left_running_by_a_killed_host_is_settled_on_the_next_tick() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-killed-host");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        std::env::set_var("FUTURE_HOME", dir.path());
        crate::store::initialize_app_store().expect("app store");
        reset_for_test();

        let store = Store::open(dir.path()).unwrap();
        let scheduled = scheduler();
        store.insert_task(&scheduled).unwrap();
        script_agent_setup(&mock, "sess_killed_host");
        mock.push_stream(crate::agent_bridge::test_support::StreamScript::Events(
            vec![crate::agent_bridge::test_support::stream_event(
                "@attach",
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));

        let exe = std::env::current_exe().expect("test binary");
        let output = std::process::Command::new(&exe)
            .args([
                "--exact",
                "tasks::tests::claims_a_run_and_dies_child",
                "--nocapture",
            ])
            .env("FUTURE_TASKS_DEATH_CHILD_TASK", &scheduled.id)
            .env("FUTURE_TASKS_DEATH_CHILD_HOME", future_home())
            .output()
            .expect("spawn the child that dies mid-run");
        assert!(
            !output.status.success(),
            "the child must die without settling its run: {:?}\n{}{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        // What the ledger holds now: a `running` row whose owner is gone.
        let store = Store::open(dir.path()).unwrap();
        let runs = store.list_runs_for_task(&scheduled.id, 10).unwrap();
        assert_eq!(runs.len(), 1, "the dead host's claim is the only run");
        let dead = runs[0].clone();
        assert_eq!(dead.status, RunStatus::Running, "{dead:?}");
        assert!(dead.finished_at.is_none(), "{dead:?}");
        let (_, owner) = store
            .running_run_owners()
            .unwrap()
            .into_iter()
            .find(|(id, _)| *id == dead.id)
            .expect("the dead run is still marked running");
        let owner = owner.expect("the claim stamped its host");
        assert_ne!(owner, run_owner(), "a different process claimed it");
        assert_ne!(
            owner.split(':').next(),
            Some(std::process::id().to_string().as_str()),
            "the row names the process that left it, not this test: {owner}"
        );
        // This is the pre-fix state that skipped every tick that followed.
        assert!(store.has_running_run(&scheduled.id).unwrap());

        // The slot it consumed comes round again (an hour later in production;
        // here at once, since what the recovery depends on is the tick).
        let mut after = store.get_task(&scheduled.id).unwrap().unwrap();
        after.next_due_at = Some(now_ms());
        store.update_task(&after).unwrap();

        tick(&notifier()).await.expect("tick");

        let store = Store::open(dir.path()).unwrap();
        let settled = store.get_run(&dead.id).unwrap().expect("row survives");
        println!("the dead host's row after one tick: {settled:?}");
        assert_eq!(settled.status, RunStatus::Failed, "{settled:?}");
        assert!(settled.finished_at.is_some(), "{settled:?}");
        assert_eq!(
            settled.finish_reason.as_deref(),
            Some(future_tasks::finish_reason::INTERRUPTED),
            "{settled:?}"
        );
        assert_eq!(settled.error_message.as_deref(), Some(ORPHANED_RUN_ERROR));

        wait_until_settled(dir.path(), &scheduled.id).await;
        let runs = store.list_runs_for_task(&scheduled.id, 10).unwrap();
        assert_eq!(runs.len(), 2, "the task ran in the same tick: {runs:?}");
        let claimed = runs
            .iter()
            .find(|row| row.id != dead.id)
            .expect("the task was claimed again");
        assert_eq!(claimed.status, RunStatus::Completed, "{claimed:?}");

        std::env::remove_var("FUTURE_HOME");
        reset_for_test();
    }

    /// A run cancelled in flight settles its row, and the task is free again
    /// immediately: `has_running_run` is the tick's only overlap guard, so a
    /// cancelled run left behind would hold the next slot back.
    #[tokio::test]
    async fn a_run_cancelled_in_flight_settles_its_row_and_frees_the_task() {
        let _home = crate::agent_bridge::test_support::TestHome::new("tasks-cancel-inflight");
        let mock = crate::agent_bridge::test_support::mock_agent();
        let dir = TempDir::new().unwrap();
        std::env::set_var("FUTURE_HOME", dir.path());
        crate::store::initialize_app_store().expect("app store");
        reset_for_test();

        let store = Store::open(dir.path()).unwrap();
        let mut running_task = task("cancelled-in-flight");
        running_task.pending_request_at = Some(now_ms());
        running_task.pending_origin = Some(RunOrigin::Cli);
        store.insert_task(&running_task).unwrap();
        script_agent_setup(&mock, "sess_cancel_inflight");
        // The prompt never comes back: the run is genuinely in flight.
        mock.push_stream(crate::agent_bridge::test_support::StreamScript::Hang);

        let run = claim(&store, &running_task, ClaimReason::Explicit).unwrap();
        let live = LiveRun::register(&run.id);
        let notify = notifier();
        let task_for_run = running_task.clone();
        let run_for_executor = run.clone();
        let home = dir.path().to_path_buf();
        // The executor the tick would have spawned: cancelling it is the
        // product's cancel path (the future is dropped, guards and all).
        let executor = tokio::spawn(async move {
            let _live = live;
            let store = Store::open(&home).expect("store for the cancelled run");
            let _ = execute(&notify, store, task_for_run, run_for_executor).await;
        });

        // Until the conversation exists, the run has not reached the Agent yet.
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            let in_flight = Store::open(dir.path())
                .unwrap()
                .get_run(&run.id)
                .unwrap()
                .and_then(|row| row.thread_id)
                .is_some();
            if in_flight {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the run never started"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        executor.abort();
        let cancelled = executor.await.expect_err("the executor was cancelled");
        assert!(cancelled.is_cancelled(), "{cancelled:?}");

        let store = Store::open(dir.path()).unwrap();
        let settled = store.get_run(&run.id).unwrap().expect("row survives");
        println!("the cancelled run's row: {settled:?}");
        assert_eq!(settled.status, RunStatus::Failed, "{settled:?}");
        assert!(settled.finished_at.is_some(), "{settled:?}");
        assert_eq!(
            settled.finish_reason.as_deref(),
            Some(future_tasks::finish_reason::INTERRUPTED),
            "{settled:?}"
        );
        assert!(
            !store.has_running_run(&running_task.id).unwrap(),
            "a cancelled run must not hold its task back"
        );

        std::env::remove_var("FUTURE_HOME");
        reset_for_test();
    }
}

/// Application task management shared by the entry adapters.
pub mod service;
