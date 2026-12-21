//! Project-local on-disk projection.
//!
//! The event ledger stays the source of truth; this layer MATERIALIZES the
//! active-state markdown the agent reads, plus the goal document:
//!
//!   <project>/GOAL.md                          — goal document (optional)
//!   <cwd>/.future/goal/goals/<id>/ACTIVE_GOAL_STATE.md — active state
//!     (todo anchors `<!-- future-goal:todo ... -->`)
//!
//! Everything lives inside the project (no external runtime root, no
//! reference-control-plane layout mirrors).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::json;

use crate::state::{Goal, TaskClass, Todo, TodoStatus};

/// reference URL-encodes spaces (%20) in anchor values.
fn url_encode(s: &str) -> String {
    s.replace('%', "%25")
        .replace(' ', "%20")
        .replace('+', "%2B")
        .replace('\n', "%0A")
        .replace('\r', "%0D")
        .replace('\t', "%09")
        .replace('<', "%3C")
        .replace('>', "%3E")
}

/// RFC3339-ish timestamp matching reference (e.g. 2026-08-05T11:03:14+08:00).
pub fn rfc3339(ts: u64) -> String {
    use chrono::{Local, TimeZone};
    let dt = Local
        .timestamp_opt(ts as i64, 0)
        .single()
        .unwrap_or_else(Local::now);
    dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

/// Map our TaskClass to the reference task_class value (already equal via serde,
/// but keep the mapping explicit here).
pub fn future_goal_task_class(c: TaskClass) -> &'static str {
    match c {
        TaskClass::Advancement => "advancement_task",
        TaskClass::UserGate => "user_gate",
        TaskClass::UserAction => "user_action",
        TaskClass::Monitor => "continuous_monitor",
        TaskClass::Blocker => "blocker",
        TaskClass::Coordination => "coordination",
        TaskClass::Scout => "scout",
    }
}

pub fn future_goal_status(s: TodoStatus) -> &'static str {
    match s {
        TodoStatus::Open => "open",
        TodoStatus::Done => "done",
        TodoStatus::Superseded => "superseded",
        TodoStatus::Deferred => "deferred",
        TodoStatus::Blocked => "blocked",
    }
}

// ── GOAL.md ────────────────────────────────────────────────────────────────

pub fn write_goal_doc(project: &str, objective: &str) -> Result<()> {
    fs::write(Path::new(project).join("GOAL.md"), format!("{objective}\n")).context("write GOAL.md")
}

// ── <state>/ACTIVE_GOAL_STATE.md (active-state markdown) ───────────────────

/// Write the active-state projection into the goal's state directory
/// (`<cwd>/.future/goal/goals/<id>/ACTIVE_GOAL_STATE.md`).
pub fn write_active_state(goal_dir: &Path, goal: &Goal) -> Result<()> {
    fs::create_dir_all(goal_dir)?;
    let lock = acquire_active_state_lock(goal_dir)?;
    let md = render_active_state(goal);
    let result =
        fs::write(goal_dir.join("ACTIVE_GOAL_STATE.md"), md).context("write ACTIVE_GOAL_STATE.md");
    release_active_state_lock(&lock);
    result
}

// ── ACTIVE_GOAL_STATE.md.lock (liveness-checked sidecar lock) ─────────────
//
// The active-state markdown has a LoopX-compatible sidecar lock. Acquiring
// writes OUR pid into the lock file; on conflict we read the holder's pid and
// probe liveness (`kill -0`): a live holder is waited for up to
// [`LIVE_HOLDER_WAIT`] (it holds the lock only for one projection write) and
// then reported as a hard error, while a dead holder is cleared and taken over
// at once. An EMPTY lock is waited for [`EMPTY_LOCK_WAIT`] and then taken over
// too — see that constant for why a long wait there is wrong rather than safe.

/// The sidecar lock inside a goal's state directory.
const ACTIVE_STATE_LOCK: &str = "ACTIVE_GOAL_STATE.md.lock";

/// How long an EMPTY (no pid) lock is left alone before it is taken over.
///
/// `create_new` publishes the file and the pid is written immediately after, so
/// an empty lock means one of exactly two things: another process sits between
/// those two syscalls (microseconds), or a process died there. A short wait
/// separates them; a long one does not, and it is not free. This used to be a
/// ten-minute refusal, during which every command that refreshes the projection
/// failed — while its ledger change had already been committed — and reported
/// the operation as failed.
///
/// Taking over a live-but-slow writer is harmless by construction: the file this
/// lock guards is a regenerable projection of the ledger, so the worst case is
/// that it gets written twice with the same content. The ledger's own advisory
/// lock (see the store) is the real concurrency guard.
const EMPTY_LOCK_WAIT: Duration = Duration::from_millis(250);

/// How long to wait for a live holder to release the lock before reporting it
/// as held. The lock covers one projection write, so this only waits for a
/// concurrent writer to finish — but that writer can be descheduled (a loading
/// CI runner, a slow disk), so the budget must be generous enough that a
/// scheduling stall is not mistaken for a stuck holder. The budget belongs to
/// one observed holder: a new lock file (a different holder) gets its own.
const LIVE_HOLDER_WAIT: Duration = Duration::from_secs(5);

/// Poll interval while waiting on a holder or an empty lock.
const LIVE_HOLDER_POLL: Duration = Duration::from_millis(5);

/// Bound on the acquire loop, so a pathological remove/create interleaving
/// cannot spin forever. Must comfortably cover `LIVE_HOLDER_WAIT` at
/// `LIVE_HOLDER_POLL` (5 s / 5 ms = 1000 polls) plus the contention retries;
/// reaching it means pathological contention, not a stuck lock.
const MAX_LOCK_ATTEMPTS: usize = 2048;

/// Suite-wide counter making the temporary publish file name unique even when
/// threads in one process publish the lock concurrently.
static TEMP_LOCK_SEQ: AtomicU64 = AtomicU64::new(0);

/// Identity of one lock file (inode on Unix, creation/modification stamps
/// elsewhere). A waiter uses it to tell a continuously held lock from a lock
/// that was released and re-acquired in between polls — most visibly when the
/// old and new holder share a pid (threads of one process), where the pid in
/// the file cannot distinguish them.
#[derive(Clone, Copy, PartialEq, Eq)]
struct LockIdentity {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(not(unix))]
    created: Option<std::time::SystemTime>,
    #[cfg(not(unix))]
    modified: Option<std::time::SystemTime>,
    #[cfg(not(unix))]
    len: u64,
}

impl LockIdentity {
    fn of(metadata: &fs::Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self {
                dev: metadata.dev(),
                ino: metadata.ino(),
            }
        }
        #[cfg(not(unix))]
        {
            Self {
                created: metadata.created().ok(),
                modified: metadata.modified().ok(),
                len: metadata.len(),
            }
        }
    }
}

/// Windows `ERROR_ACCESS_DENIED`, reported by every operation on a file another
/// writer is concurrently unlinking (see [`delete_pending_retry`]).
#[cfg(windows)]
const ERROR_ACCESS_DENIED: i32 = 5;

/// Retries allowed for the Windows delete-pending window. The window closes as
/// soon as the unlinking writer drops its handle (microseconds), so a handful
/// of polls is generous; exhausting the budget means the error really is a
/// permission problem and is surfaced.
#[cfg(windows)]
const DELETE_PENDING_RETRIES: usize = 64;

/// Is this `create_new` failure just another writer's transient state rather
/// than a real error?
///
/// On Unix the only contention signal is `AlreadyExists`. Windows has a second
/// one: between `remove_file` and the kernel finishing the unlink the name is
/// *delete-pending*, and `create_new` on it reports `ERROR_ACCESS_DENIED` — not
/// `AlreadyExists`, not `NotFound`. Four workers claiming at once hit that
/// window routinely, so it must fall through to the classify/remove path below
/// (which sorts out whether the lock is really still there) instead of being
/// reported as a failure. Anything else — a genuinely unwritable directory,
/// say — still surfaces as an error.
fn create_is_contention(error: &std::io::Error) -> bool {
    if error.kind() == std::io::ErrorKind::AlreadyExists {
        return true;
    }
    #[cfg(windows)]
    {
        error.raw_os_error() == Some(ERROR_ACCESS_DENIED)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Windows quirk, removal side: `remove_file` on a delete-pending name also
/// reports `ERROR_ACCESS_DENIED`, though the unlink the caller wanted is already
/// underway. Sleep and let the caller retry, up to a bounded budget; any other
/// error, or an exhausted budget, is reported unchanged — a real permission
/// problem must still name itself.
#[cfg(windows)]
fn delete_pending_retry(retries: &mut usize, error: &std::io::Error) -> bool {
    if error.raw_os_error() != Some(ERROR_ACCESS_DENIED) || *retries >= DELETE_PENDING_RETRIES {
        return false;
    }
    *retries += 1;
    std::thread::sleep(LIVE_HOLDER_POLL);
    true
}

/// Non-Windows has no delete-pending state: unlink succeeds even while other
/// handles are open, so a removal error is always real.
#[cfg(not(windows))]
fn delete_pending_retry(_retries: &mut usize, _error: &std::io::Error) -> bool {
    false
}

/// What a lock file says about its holder.
enum LockState {
    /// Gone — released between our create attempt and this read.
    Released,
    /// Held by a process that is still alive.
    Live(u32),
    /// Held by a pid that no longer exists.
    Dead,
    /// Empty or unreadable: a writer mid-acquire, or one that died there.
    Empty,
}

/// Acquire the `ACTIVE_GOAL_STATE.md.lock` sidecar for `goal_dir`, writing this
/// process's pid into the file. On success the caller owns the lock and MUST
/// release it with [`release_active_state_lock`]; on failure — a live holder
/// that outlasted [`LIVE_HOLDER_WAIT`], or sustained contention — the error says
/// which.
pub fn acquire_active_state_lock(goal_dir: &Path) -> Result<PathBuf> {
    acquire_active_state_lock_with(goal_dir, EMPTY_LOCK_WAIT)
}

/// Testable variant: `empty_wait` overrides [`EMPTY_LOCK_WAIT`].
fn acquire_active_state_lock_with(goal_dir: &Path, empty_wait: Duration) -> Result<PathBuf> {
    acquire_active_state_lock_with_waits(goal_dir, empty_wait, LIVE_HOLDER_WAIT)
}

/// Full testable variant: overrides both wait budgets.
fn acquire_active_state_lock_with_waits(
    goal_dir: &Path,
    empty_wait: Duration,
    live_wait: Duration,
) -> Result<PathBuf> {
    fs::create_dir_all(goal_dir)?;
    let lock_path = goal_dir.join(ACTIVE_STATE_LOCK);
    // Each deadline is tied to one observed lock file (by identity), not to the
    // whole call: a holder that releases and is replaced by the next holder
    // starts a fresh budget instead of eating the later waiter's.
    let mut live_watch: Option<(Option<LockIdentity>, std::time::Instant)> = None;
    let mut empty_watch: Option<(Option<LockIdentity>, std::time::Instant)> = None;
    let mut delete_pending_retries = 0usize;
    for _ in 0..MAX_LOCK_ATTEMPTS {
        if create_lock_file(&lock_path)? {
            return Ok(lock_path);
        }
        let (state, identity) = classify_lock(&lock_path);
        match state {
            LockState::Released => {
                live_watch = None;
                empty_watch = None;
            }
            LockState::Live(pid) => {
                empty_watch = None;
                let started = match live_watch {
                    Some((seen, started)) if seen == identity => started,
                    _ => {
                        let now = std::time::Instant::now();
                        live_watch = Some((identity, now));
                        now
                    }
                };
                if std::time::Instant::now() >= started + live_wait {
                    bail!("{ACTIVE_STATE_LOCK} held by pid {pid}");
                }
                std::thread::sleep(LIVE_HOLDER_POLL);
            }
            LockState::Dead => {
                live_watch = None;
                empty_watch = None;
                // Take over the exact dead file we classified; a fresh live
                // lock that replaced it in the meantime must not be unlinked.
                if !still_replaceable(&lock_path, identity, LockStateKind::Dead) {
                    continue;
                }
                if let Err(error) = remove_lock_file(&lock_path) {
                    if delete_pending_retry(&mut delete_pending_retries, &error) {
                        continue;
                    }
                    return Err(error).context("remove dead-holder lock");
                }
            }
            LockState::Empty => {
                live_watch = None;
                let started = match empty_watch {
                    Some((seen, started)) if seen == identity => started,
                    _ => {
                        let now = std::time::Instant::now();
                        empty_watch = Some((identity, now));
                        now
                    }
                };
                if std::time::Instant::now() >= started + empty_wait {
                    // Still no pid after the grace period, on the same file: the
                    // writer that created it is gone, not slow. Re-checking the
                    // identity keeps a writer that wrote its pid meanwhile safe.
                    if still_replaceable(&lock_path, identity, LockStateKind::Empty) {
                        if let Err(error) = remove_lock_file(&lock_path) {
                            if delete_pending_retry(&mut delete_pending_retries, &error) {
                                continue;
                            }
                            return Err(error).context("remove abandoned lock");
                        }
                        empty_watch = None;
                    }
                } else {
                    std::thread::sleep(LIVE_HOLDER_POLL);
                }
            }
        }
    }
    bail!("could not acquire {ACTIVE_STATE_LOCK} (contended)")
}

/// Create the lock file with this process's pid already inside it.
///
/// The pid is written to a private temp file and hard-linked into place, so the
/// lock is published atomically *with* its content: no acquirer can observe a
/// freshly published lock before its pid is readable. That closes the window in
/// which a waiter used to age out an "empty" lock and delete the winner's lock
/// underneath it. `Ok(false)` means another writer holds the lock (contention).
fn create_lock_file(lock_path: &Path) -> Result<bool> {
    use std::io::Write;

    let dir = lock_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let sequence = TEMP_LOCK_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp_path = dir.join(format!(
        ".{ACTIVE_STATE_LOCK}.{}.{}.tmp",
        std::process::id(),
        sequence
    ));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
    {
        Ok(mut file) => {
            let write_result = writeln!(file, "{}", std::process::id());
            drop(file);
            if let Err(error) = write_result {
                let _ = fs::remove_file(&temp_path);
                return Err(error).context("write pid into lock");
            }
            let link_result = fs::hard_link(&temp_path, lock_path);
            let _ = fs::remove_file(&temp_path);
            match link_result {
                Ok(()) => Ok(true),
                Err(error) if create_is_contention(&error) => Ok(false),
                // Filesystems without hard links fall back to the direct
                // create-new path; the lock still works, just without the
                // atomic publication.
                Err(_) => direct_create_lock(lock_path),
            }
        }
        // The directory refused even a private temp file (read-only dir or a
        // path where the lock name is a directory). Fall back to the direct
        // create so the existing path still reports the error or held-lock
        // classification the caller expects.
        Err(_) => direct_create_lock(lock_path),
    }
}

/// Direct `create_new` publication, used when a temp file cannot be created.
fn direct_create_lock(lock_path: &Path) -> Result<bool> {
    use std::io::Write;
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(lock_path)
    {
        Ok(mut file) => {
            writeln!(file, "{}", std::process::id()).context("write pid into lock")?;
            Ok(true)
        }
        Err(error) if create_is_contention(&error) => Ok(false),
        Err(error) => Err(error).context(format!("create {ACTIVE_STATE_LOCK}")),
    }
}

#[derive(Clone, Copy)]
enum LockStateKind {
    Dead,
    Empty,
}

/// Is the lock still the same replaceable file we just classified? Guards the
/// takeover unlink against a concurrent release/re-create or a pid write.
fn still_replaceable(
    lock_path: &Path,
    expected_identity: Option<LockIdentity>,
    expected_kind: LockStateKind,
) -> bool {
    let (state, identity) = classify_lock(lock_path);
    identity == expected_identity
        && matches!(
            (expected_kind, state),
            (LockStateKind::Dead, LockState::Dead) | (LockStateKind::Empty, LockState::Empty)
        )
}

/// Read the lock file and say what it means (and which file it was).
/// Classification is a pure read; the waiting happens in the acquire loop.
fn classify_lock(lock_path: &Path) -> (LockState, Option<LockIdentity>) {
    let mut file = match fs::File::open(lock_path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (LockState::Released, None)
        }
        // Unreadable for any other reason: treat like empty, so a permissions
        // oddity cannot wedge the projection forever.
        Err(_) => {
            let identity = fs::metadata(lock_path).ok().map(|m| LockIdentity::of(&m));
            return (LockState::Empty, identity);
        }
    };
    let identity = file.metadata().ok().map(|m| LockIdentity::of(&m));
    let mut raw = String::new();
    use std::io::Read;
    if file.read_to_string(&mut raw).is_err() {
        // e.g. a directory squatting on the lock name (Unix opens it fine but
        // cannot read it as text).
        raw.clear();
    }
    let state = match raw.trim().parse::<u32>() {
        Ok(pid) if pid_alive(pid) => LockState::Live(pid),
        Ok(_) => LockState::Dead,
        Err(_) => LockState::Empty,
    };
    (state, identity)
}

/// Remove a lock file we decided to take over; a concurrent cleanup is fine.
fn remove_lock_file(lock_path: &Path) -> std::io::Result<()> {
    match fs::remove_file(lock_path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Release the lock sidecar acquired by [`acquire_active_state_lock`].
/// Best-effort: the lock is a liveness signal, not the store's real
/// concurrency guard (that remains the advisory file lock in the store).
pub fn release_active_state_lock(lock_path: &Path) {
    let _ = fs::remove_file(lock_path);
}

/// The user's home directory as a string (`""` when nothing resolves).
///
/// `$HOME` wins (POSIX, and a redirected/portable home), then `USERPROFILE` —
/// Windows shells set no `HOME`, so a `$HOME`-only lookup silently disabled
/// `~` shortening and absolute-home leak detection there. The platform profile
/// API is not consulted: it observes neither variable, which would ignore a
/// redirected home (and the isolated homes the tests install).
pub fn home_dir() -> String {
    ["HOME", "USERPROFILE"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(std::path::PathBuf::from)
        .find(|path| path.is_absolute() && !path.as_os_str().is_empty())
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Is the process with this pid still alive? Unix probes with `kill -0`
/// (no signal delivered); Windows opens the process and reads its exit code.
/// A process we may not query at all counts as alive — a lock is never stolen
/// from a possibly live holder (empty-lock aging still applies).
#[cfg(unix)]
pub fn pid_alive(pid: u32) -> bool {
    // SAFETY: signal 0 performs existence checking only; no signal is sent.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    // EPERM: the process exists but we may not signal it → alive.
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Windows probe: a live process is one we can open and whose exit code is
/// still `STILL_ACTIVE`. A pid whose process is gone (or was never there)
/// fails `OpenProcess` with `ERROR_INVALID_PARAMETER`; `ERROR_ACCESS_DENIED`
/// means it exists but is protected, which counts as alive.
#[cfg(windows)]
pub fn pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ACCESS_DENIED, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // SAFETY: OpenProcess returns an owned handle that is closed below; the
    // exit-code buffer is a live local and every failure path is handled.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut exit_code = 0u32;
        let alive =
            GetExitCodeProcess(handle, &mut exit_code) != 0 && exit_code == STILL_ACTIVE as u32;
        CloseHandle(handle);
        alive
    }
}

/// Platforms with neither a signal probe nor a Win32 process handle: report
/// alive so a lock is never stolen from a possibly live holder.
#[cfg(not(any(unix, windows)))]
pub fn pid_alive(_pid: u32) -> bool {
    true
}

// ── <state>/runs/ (per-run history + index) ────────────────────────────────

/// Append one run's files (JSON + markdown + index row) into the goal's
/// state directory (`<cwd>/.future/goal/goals/<id>/runs/`).
pub fn write_run(goal_dir: &Path, goal_id: &str, record: &crate::state::RunRecord) -> Result<()> {
    let dir = goal_dir.join("runs");
    fs::create_dir_all(&dir)?;
    // Run-file names: 2026-08-05T11-03-14-08-00 (offset without +/:)
    let now = chrono::Local::now();
    // "+0800" -> "08-00" (dash between hours and minutes).
    let z = now.format("%z").to_string();
    let digits = z.trim_start_matches(['+', '-']);
    let sign = if z.starts_with('-') { "-" } else { "" };
    let (hh, mm) = digits.split_at(2);
    let offset = format!("{sign}{hh}-{mm}");
    let ts = format!(
        "{}-{offset}-{}",
        now.format("%Y-%m-%dT%H-%M-%S"),
        uuid::Uuid::new_v4().simple()
    );

    let json_payload = json!({
        "goal_id": goal_id,
        "timestamp": rfc3339(record.recorded_at),
        "turn": record.turn,
        "todo_id": record.todo_id,
        "run_id": record.run_id,
        "agent_id": record.agent_id,
        "terminal_state": record.terminal_state,
        "tools": record.tools,
        "tokens_in": record.tokens_in_delta,
        "tokens_out": record.tokens_out_delta,
        "cost": record.cost_delta,
        "evidence": record.evidence,
        "error": record.error,
    });
    let json_path = dir.join(format!("{ts}.json"));
    fs::write(json_path, serde_json::to_string_pretty(&json_payload)?)?;

    let mut md = String::new();
    md.push_str(&format!("# Run {ts}\n\n"));
    md.push_str(&format!("- goal_id: {goal_id}\n"));
    md.push_str(&format!("- turn: {}\n", record.turn));
    md.push_str(&format!("- todo: {}\n", record.todo_id));
    md.push_str(&format!("- state: {}\n", record.terminal_state));
    md.push_str(&format!("- tools: {}\n", record.tools.join(", ")));
    md.push_str(&format!("- evidence: {}\n", record.evidence));
    fs::write(dir.join(format!("{ts}.md")), md)?;

    // NOTE: the run index is no longer appended here. It was a per-process
    // `OpenOptions::append` with no cross-process lock, so N concurrent
    // workers writing a run at once could interleave index rows and drift the
    // read model (the `run_index drifted — rebuilt` self-heal noise). The
    // index is now a pure projection derived on read from the run files in
    // this directory (see `run_index::load_run_index`) — the run JSON/MD
    // files above remain the single source of truth and are never contended
    // (each is a unique file).
    Ok(())
}

/// Render the ACTIVE_GOAL_STATE.md markdown (pub for the G-4 multi-projection
/// layer, which grades and redacts the same render through privacy lenses).
pub fn render_active_state(goal: &Goal) -> String {
    let mut out = String::new();
    out.push_str("---\n");
    out.push_str("status: active\n");
    out.push_str("owner_mode: goal\n");
    out.push_str(&format!("objective: {:?}\n", goal.objective));
    out.push_str(&format!(
        "updated_at: {}\n",
        rfc3339(crate::state::now_epoch())
    ));
    out.push_str(&format!("adapter_id: {}\n", goal.goal_id));
    out.push_str("---\n\n");
    out.push_str("# Active Goal State\n\n");
    out.push_str("## Objective\n\n");
    out.push_str(&format!("{}\n\n", goal.objective));
    out.push_str("## Authority Sources\n\n");
    if std::path::Path::new(&goal.cwd).join("GOAL.md").exists() {
        out.push_str("- Primary goal document: `GOAL.md`\n\n");
    } else {
        out.push_str("- No explicit goal document was provided during bootstrap.\n\n");
    }
    out.push_str("## Operating Contract\n\n");
    for line in [
        "Treat this file as the durable goal state for future agent ticks.",
        "Treat the authority sources above as the first context to inspect before acting.",
        "Read current project evidence before choosing the next action.",
        "Run a bounded progress segment when useful; it does not have to be one tiny step.",
        "Keep private evidence, credentials, local paths, and raw logs out of public commits.",
        "End each tick with changed files, validation, residual risk, and the next action.",
    ] {
        out.push_str(&format!("- {line}\n"));
    }
    out.push('\n');
    out.push_str("## Execution Profile\n\n");
    out.push_str(&format!(
        "- `cadence={} minimum=multi_surface_or_implementation include=coherent_artifact,targeted_validation,state_writeback spend_rule={} small_streak_threshold=2`\n",
        goal.execution_profile.cadence, goal.execution_profile.spend_rule
    ));
    out.push_str("- Repeated small-scale follow-through should expand the next delivery batch or report a blocker before spending quota.\n\n");
    out.push_str("## Non-Goals\n\n");
    out.push_str(
        "- Do not perform irreversible production operations without explicit approval.\n",
    );
    out.push_str("- Do not publish private project evidence.\n");
    out.push_str(
        "- Do not optimize for activity if no useful artifact or decision can be produced.\n\n",
    );

    // Todos, split by role (reference sections).
    let user_todos: Vec<&Todo> = goal
        .todos
        .iter()
        .filter(|t| t.role == crate::state::TodoRole::User)
        .collect();
    let agent_todos: Vec<&Todo> = goal
        .todos
        .iter()
        .filter(|t| t.role == crate::state::TodoRole::Agent)
        .collect();
    out.push_str("## User Todo / Owner Review Reading Queue\n\n");
    for t in &user_todos {
        out.push_str(&todo_line(t, &goal.history));
    }
    out.push('\n');
    out.push_str("## Agent Todo\n\n");
    for t in &agent_todos {
        out.push_str(&todo_line(t, &goal.history));
    }
    out.push('\n');
    out.push_str("## Next Action\n\n");
    let next_default = "Initial routing is owned by the connected domain adapter.";
    out.push_str(&format!(
        "- {}\n\n",
        goal.next_action.as_deref().unwrap_or(next_default)
    ));
    out.push_str("## Recent User Feedback\n\n");
    out.push_str("- Initialized by `future-goal bootstrap`.\n\n");
    out.push_str("## Progress Ledger\n\n");
    if goal.history.is_empty() {
        out.push_str("- Created the initial goal state and registry connection.\n");
    } else {
        for r in goal.history.iter().rev().take(5) {
            out.push_str(&format!(
                "- turn {} ({}): todo={} state={} tools=[{}] evidence={}\n",
                r.turn,
                rfc3339(r.recorded_at),
                r.todo_id,
                r.terminal_state,
                r.tools.join(","),
                crate::decision::truncate(&r.evidence, 120)
            ));
        }
    }
    out
}

/// One todo bullet with the reference `<!-- future-goal:todo ... -->` anchor.
fn todo_line(t: &Todo, _history: &[crate::state::RunRecord]) -> String {
    let is_default_advancement = t.class == TaskClass::Advancement && t.action_kind.is_none();
    // LoopX: deferred todos render with a "-" checkbox; done with "x".
    let checkbox = if t.status == TodoStatus::Deferred {
        "-"
    } else if t.status == TodoStatus::Done {
        "x"
    } else {
        " "
    };
    let mut line = if is_default_advancement {
        format!(
            "- [{checkbox}] {}\n  <!-- future-goal:todo todo_id={} status={}",
            t.text,
            t.id,
            future_goal_status(t.status),
        )
    } else {
        format!(
            "- [{checkbox}] {}\n  <!-- future-goal:todo todo_id={} status={} task_class={}",
            t.text,
            t.id,
            future_goal_status(t.status),
            future_goal_task_class(t.class),
        )
    };
    if let Some(ak) = &t.action_kind {
        line.push_str(&format!(" action_kind={ak}"));
    } else if t.class == TaskClass::UserGate {
        line.push_str(" action_kind=goal_decision");
    }
    if let Some(rw) = &t.resume_when_text {
        line.push_str(&format!(" resume_when={}", url_encode(rw)));
    }
    // G-12: monitor metadata in the anchor (target / policy / cadence).
    if let Some(target) = &t.monitor_target {
        line.push_str(&format!(" monitor_target={}", url_encode(target)));
    }
    if let Some(policy) = &t.monitor_policy {
        line.push_str(&format!(" monitor_policy={}", url_encode(policy)));
    }
    if let Some(cadence) = &t.monitor_cadence {
        line.push_str(&format!(" cadence={cadence}"));
    }
    if let Some(note) = &t.note {
        line.push_str(&format!(" note={}", url_encode(note)));
    }
    if t.goal_bound {
        line.push_str(" goal_bound=true");
    }
    if t.global_gate {
        line.push_str(" global_gate=true");
    }
    if let Some(owner) = &t.claimed_by {
        line.push_str(&format!(" claimed_by={owner}"));
    }
    if t.no_follow_up {
        line.push_str(" no_followup=true");
    }
    if t.status == TodoStatus::Done {
        // reference completed anchors carry URL-encoded evidence + completed_at.
        if let Some(ev) = t.evidence.as_deref().filter(|e| !e.is_empty()) {
            line.push_str(&format!(" evidence={}", url_encode(ev)));
        }
        if let Some(ts) = t.completed_at {
            line.push_str(&format!(
                " completed_at={}",
                rfc3339(ts).replace('+', "%2B")
            ));
        }
    }
    line.push_str(" updated_at=");
    // reference encodes only '+' -> %2B; colons stay literal.
    let ts = rfc3339(t.updated_at).replace('+', "%2B");
    line.push_str(&ts);
    line.push_str(" -->\n");
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock_path(dir: &Path) -> PathBuf {
        dir.join("ACTIVE_GOAL_STATE.md.lock")
    }

    #[test]
    fn live_holder_pid_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        // Our own pid is certainly alive → the lock must be reported held.
        let own_pid = std::process::id();
        std::fs::write(lock_path(dir.path()), format!("{own_pid}\n")).unwrap();
        let err = acquire_active_state_lock(dir.path()).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("held by pid"), "unexpected error: {msg}");
        assert!(
            msg.contains(&own_pid.to_string()),
            "unexpected error: {msg}"
        );
        // The live lock is left untouched.
        assert!(lock_path(dir.path()).exists());
    }

    /// The `MAX_LOCK_ATTEMPTS` contention bail (line 270) needs a path that
    /// `create_new` refuses while the classification still reads the file as
    /// gone. `create_new(true)` *is* `O_CREAT|O_EXCL`, so **a dangling symlink**
    /// is exactly that: the create fails with `AlreadyExists` (contention,
    /// `create_is_contention`) while `read_to_string` follows the link, finds no
    /// target and answers `NotFound` → `LockState::Released`, which `continue`s
    /// **without sleeping**. The loop therefore burns the whole
    /// `MAX_LOCK_ATTEMPTS` budget and falls out at the bail — with no holder,
    /// no second process and no race.
    ///
    /// Unix-only: creating the symlink is what needs the platform call (on
    /// Windows that needs a privilege this suite must not require).
    #[cfg(unix)]
    #[test]
    fn a_dangling_symlink_lock_spins_the_attempt_budget_and_reports_contention() {
        let dir = tempfile::tempdir().unwrap();
        let lock = lock_path(dir.path());
        let missing = dir.path().join("no-such-lock-target");
        std::os::unix::fs::symlink(&missing, &lock).unwrap();

        // Precondition, asserted rather than assumed: the two syscalls really
        // do disagree about this path — that disagreement is the whole
        // mechanism the bail needs.
        let create = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock)
            .unwrap_err();
        assert_eq!(
            create.kind(),
            std::io::ErrorKind::AlreadyExists,
            "O_CREAT|O_EXCL must call a dangling symlink contention"
        );
        let read = std::fs::read_to_string(&lock).unwrap_err();
        assert_eq!(
            read.kind(),
            std::io::ErrorKind::NotFound,
            "the classification must follow the link into nothing"
        );

        let started = std::time::Instant::now();
        let error = acquire_active_state_lock(dir.path()).unwrap_err();
        let message = format!("{error:#}");
        assert!(
            message.contains("could not acquire"),
            "the bail, not an earlier failure: {message}"
        );
        // `Released` continues without sleeping, so 512 attempts are cheap: a
        // slow acquire here would mean a sleep crept into that arm. The elapsed
        // time is bound first so it is not a format argument evaluated only on
        // failure (the shape this ledger files as `unreachable-by-construction`).
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(5),
            "the sleepless `Released` arm took {elapsed:?}"
        );
        // The link was never a lock: nothing was created at its target, and it
        // is still a dangling link afterwards.
        assert!(!missing.exists());
        assert!(std::fs::symlink_metadata(&lock)
            .unwrap()
            .file_type()
            .is_symlink());
    }

    /// Spawn a child and reap it — its pid is now guaranteed dead.
    fn reaped_child_pid() -> u32 {
        #[cfg(unix)]
        let child = std::process::Command::new("sh")
            .args(["-c", "sleep 30"])
            .spawn()
            .unwrap();
        #[cfg(windows)]
        let child = std::process::Command::new("cmd")
            .args(["/C", "ping -n 30 127.0.0.1 >NUL"])
            .spawn()
            .unwrap();
        let pid = child.id();
        let mut child = child;
        child.kill().unwrap();
        child.wait().unwrap();
        pid
    }

    #[test]
    fn dead_holder_pid_is_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        let dead_pid = reaped_child_pid();
        std::fs::write(lock_path(dir.path()), format!("{dead_pid}\n")).unwrap();
        let lock = acquire_active_state_lock(dir.path()).unwrap();
        let content = std::fs::read_to_string(&lock).unwrap();
        assert_eq!(content.trim(), std::process::id().to_string());
        release_active_state_lock(&lock);
        assert!(!lock_path(dir.path()).exists());
    }

    /// An empty lock is a writer between `create_new` and its pid write, or one
    /// that died in between. Both resolve by waiting briefly and then taking
    /// over — never by refusing for ten minutes while the ledger change that
    /// triggered the write sits already committed.
    #[test]
    fn an_abandoned_empty_lock_is_taken_over_after_the_grace_period() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(lock_path(dir.path()), "").unwrap();
        let started = std::time::Instant::now();
        let lock = acquire_active_state_lock(dir.path()).unwrap();
        // The real constant, not a test override: the point is that the wait is
        // short in production.
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "took {:?} — the ten-minute refusal is back",
            started.elapsed()
        );
        let content = std::fs::read_to_string(&lock).unwrap();
        assert_eq!(content.trim(), std::process::id().to_string());
        release_active_state_lock(&lock);
        assert!(!lock_path(dir.path()).exists());
    }

    /// The mid-acquire window itself: a writer that has created the file but not
    /// yet written its pid must not cost the loser anything. With a zero grace
    /// period the takeover is immediate; the test asserts the acquire *succeeds*
    /// either way, which is what the field failure got wrong.
    #[test]
    fn a_fresh_empty_lock_does_not_block_the_next_writer() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(lock_path(dir.path()), "").unwrap();
        let lock = acquire_active_state_lock_with(dir.path(), Duration::ZERO).unwrap();
        assert_eq!(
            std::fs::read_to_string(&lock).unwrap().trim(),
            std::process::id().to_string()
        );
        release_active_state_lock(&lock);
    }

    /// Garbage content (not a pid, not empty) is classified like an empty lock:
    /// waited for, then taken over. It must never wedge the projection.
    #[test]
    fn an_unreadable_lock_is_taken_over_rather_than_wedging() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(lock_path(dir.path()), "not-a-pid\n").unwrap();
        let lock = acquire_active_state_lock_with(dir.path(), Duration::ZERO).unwrap();
        assert_eq!(
            std::fs::read_to_string(&lock).unwrap().trim(),
            std::process::id().to_string()
        );
        release_active_state_lock(&lock);
    }

    /// The regression this fix exists for. `todo claim` from four workers at once
    /// failed on CI with "exists without a pid and is not stale … refusing
    /// takeover until it ages past 600s" — one loser landed in the window between
    /// the winner's create and its pid write. Threads reproduce the same window
    /// inside one process, so every acquirer must succeed.
    #[test]
    fn concurrent_acquires_all_succeed() {
        use std::sync::{Arc, Barrier};

        let rounds = 150;
        let workers = 4;
        for _ in 0..rounds {
            let dir = Arc::new(tempfile::tempdir().unwrap());
            let barrier = Arc::new(Barrier::new(workers));
            let mut handles = Vec::new();
            for _ in 0..workers {
                let dir = Arc::clone(&dir);
                let barrier = Arc::clone(&barrier);
                handles.push(std::thread::spawn(move || {
                    // Start together, so the create/write interleaving is real.
                    barrier.wait();
                    let lock = acquire_active_state_lock(dir.path()).unwrap();
                    let held = std::fs::read_to_string(&lock).unwrap();
                    assert_eq!(held.trim(), std::process::id().to_string());
                    release_active_state_lock(&lock);
                }));
            }
            for handle in handles {
                handle.join().unwrap();
            }
        }
    }

    /// The wait budget belongs to one observed lock file, not to the whole
    /// acquire. A live holder that releases and is replaced by the next holder
    /// (same pid — threads of one process, or a pid reused across processes)
    /// must not consume the budget of the next one: under load the old
    /// `live_deadline` started at the first observation and never reset, so an
    /// acquire could bail "held by pid" while the lock was changing hands
    /// underneath it.
    #[test]
    fn a_live_holder_turnover_resets_the_wait_budget() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let dir = tempfile::tempdir().unwrap();
        let lock = lock_path(dir.path());
        let own_pid = std::process::id();
        std::fs::write(&lock, format!("{own_pid}\n")).unwrap();

        // Pretend to be a live holder handing the lock over to the next live
        // holder (threads in this process share `own_pid`). Renaming a fresh
        // temp file over the lock keeps the lock continuously present with a
        // new file identity each time.
        let stop = Arc::new(AtomicBool::new(false));
        let toggler = {
            let stop = Arc::clone(&stop);
            let path = lock.clone();
            std::thread::spawn(move || {
                let mut sequence = 0u32;
                while !stop.load(Ordering::Relaxed) {
                    sequence += 1;
                    let temp = path.with_file_name(format!(".handover-{sequence}.tmp"));
                    std::fs::write(&temp, format!("{own_pid}\n")).unwrap();
                    std::fs::rename(&temp, &path).unwrap();
                    std::thread::sleep(Duration::from_millis(15));
                }
            })
        };
        let live_wait = Duration::from_millis(250);
        let acquire = {
            let dir = dir.path().to_path_buf();
            std::thread::spawn(move || {
                acquire_active_state_lock_with_waits(&dir, Duration::ZERO, live_wait)
            })
        };
        // Hand over for several budgets on one holder, then release. The
        // budget is deliberately well above a loaded macOS runner's scheduling
        // jitter: 60 ms flaked under the full library matrix when the toggler
        // was descheduled past the waiter's live-holder budget. This still
        // exceeds a single budget by 4x, so the old fixed `live_deadline`
        // implementation would bail while the lock changes hands.
        std::thread::sleep(Duration::from_millis(1_000));
        stop.store(true, Ordering::Relaxed);
        toggler.join().unwrap();
        std::fs::remove_file(&lock).unwrap();

        let acquired = acquire.join().unwrap().unwrap();
        assert_eq!(
            std::fs::read_to_string(&acquired).unwrap().trim(),
            own_pid.to_string()
        );
        release_active_state_lock(&acquired);
    }

    /// A directory squatting on the lock name is not a lock: no pid can be
    /// read out of it and it cannot be unlinked as a file, so the acquire must
    /// fail with the removal error rather than spin or pretend to hold it.
    ///
    /// This is also the deterministic trigger for the two platform arms that
    /// guard the removal — on Windows `create_new` on a directory name reports
    /// `ERROR_ACCESS_DENIED` (not `AlreadyExists`), which is the same code a
    /// delete-pending lock reports, while on Unix it is `EEXIST`.
    #[test]
    fn a_directory_in_place_of_the_lock_reports_the_remove_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(lock_path(dir.path())).unwrap();
        let err = acquire_active_state_lock_with(dir.path(), Duration::ZERO).unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("remove abandoned lock"),
            "unexpected error: {msg}"
        );
        // Nothing was acquired: the directory is still there.
        assert!(lock_path(dir.path()).is_dir());
    }

    /// A lock held by a pid that is gone is normally taken over by unlinking it.
    /// When the unlink itself is refused the error must name the removal, not be
    /// swallowed: the caller has to learn that the projection could not be
    /// written. Unix gets the refusal from a read-only parent directory.
    #[cfg(unix)]
    #[test]
    fn a_dead_holder_lock_that_cannot_be_unlinked_names_the_removal() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(lock_path(dir.path()), format!("{}\n", reaped_child_pid())).unwrap();
        let mut perms = std::fs::metadata(dir.path()).unwrap().permissions();
        perms.set_mode(0o555);
        std::fs::set_permissions(dir.path(), perms).unwrap();
        let err = acquire_active_state_lock_with(dir.path(), Duration::ZERO).unwrap_err();
        let msg = format!("{err:#}");
        let mut perms = std::fs::metadata(dir.path()).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(dir.path(), perms).unwrap();
        assert!(
            msg.contains("remove dead-holder lock"),
            "unexpected error: {msg}"
        );
    }

    /// Windows counterpart, and the deliberate counter-case to the delete-pending
    /// retry: a lock file another handle opened without delete sharing still
    /// reads fine (so it is classified by its dead pid) but cannot be unlinked.
    /// `DeleteFile` reports `ERROR_SHARING_VIOLATION`, which is *not* the
    /// delete-pending code, so the retry must not pretend it is transient — the
    /// acquire has to fail and name the removal.
    #[cfg(windows)]
    #[test]
    fn a_lock_held_closed_to_delete_names_the_removal() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        const FILE_SHARE_WRITE: u32 = 2;
        let dir = tempfile::tempdir().unwrap();
        let path = lock_path(dir.path());
        std::fs::write(&path, format!("{}\n", reaped_child_pid())).unwrap();
        // Readable by us, but nobody may delete it while this handle lives.
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&path)
            .unwrap();
        let err = acquire_active_state_lock_with(dir.path(), Duration::ZERO).unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("remove dead-holder lock"),
            "unexpected error: {msg}"
        );
        // Still nothing acquired: the file we could not unlink is still the lock.
        drop(held);
        assert!(path.exists());
    }

    #[test]
    fn write_active_state_acquires_and_releases_lock() {
        let dir = tempfile::tempdir().unwrap();
        let goal = Goal::new("g", "lock objective", "/tmp");
        write_active_state(dir.path(), &goal).unwrap();
        assert!(dir.path().join("ACTIVE_GOAL_STATE.md").exists());
        // Released after the write — no residual lock file.
        assert!(!lock_path(dir.path()).exists());
    }

    /// The two ways `write_active_state` can fail before it publishes anything:
    /// a goal dir that cannot be created, and a lock a live writer holds. Either
    /// must surface as an error — publishing a projection from a lock-less write
    /// is exactly the corruption the sidecar exists to prevent.
    #[test]
    fn write_active_state_reports_an_unusable_goal_dir_and_a_held_lock() {
        let dir = tempfile::tempdir().unwrap();
        let goal = Goal::new("g", "lock objective", "/tmp");

        // A regular file where the goal dir should be: `create_dir_all` fails.
        let not_a_dir = dir.path().join("regular-file");
        std::fs::write(&not_a_dir, b"x").unwrap();
        let err = write_active_state(&not_a_dir, &goal).unwrap_err();
        assert!(
            !not_a_dir.join("ACTIVE_GOAL_STATE.md").exists(),
            "a failed acquire must not publish a projection: {err:#}"
        );

        // Our own pid is certainly alive → the lock is held, so the write waits
        // for the holder and then reports it instead of clobbering the file.
        std::fs::write(lock_path(dir.path()), format!("{}\n", std::process::id())).unwrap();
        let err = write_active_state(dir.path(), &goal).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("held by pid"), "unexpected error: {msg}");
        assert!(!dir.path().join("ACTIVE_GOAL_STATE.md").exists());
    }

    #[test]
    fn remove_lock_file_tolerates_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("never-created.lock");
        // NotFound is swallowed (a concurrent cleaner already removed it).
        assert!(remove_lock_file(&missing).is_ok());
    }

    #[test]
    fn remove_lock_file_surfaces_other_errors() {
        let dir = tempfile::tempdir().unwrap();
        // `remove_file` on a directory fails with EISDIR (not NotFound) on
        // unix — the "other error" arm surfaces it instead of swallowing.
        let subdir = dir.path().join("adir");
        std::fs::create_dir(&subdir).unwrap();
        assert!(remove_lock_file(&subdir).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn create_in_unwritable_dir_reports_contextual_error() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        // goal_dir exists but is read-only → `create_new(true)` fails with a
        // non-AlreadyExists error (PermissionDenied) and surfaces the
        // "create ACTIVE_GOAL_STATE.md.lock" context.
        let mut perms = std::fs::metadata(dir.path()).unwrap().permissions();
        perms.set_mode(0o555);
        std::fs::set_permissions(dir.path(), perms).unwrap();
        let err = acquire_active_state_lock(dir.path()).unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("create ACTIVE_GOAL_STATE.md.lock"),
            "unexpected error: {msg}"
        );
        // Restore writability so the tempdir can be cleaned up.
        let mut perms = std::fs::metadata(dir.path()).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(dir.path(), perms).unwrap();
    }
}
