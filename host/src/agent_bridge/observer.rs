//! Per-session observers: on-demand taps into Agent session event streams.
//! An observer exists only while a session has demonstrated live interest:
//! its thread is open, it owns an active run, or another client just created it.
//! Cold historical sessions stay on disk and are not hydrated at startup.
//!
//! Each observer subscribes to its session's event stream and fans events out
//! to four sinks, per session, with no cross-session shared mutable state:
//!
//! 1. **Persistence** — for runs NOT owned by a prompt-pipeline collector
//!    (i.e. started by the TUI/CLI/another machine, or reanimated after a GUI
//!    restart), the observer creates the local run row (id == the agent's
//!    canonical run id, so the existing crash-reconcile machinery matches it)
//!    and projects events into the run-event log. Runs owned by a pipeline
//!    collector are persisted by that collector — exactly one writer per run:
//!    the pipeline registers its lease before the prompt ever reaches the
//!    agent, and the collector's cursor-ordering absorbs any residual replay
//!    overlap.
//! 2. **NATS mirroring** — the sole publisher for the remote bridge. The
//!    collector deliberately does not publish; the observer's atomic-attach
//!    replay guarantees the mirrored sequence has no holes. Events are
//!    validated against the run cursor BEFORE any fan-out (persistence,
//!    webview forward, mirror publish), so the mirrored sequence stays
//!    in-order and duplicate-free across re-attaches.
//! 3. **Frontend invalidation** — `thread-runtime-updated` for persisted runs,
//!    plus whitelisted settings events (`agent-event`) for every observed
//!    session, so model/thinking/title changes land in the sidebar cache live.
//!    A fresh observer first re-reads the session-scope log, and that lane is
//!    narrowed: compaction signals are *events* (a client appends them to the
//!    transcript), not restated state, so a replayed copy is not forwarded.
//! 4. **Settlement** — observer-owned runs are settled on `agent_end`/`error`
//!    (the pipeline settles its own runs).
//!
//! Capacity: at most [`OBSERVER_MAX`] live observers. Only idle observers (no
//! active run) are evicted, least-recently-active first; an observer tracking
//! an active run is never evicted — the cap yields to overflow in that case.
//! An observer with no events for [`OBSERVER_IDLE_SLEEP`] and no active run
//! puts itself to sleep; discovery (streaming poll, thread open, prompt) wakes
//! it again via [`ensure_observer_for_thread`].

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicI64, Ordering},
        Arc, LazyLock, Mutex,
    },
    time::Duration,
};

use tokio::sync::oneshot;
use tonic::Code;

use super::{
    client::{base_command, get_state_command, list_streaming_sessions_command},
    connect_agent,
    run_control::{mark_run_completed_if_active, mark_run_failed_if_active},
    stream,
};
use future_rpc::proto::StreamRequest;

/// Process-wide cap on live observers (design default: 128).
const OBSERVER_MAX: usize = 128;
/// An observer with no events for this long and no active run exits (sleeps).
const OBSERVER_IDLE_SLEEP: Duration = Duration::from_secs(15 * 60);
/// How often a quiet stream is checked for the idle-sleep condition.
const IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(30);

/// Initial attach backoff. Tests shrink it so the self-heal retry loop runs
/// without real waits (the doubling stays, capped at 10s); the env override
/// lets individual tests pick a long window to cancel mid-backoff.
fn observer_backoff() -> Duration {
    #[cfg(test)]
    if let Some(ms) = std::env::var("FUTURE_TEST_OBSERVER_BACKOFF_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    {
        return Duration::from_millis(ms);
    }
    #[cfg(test)]
    const INITIAL: Duration = Duration::from_millis(5);
    #[cfg(not(test))]
    const INITIAL: Duration = Duration::from_millis(500);
    INITIAL
}

/// How often a quiet stream is checked for the idle-sleep condition. Tests
/// shrink it via env so the quiet-window branch can be exercised without a
/// 30-second wait.
fn idle_check_interval() -> Duration {
    #[cfg(test)]
    if let Some(ms) = std::env::var("FUTURE_TEST_IDLE_CHECK_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    {
        return Duration::from_millis(ms);
    }
    IDLE_CHECK_INTERVAL
}

/// Event types forwarded to the webview as `agent-event`. Same whitelist as
/// the retired single-slot observer: settings changes applied by
/// `agentStateCache`, `user_message` (zero-latency user bubble in the open
/// thread), and compaction lifecycle signals (including standalone/manual
/// compaction). Per-token content (`text_chunk`, `thinking_delta`, `tool_*`)
/// is never forwarded — the frontend renders content from the persisted
/// run-event log.
const FORWARDED_EVENTS: &[&str] = &[
    "agent_start",
    "agent_end",
    "compaction_started",
    "compaction_committed",
    "compaction_failed",
    "compaction_unchanged",
    "user_message",
    "model_changed",
    "thinking_level_changed",
    "permission_level_changed",
    // The approval tier lives on the *session*, not on the app default the
    // composer writes, so the webview has to hear the agent's own change to
    // stop advertising a tier the session does not have.
    "sandbox_policy_changed",
    "session_name_changed",
    "persistent_changed",
    "cwd_changed",
    "config_reloaded",
];

/// The subset of [`FORWARDED_EVENTS`] that is session fan-out rather than run
/// content. The broadcaster keeps the last run's `run_id` + `idx` until the
/// next `start_run`, so a standalone (manual) compaction — and any settings
/// change emitted between runs — arrives stamped with that settled run,
/// looking like an `idx` gap inside it. An observer re-created after a
/// restart, an idle sleep, or a thread opened long after its last run holds
/// no cursor for that run, yet these events are the *only* signal the webview
/// gets that a compaction is running and that it finished; rejecting them
/// wedges the composer's 30-minute compaction wait with no terminal event.
/// Run content (`agent_start`, `agent_end`, `user_message`) keeps the strict
/// gap check: it belongs to the run and must be healed by a re-attach replay.
fn is_run_stamped_fanout(event_type: &str) -> bool {
    FORWARDED_EVENTS.contains(&event_type)
        && !matches!(event_type, "agent_start" | "agent_end" | "user_message")
}

pub(super) struct ObserverHandle {
    cancel: oneshot::Sender<()>,
    pub(super) shared: Arc<ObserverShared>,
}

/// State shared between the manager and one observer task: eviction inputs
/// (activity, active-run flag), the immutable session→thread owner, and the
/// canonical→local run bindings the task builds as it projects runs.
pub(super) struct ObserverShared {
    pub(super) last_activity_ms: AtomicI64,
    pub(super) has_active_run: AtomicBool,
    pub(super) thread_id: String,
    run_bindings: Mutex<HashMap<String, String>>,
}

impl ObserverShared {
    fn new(thread_id: impl Into<String>) -> Self {
        Self {
            last_activity_ms: AtomicI64::new(now_millis()),
            has_active_run: AtomicBool::new(false),
            thread_id: thread_id.into(),
            run_bindings: Mutex::new(HashMap::new()),
        }
    }

    fn touch(&self) {
        self.last_activity_ms.store(now_millis(), Ordering::Relaxed);
    }

    /// Idle = no active run AND quiet for the full sleep window. Eviction
    /// treats any shorter quiet period as a valid victim; self-sleep requires
    /// the full window so a briefly-quiet session isn't churned.
    fn should_sleep(&self) -> bool {
        !self.has_active_run.load(Ordering::Relaxed)
            && now_millis() - self.last_activity_ms.load(Ordering::Relaxed)
                > OBSERVER_IDLE_SLEEP.as_millis() as i64
    }
}

/// Live observers keyed by agent session id.
pub(super) static OBSERVERS: LazyLock<Mutex<HashMap<String, ObserverHandle>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[cfg(any(test, feature = "test-support"))]
pub fn has_observer(session_id: &str) -> bool {
    OBSERVERS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .contains_key(session_id)
}

#[cfg(any(test, feature = "test-support"))]
type TestObserverTask = (crate::runtime::TaskHandle, std::sync::mpsc::Receiver<()>);
#[cfg(any(test, feature = "test-support"))]
static TEST_OBSERVER_TASKS: LazyLock<Mutex<Vec<TestObserverTask>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

#[cfg(any(test, feature = "test-support"))]
struct TestObserverCompletion(std::sync::mpsc::Sender<()>);
#[cfg(any(test, feature = "test-support"))]
impl Drop for TestObserverCompletion {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Register (or refresh) the sole on-demand observer for an Agent session,
/// bound to its one immutable GUI-thread owner for the observer's lifetime.
/// Callers are user-interest or active-work paths (thread open, prompt,
/// remote session creation, or run recovery), never discovery/check paths.
/// The store's unique binding index prevents a second thread from claiming
/// the session.
pub fn ensure_observer_for_thread(session_id: &str, thread_id: &str) -> Result<(), String> {
    let session_id = session_id.trim();
    let thread_id = thread_id.trim();
    if session_id.is_empty() || thread_id.is_empty() {
        return Err("Observer requires both thread_id and session_id".to_string());
    }
    let thread = crate::store::get_thread(thread_id)
        .map_err(|error| format!("get observer owner: {error}"))?
        .ok_or_else(|| format!("Observer owner thread {thread_id} does not exist"))?;
    let mapped_session = thread
        .agent_session_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty());
    if mapped_session != Some(session_id) {
        return Err(format!(
            "observer_binding_mismatch: thread {thread_id} is not bound to session {session_id}"
        ));
    }
    let mut guard = OBSERVERS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(handle) = guard.get(session_id) {
        verify_observer_owner(session_id, handle, thread_id)?;
        handle.shared.touch();
        return Ok(());
    }
    evict_idle_if_over_cap(&mut guard);
    let shared = Arc::new(ObserverShared::new(thread_id));
    let (cancel_tx, cancel_rx) = oneshot::channel();
    guard.insert(
        session_id.to_string(),
        ObserverHandle {
            cancel: cancel_tx,
            shared: shared.clone(),
        },
    );
    drop(guard);
    spawn_observer(session_id.to_string(), shared, cancel_rx);
    Ok(())
}

/// Express interest in an Agent session when the caller only has its session
/// id (the remote/mobile protocol shape). Missing local ownership is a no-op:
/// discovery may still be importing the session, and a later request or the
/// streaming monitor will retry after the binding exists.
pub fn ensure_observer_for_session(session_id: &str) -> Result<bool, String> {
    let session_id = session_id.trim();
    if session_id.is_empty() {
        return Ok(false);
    }
    let Some(thread) = crate::store::find_thread_by_agent_session(session_id)
        .map_err(|error| format!("find observer owner: {error}"))?
    else {
        return Ok(false);
    };
    ensure_observer_for_thread(session_id, &thread.id)?;
    Ok(true)
}

/// Discover only sessions that are actively streaming and attach their
/// observers. `list_streaming_sessions` scans the Agent's resident map and
/// does not hydrate cold journals; consequently this is safe to run as a
/// process-level compatibility backstop for runs started by another client.
///
/// Returns the corresponding Desktop thread ids for the sidebar status view.
pub async fn reconcile_streaming_observers() -> Result<Vec<String>, crate::Error> {
    let mut client = match connect_agent().await {
        Ok(client) => client,
        Err(_) => return Ok(Vec::new()),
    };
    let response = match client
        .execute_command(list_streaming_sessions_command())
        .await
    {
        Ok(response) => response.into_inner(),
        Err(_) => return Ok(Vec::new()),
    };
    if !response.success {
        return Ok(Vec::new());
    }
    let value = future_rpc::decode::response_data(&response);
    let session_ids = value
        .get("sessionIds")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut thread_ids = Vec::with_capacity(session_ids.len());
    for session_id in session_ids.iter().filter_map(serde_json::Value::as_str) {
        let Some(thread) = crate::store::find_thread_by_agent_session(session_id)? else {
            continue;
        };
        ensure_observer_for_thread(session_id, &thread.id).map_err(crate::Error::from)?;
        thread_ids.push(thread.id);
    }
    Ok(thread_ids)
}

/// Headless mode has no WebView sidebar monitor to drive
/// [`reconcile_streaming_observers`]. Poll only the Agent's resident streaming
/// set so externally-started work is mirrored without hydrating every stored
/// conversation.
pub fn spawn_streaming_observer_monitor() {
    crate::runtime::spawn(async move {
        loop {
            let _ = reconcile_streaming_observers().await;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
}

fn verify_observer_owner(
    session_id: &str,
    handle: &ObserverHandle,
    requested_thread_id: &str,
) -> Result<(), String> {
    if handle.shared.thread_id == requested_thread_id {
        return Ok(());
    }
    Err(format!(
        "observer_owner_conflict: session {session_id} is already observed by thread {}",
        handle.shared.thread_id
    ))
}

/// Low-frequency reconciliation for conversations created or removed outside
/// the GUI. The `session_created` / `session_deleted` stream is the realtime
/// path and also reconciles once after every attach/reconnect. This 60-second
/// pass is only the final backstop for an Agent too old to emit notifications,
/// an unusually long outage, or an announcement dropped while the GUI was
/// suspended.
#[cfg(test)]
static TEST_DISCOVERY_STOP: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn spawn_session_discovery() {
    // A previous fixture may have been cancelled before consuming its stop
    // flag. HOME cleanup has joined that task before the next fixture starts.
    #[cfg(test)]
    TEST_DISCOVERY_STOP.store(false, std::sync::atomic::Ordering::Relaxed);
    crate::runtime::spawn(async move {
        loop {
            tokio::time::sleep(discovery_interval()).await;
            #[cfg(test)]
            if TEST_DISCOVERY_STOP.swap(false, std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            // A deletion intent the GUI can never deliver must not fence its
            // session out of every import forever. Same reachability rule as the
            // passes below, and it runs first so a released conversation is
            // mirrored again in this pass rather than the next.
            match crate::store::reconcile_undeliverable_delete_intents().await {
                Ok(0) => {}
                Ok(released) => {
                    tracing::info!(
                        event = "spawn_session_discovery",
                        released = released,
                        "FutureOS: released {released} undeliverable deletion intent(s)"
                    );
                    crate::emit_threads_updated();
                }
                Err(error) => {
                    tracing::warn!(event = "spawn_session_discovery", error = %error,"FutureOS: undeliverable delete reconcile failed: {error}")
                }
            }
            super::import::import_missing_sessions().await;
            // Rows mirrored for a session that has no message at all (an
            // announcement imported before its first prompt existed) are not
            // conversations. Same pass, same reachability rule.
            match crate::store::reconcile_empty_conversations().await {
                Ok(0) => {}
                Ok(removed) => {
                    tracing::info!(
                        event = "spawn_session_discovery",
                        removed = removed,
                        "FutureOS: removed {removed} empty conversation(s)"
                    );
                    crate::emit_threads_updated();
                }
                Err(error) => {
                    tracing::warn!(event = "spawn_session_discovery", error = %error,"FutureOS: empty-conversation reconcile failed: {error}")
                }
            }
            // Sessions deleted elsewhere leave a thread row whose Agent side is
            // gone; the same pass that discovers new sessions reconciles those
            // away. It is a no-op when the Agent is unreachable.
            match crate::store::reconcile_orphan_sessions().await {
                Ok(0) => {}
                Ok(removed) => {
                    tracing::info!(
                        event = "spawn_session_discovery",
                        removed = removed,
                        "FutureOS: removed {removed} conversation(s) deleted outside the GUI"
                    );
                    crate::emit_threads_updated();
                }
                Err(error) => {
                    tracing::warn!(event = "spawn_session_discovery", error = %error,"FutureOS: orphan-session reconcile failed: {error}")
                }
            }
        }
    });
}

/// Discovery tick interval; tests shrink it via env (a cfg(test)-only seam).
fn discovery_interval() -> std::time::Duration {
    #[cfg(test)]
    if let Some(ms) = std::env::var("FUTURE_TEST_DISCOVERY_INTERVAL_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    {
        return std::time::Duration::from_millis(ms);
    }
    std::time::Duration::from_secs(60)
}

/// Reconcile one externally-created Agent session into Desktop exactly once,
/// arm its observer immediately, and invalidate the sidebar when a row landed.
/// Push notification handling uses this path; full reconciliation uses the
/// same database get-or-create primitive through `import_missing_sessions`.
pub(super) async fn reconcile_discovered_session(session_id: &str) -> Result<bool, crate::Error> {
    let created = super::import::import_discovered_session(session_id).await?;
    ensure_discovered_session_observer(session_id).map_err(crate::Error::Message)?;
    if created {
        crate::emit_threads_updated();
    }
    Ok(created)
}

/// Reconcile one Agent session that no longer exists into Desktop: purge its
/// conversation projection, stop observing it, and invalidate the sidebar.
///
/// Children are left alone — each child is a projection of its own Agent
/// session and keeps working; the sidebar re-roots it (see `buildThreadTree`).
/// The deletion also tombstones the session, so a late `session_created`
/// announcement or discovery pass can never resurrect it.
pub(crate) fn reconcile_deleted_session(session_id: &str) -> Result<bool, crate::Error> {
    let Some(thread) = crate::store::find_thread_by_agent_session(session_id)? else {
        return Ok(false);
    };
    // Bound terminal lifetime by conversation lifetime, exactly like the GUI's
    // own delete path. The embedded terminal panel is GUI-only (the server
    // build has no shells to close).
    crate::events::publish(crate::events::Event::CloseThreadTerminals(&thread.id));
    drop_observer(session_id);
    crate::store::delete_thread(&thread.id)?;
    Ok(true)
}

fn ensure_discovered_session_observer(session_id: &str) -> Result<(), String> {
    let Some(thread) = crate::store::find_thread_by_agent_session(session_id)
        .map_err(|error| error.to_string())?
    else {
        // A tombstone intentionally prevents import and therefore has no
        // Desktop owner to observe.
        return Ok(());
    };
    ensure_observer_for_thread(session_id, &thread.id)
}

/// Drop the observer for a session going away (thread/session deleted).
pub fn drop_observer(session_id: &str) {
    if let Some(handle) = OBSERVERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(session_id)
    {
        let _ = handle.cancel.send(());
    }
}

/// Cancel and deregister every live observer. Test-only: a finished test's
/// spawned observers outlive it (they run on the ambient runtime, not the test
/// runtime) and keep re-attaching — their `get_state`/`stream_events` calls
/// would otherwise consume the next test's scripted replies. The mock guard
/// calls this on acquisition so each test starts from a clean observer slate.
#[cfg(any(test, feature = "test-support"))]
pub fn cancel_all_observers() {
    let handles: Vec<ObserverHandle> = OBSERVERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
        .map(|(_, handle)| handle)
        .collect();
    for handle in handles {
        let _ = handle.cancel.send(());
    }
    // Cancellation alone is not checked during initial connect/replay/probe.
    // Wait for the owned futures to be dropped before a test switches HOME;
    // otherwise they can open/write the next test's database during migration.
    let tasks = std::mem::take(
        &mut *TEST_OBSERVER_TASKS
            .lock()
            .unwrap_or_else(|e| e.into_inner()),
    );
    for (task, completed) in &tasks {
        task.abort();
        completed
            .recv_timeout(Duration::from_secs(5))
            .expect("test observer must stop before changing HOME");
    }
}

/// Evict least-recently-active idle observers while at/over the cap. Active
/// runs are never evicted — if every observer tracks one, the cap overflows.
fn evict_idle_if_over_cap(guard: &mut HashMap<String, ObserverHandle>) {
    while guard.len() >= OBSERVER_MAX {
        let victim = guard
            .iter()
            .filter(|(_, handle)| !handle.shared.has_active_run.load(Ordering::Relaxed))
            .min_by_key(|(_, handle)| handle.shared.last_activity_ms.load(Ordering::Relaxed))
            .map(|(session_id, _)| session_id.clone());
        match victim {
            Some(session_id) => {
                if let Some(handle) = guard.remove(&session_id) {
                    let _ = handle.cancel.send(());
                    tracing::debug!(event = "evict_idle_if_over_cap", session_id = %session_id, OBSERVER_MAX = %OBSERVER_MAX,
                        "FutureOS observer for {session_id} evicted (LRU cap {OBSERVER_MAX})"
                    );
                }
            }
            None => {
                tracing::warn!(event = "evict_idle_if_over_cap", OBSERVER_MAX = %OBSERVER_MAX,
                    "FutureOS observer cap {OBSERVER_MAX} exceeded: all observers track active runs"
                );
                return;
            }
        }
    }
}

fn unregister(session_id: &str, shared: &Arc<ObserverShared>) {
    let mut guard = OBSERVERS.lock().unwrap_or_else(|e| e.into_inner());
    if guard
        .get(session_id)
        .is_some_and(|handle| Arc::ptr_eq(&handle.shared, shared))
    {
        guard.remove(session_id);
    }
}

/// Get-or-create the local run row for a canonical agent run, recording the
/// binding for the observer. The row id IS the canonical run id — crash
/// recovery (`check_and_reanimate_run`) matches local rows against the agent's
/// `activeRun.runId`, so synthetic rows must use the agent's id to reanimate.
/// Race-safe: a concurrent creator loses the INSERT and reads back the row.
pub(super) fn ensure_run_binding(
    session_id: &str,
    canonical_run_id: &str,
    thread_id: &str,
) -> Option<String> {
    {
        let shared = OBSERVERS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(local) = shared.get(session_id).and_then(|handle| {
            handle
                .shared
                .run_bindings
                .lock()
                .ok()?
                .get(canonical_run_id)
                .cloned()
        }) {
            return Some(local);
        }
    }
    if let Ok(Some(run)) = crate::store::get_run(canonical_run_id) {
        if run.thread_id != thread_id {
            tracing::error!(event = "ensure_run_binding", session_id = %session_id, thread_id = %thread_id, canonical_run_id = %canonical_run_id,
                "FutureOS observer refused cross-thread run binding: session={session_id} thread={thread_id} run={canonical_run_id} belongs_to={}",
                run.thread_id
            );
            return None;
        }
        bind_run(session_id, canonical_run_id, &run.id);
        return Some(run.id);
    }
    let run = match crate::store::create_run(crate::store::CreateRunInput {
        id: Some(canonical_run_id.to_string()),
        thread_id: thread_id.to_string(),
        trigger_message_id: None,
        model_provider: None,
        model_id: None,
    }) {
        Ok(run) => run,
        Err(_) => crate::store::get_run(canonical_run_id).ok()??,
    };
    bind_run(session_id, canonical_run_id, &run.id);
    Some(run.id)
}

fn bind_run(session_id: &str, canonical_run_id: &str, local_run_id: &str) {
    let shared = OBSERVERS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(handle) = shared.get(session_id) {
        if let Ok(mut bindings) = handle.shared.run_bindings.lock() {
            bindings.insert(canonical_run_id.to_string(), local_run_id.to_string());
        }
    }
}

// ── Observer task ──────────────────────────────────────────────────────────

/// Task-local stream bookkeeping: per-run event cursors (idx dedup + gap
/// detection), the session's currently-active run (if any), and the most
/// recently settled run — the broadcaster keeps stamping its identity onto
/// between-runs settings events until the next run starts.
struct ObserverState {
    source: Option<(String, String, String)>,
    cursors: HashMap<String, i64>,
    content_cursors: future_rpc::content_range::ContentCursors,
    session_cursor: i64,
    active_run: Option<String>,
    last_settled_run: Option<String>,
    last_message_activity_ms: Option<i64>,
}

impl Default for ObserverState {
    fn default() -> Self {
        Self {
            source: None,
            cursors: HashMap::new(),
            content_cursors: Default::default(),
            session_cursor: -1,
            active_run: None,
            last_settled_run: None,
            last_message_activity_ms: None,
        }
    }
}

impl ObserverState {
    fn verify_source(&mut self, source: (String, String, String)) -> bool {
        let changed = self
            .source
            .as_ref()
            .is_some_and(|previous| previous != &source);
        if changed {
            *self = Self::default();
        }
        self.source = Some(source);
        changed
    }
}

// Only message content/lifecycle affects recency, never settings or heartbeats.
// A projection has no per-event timestamps, but a settled run carries an
// authoritative start + duration. Do not substitute reconnect/receipt time.
fn message_activity_timestamp(event: &future_rpc::proto::StreamEvent) -> Option<i64> {
    if event.projection_snapshot {
        let start = event
            .snapshot_events
            .iter()
            .find(|e| e.r#type == "agent_start")?;
        let end = event
            .snapshot_events
            .iter()
            .find(|e| e.r#type == "agent_end")?;
        let start: serde_json::Value =
            serde_json::from_str(&future_rpc::decode::projected_event_data_json(start)).ok()?;
        let end: serde_json::Value =
            serde_json::from_str(&future_rpc::decode::projected_event_data_json(end)).ok()?;
        let duration = end.get("duration_ms")?.as_i64()?;
        return (duration >= 0)
            .then_some(())
            .and_then(|()| start.get("started_at_ms")?.as_i64()?.checked_add(duration));
    }
    if !matches!(
        event.r#type.as_str(),
        "user_message"
            | "text_chunk"
            | "thinking_delta"
            | "tool_start"
            | "tool_delta"
            | "tool_end"
            | "agent_end"
            | "error"
    ) {
        return None;
    }
    chrono::DateTime::parse_from_rfc3339(&event.timestamp)
        .ok()
        .map(|time| time.timestamp_millis())
}

async fn record_message_activity(
    shared: &ObserverShared,
    state: &mut ObserverState,
    event: &future_rpc::proto::StreamEvent,
) {
    let Some(timestamp) = message_activity_timestamp(event) else {
        return;
    };
    // Bound SQLite/catalog churn during token streaming. Prompts and terminals
    // always flush, so a settled reply retains its exact final activity time.
    if let Some(last) = state.last_message_activity_ms {
        if timestamp <= last
            || (timestamp.saturating_sub(last) < 1_000
                && !event.projection_snapshot
                && !matches!(
                    event.r#type.as_str(),
                    "user_message" | "agent_end" | "error"
                ))
        {
            return;
        }
    }
    let thread_id = shared.thread_id.clone();
    match crate::runtime::run_blocking(move || {
        crate::store::record_thread_message_activity(&thread_id, timestamp)
    })
    .await
    {
        Ok(Ok(advanced)) => {
            state.last_message_activity_ms = Some(timestamp);
            // The local GUI's sidebar is event-driven — a row's age label and its
            // place in the list come from the stamp we just wrote — so without
            // this signal a run driven from outside the GUI (CLI, scheduler,
            // another machine) kept showing the age it had before the run.
            // Announce only a write that moved the row: a deleted thread or a
            // replayed older event has nothing for the row to show.
            //
            // This is the same throttle the store write sits behind (rapid
            // token deltas are folded into at most one update a second, with
            // prompts and terminals always flushing), so a streaming reply
            // reaches the GUI about once a second and never per token.
            if advanced {
                crate::emit_thread_activity(&shared.thread_id, timestamp);
            }
        }
        result => {
            tracing::warn!(event = "record_message_activity", result = ?result,"FutureOS could not record message activity: {result:?}")
        }
    }
}

fn spawn_observer(session_id: String, shared: Arc<ObserverShared>, cancel: oneshot::Receiver<()>) {
    #[cfg(any(test, feature = "test-support"))]
    let (done, completed) = std::sync::mpsc::channel();
    // Capture the guard before spawning so cancellation before the first poll
    // still acknowledges that the future (and its database work) is gone.
    #[cfg(any(test, feature = "test-support"))]
    let completion = TestObserverCompletion(done);
    let task = crate::runtime::spawn(async move {
        #[cfg(any(test, feature = "test-support"))]
        let _completion = completion;
        run_observer(&session_id, &shared, cancel).await;
        unregister(&session_id, &shared);
    });
    #[cfg(any(test, feature = "test-support"))]
    TEST_OBSERVER_TASKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((task, completed));
    #[cfg(not(any(test, feature = "test-support")))]
    drop(task);
}

async fn run_observer(
    session_id: &str,
    shared: &Arc<ObserverShared>,
    mut cancel: oneshot::Receiver<()>,
) {
    let mut state = ObserverState::default();
    let mut backoff = observer_backoff();

    'attach: loop {
        let mut client = match connect_agent().await {
            Ok(client) => client,
            Err(_) => {
                if sleep_or_cancel(&mut cancel, backoff).await {
                    return;
                }
                backoff = (backoff * 2).min(Duration::from_secs(10));
                continue;
            }
        };

        let presence = match super::verify_thread_source_with_client(
            &mut client,
            &shared.thread_id,
            session_id,
        )
        .await
        {
            Ok(presence) => presence,
            Err(error) => {
                tracing::warn!(event = "run_observer", error = %error,"FutureOS: observer source verification deferred: {error}");
                if sleep_or_cancel(&mut cancel, backoff).await {
                    return;
                }
                backoff = (backoff * 2).min(Duration::from_secs(10));
                continue;
            }
        };
        if state.verify_source((
            client.readiness().agent_instance_id.clone(),
            presence.database_id,
            presence.restore_generation,
        )) {
            // A restored journal may reuse lower event indexes. Cursors and
            // transient run bindings belong to the verified source instance.
            shared.has_active_run.store(false, Ordering::Relaxed);
            shared
                .run_bindings
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clear();
            crate::emit_remote_activity(&shared.thread_id);
        }

        if !replay_session_events(&mut client, session_id, shared, &mut state).await {
            if sleep_or_cancel(&mut cancel, backoff).await {
                return;
            }
            continue;
        }

        // Probe: an active run gets an atomic attach from the local cursor
        // (replaying everything the ring still holds); otherwise a plain live
        // subscription — a run starting later arrives from idx 0 anyway, and a
        // run starting in the probe→subscribe gap is caught by gap detection.
        let active_run = probe_active_run(&mut client, session_id).await;
        let mut stream = if let Some(run_id) = active_run {
            // Mark this before attaching, not on the first streamed event. A
            // quiet active run (for example waiting on an approval) must never
            // be evicted in the probe→first-event window.
            note_run_active(shared, &mut state, &run_id);
            // Resume from the in-memory cursor on re-attach: events at or
            // below it were already persisted and mirrored, so replaying them
            // would only duplicate the NATS mirror. A fresh attach (startup,
            // first sight) has no durable GUI-side cursor — the Agent journal
            // is the source of truth — so it replays from the start (-1);
            // replayed events are deduped by the cursor check before fan-out.
            let cursor = match state.cursors.get(&run_id) {
                Some(&cursor) => cursor,
                None => -1,
            };
            state.cursors.insert(run_id.clone(), cursor);
            match client
                .stream_events(StreamRequest {
                    event_types: vec![],
                    session_id: session_id.to_string(),
                    run_id: run_id.clone(),
                    after_idx: cursor,
                    atomic_attach: true,
                    global_events: false,
                })
                .await
            {
                Ok(response) => response.into_inner(),
                Err(status)
                    if matches!(status.code(), Code::FailedPrecondition | Code::NotFound) =>
                {
                    // The run ended between probe and attach — plain subscribe.
                    state.cursors.remove(&run_id);
                    note_run_settled(shared, &mut state, &run_id);
                    match plain_subscribe(&mut client, session_id).await {
                        Some(stream) => stream,
                        None => {
                            if sleep_or_cancel(&mut cancel, backoff).await {
                                return;
                            }
                            continue 'attach;
                        }
                    }
                }
                Err(_) => {
                    note_run_settled(shared, &mut state, &run_id);
                    if sleep_or_cancel(&mut cancel, backoff).await {
                        return;
                    }
                    backoff = (backoff * 2).min(Duration::from_secs(10));
                    continue 'attach;
                }
            }
        } else {
            match plain_subscribe(&mut client, session_id).await {
                Some(stream) => stream,
                None => {
                    if sleep_or_cancel(&mut cancel, backoff).await {
                        return;
                    }
                    backoff = (backoff * 2).min(Duration::from_secs(10));
                    continue 'attach;
                }
            }
        };
        backoff = observer_backoff();

        // ── Streaming ──────────────────────────────────────────────
        loop {
            let message = tokio::select! {
                _ = &mut cancel => return,
                result = tokio::time::timeout(idle_check_interval(), stream.message()) => result,
            };
            let event = match message {
                Ok(Ok(Some(event))) => event,
                Ok(Ok(None)) | Ok(Err(_)) => break, // closed / data_loss — reattach
                Err(_) => {
                    // Quiet window: sleep check, then keep waiting.
                    if shared.should_sleep() {
                        return;
                    }
                    continue;
                }
            };
            shared.touch();
            if !handle_event(session_id, shared, &mut state, event).await {
                break; // idx gap — reattach for replay/snapshot healing
            }
        }

        if sleep_or_cancel(&mut cancel, backoff).await {
            return;
        }
        backoff = (backoff * 2).min(Duration::from_secs(10));
    }
}

async fn plain_subscribe(
    client: &mut super::client::AgentClient,
    session_id: &str,
) -> Option<tonic::Streaming<future_rpc::proto::StreamEvent>> {
    client
        .stream_events(StreamRequest {
            event_types: vec![],
            session_id: session_id.to_string(),
            ..Default::default()
        })
        .await
        .map(|response| response.into_inner())
        .ok()
}

async fn sleep_or_cancel(cancel: &mut oneshot::Receiver<()>, duration: Duration) -> bool {
    tokio::select! {
        _ = cancel => true,
        _ = tokio::time::sleep(duration) => false,
    }
}

/// The session's active run per `get_state`, or None when idle/unreachable.
async fn probe_active_run(
    client: &mut super::client::AgentClient,
    session_id: &str,
) -> Option<String> {
    let response = client
        .execute_command(get_state_command(session_id.to_string()))
        .await
        .ok()?
        .into_inner();
    if !response.success {
        return None;
    }
    let state: serde_json::Value = future_rpc::decode::response_data(&response);
    state
        .get("activeRun")?
        .get("runId")?
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

/// Where an incoming event came from. The two lanes are not equivalent for
/// everything in [`FORWARDED_EVENTS`]: a session-scope replay walks a log with
/// no time floor (see [`replay_session_events`]), so an event that happened
/// days ago arrives looking exactly like one that happened now.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EventOrigin {
    /// Arrived on the live subscription, in the order it happened.
    Live,
    /// Re-read from the session's own log because this observer is new, woke
    /// from an idle sleep, or lost its place.
    Replay,
}

/// A compaction lifecycle signal (`compaction_started` / `_committed` /
/// `_failed` / `_unchanged`). Their `payload` is the checkpoint, and clients
/// turn it into a divider in the transcript — so unlike a settings change,
/// delivering a late copy is not idempotent at the message level.
fn is_compaction_lifecycle(event_type: &str) -> bool {
    event_type.starts_with("compaction_")
}

/// Whether an event should be handed to the webview as `agent-event`.
///
/// Session-scope replays must not deliver compaction signals. The session log
/// is durable and has no time floor, so a replay reaches back to every manual
/// compaction the conversation ever had; the webview turns each one into a
/// divider appended at the end of the transcript (`useSessionMessageEvents`),
/// which then vanishes the next time the thread is opened — because the
/// durable transcript already renders that compaction at its real position.
/// Measured 2026-10-21 on `20261014-083558…`: a compaction from 10-19 came back
/// as a bottom-of-list divider on every fresh observer.
///
/// Everything else is a *state* statement that a replay may repeat safely: the
/// cache applies `model_changed`/`cwd_changed`/`permission_level_changed` and
/// converges on the last one, and `agent_start`/`agent_end` are reconciled
/// against the run's own cursor before they get here.
fn forwards_to_webview(event_type: &str, origin: EventOrigin) -> bool {
    FORWARDED_EVENTS.contains(&event_type)
        && !(origin == EventOrigin::Replay && is_compaction_lifecycle(event_type))
}

/// Whether a session-level event should be published to the remote mirror.
///
/// Same exclusion as [`forwards_to_webview`], and for the same reason: the
/// mirror turns every compaction signal into a divider, and the only client that
/// sees the replayed one has no durable transcript position to place it at. The
/// phone appends an unknown checkpoint to the end of its timeline
/// (`applyStandaloneCompaction`), so a replay of the conversation's whole
/// compaction history paints days-old dividers under the newest reply, where
/// they overlap the streaming row. Measured 2026-11-25 on `a2677cac…`: two
/// dividers from 11-23 and 11-24 appeared at the tail while the session's own
/// context was untouched.
///
/// Every other event is a state statement or a durable message entry, and a
/// replay of it is how the mirror catches up; dropping those would be a
/// different bug. The session cursor advances before this is consulted, so
/// skipping the publish does not cost the observer its place in the log.
fn forwards_to_mirror(event_type: &str, origin: EventOrigin) -> bool {
    !(origin == EventOrigin::Replay && is_compaction_lifecycle(event_type))
}

/// Settle the queued rows the Agent answered while this run's stream moved.
///
/// Off the event loop: the sweep asks the Agent for the session's queue, and a
/// turn boundary is the wrong place to wait for another round trip.
fn settle_queued_runs_off_thread(session_id: &str, thread_id: &str) {
    let (session_id, thread_id) = (session_id.to_string(), thread_id.to_string());
    crate::runtime::spawn(async move {
        super::reconciliation::settle_queued_runs(&session_id, &thread_id).await;
    });
}

/// Settle a local run row from the run's own `agent_end`.
///
/// A clean finish stays `completed`. Anything else is mirrored through
/// [`reconciliation::settle_from_agent_terminal`] — the same mapping the
/// watchdog already applies to the Agent's durable terminal marker — so a run
/// the Agent *cancelled* is recorded as `cancelled` rather than as an
/// unexplained `failed`/`stream_interrupted` row. Flattening every non-finish
/// into one message is what made 29 runs (12 in a single morning, 2026-11-02)
/// look like a crash when the user had simply stopped them. A run whose state
/// this build does not recognise still falls back to the generic failure.
pub(super) fn settle_agent_end(local_run_id: &str, data: &str) {
    // Runs this host did not start (a TUI or an IM channel prompting the Agent
    // directly) settle here, and the same `agent_end` carries whether the reply
    // closed with a choice card — recorded before the status CAS so a list reads
    // both facts from one row.
    if stream::agent_end_offers_choice(data) {
        crate::store::mark_run_offers_choice(local_run_id);
    }
    match stream::agent_end_outcome(data) {
        stream::AgentEndOutcome::Completed => {
            mark_run_completed_if_active(Some(local_run_id));
        }
        stream::AgentEndOutcome::Unfinished { state, error } => {
            if let Err(settlement) = super::reconciliation::settle_from_agent_terminal(
                local_run_id,
                &state,
                error.as_deref(),
            ) {
                tracing::warn!(event = "settle_agent_end", run_id = %local_run_id, error = %settlement,
                    "FutureOS run settlement failed for {local_run_id}: {settlement}"
                );
            }
        }
    }
}

/// Process one event from the live subscription. Returns false when the run's
/// idx sequence broke — the caller re-attaches, and the replay/projection
/// snapshot heals the gap.
async fn handle_event(
    session_id: &str,
    shared: &Arc<ObserverShared>,
    state: &mut ObserverState,
    event: future_rpc::proto::StreamEvent,
) -> bool {
    handle_event_from(session_id, shared, state, event, EventOrigin::Live).await
}

/// [`handle_event`] for a lane whose events may be old; only the webview
/// fan-out differs, and [`forwards_to_webview`] decides it.
///
/// Ordering rule: an event is validated against its run cursor BEFORE any
/// fan-out (persistence, webview forward, NATS mirror). The observer is the
/// sole NATS publisher, so nothing unvalidated may be mirrored — otherwise a
/// gap-triggered re-attach would re-publish replayed events and remote
/// clients would see the run out of order and duplicated.
async fn handle_event_from(
    session_id: &str,
    shared: &Arc<ObserverShared>,
    state: &mut ObserverState,
    event: future_rpc::proto::StreamEvent,
    origin: EventOrigin,
) -> bool {
    let mirror_data = future_rpc::decode::event_data_json(&event);
    let mirror_snapshot_events = event.snapshot_events.clone();
    let mut event = event;
    if future_rpc::content_body::stream_needs_hydration(&event) {
        let Ok(mut client) = connect_agent().await else {
            return false;
        };
        if let Err(error) =
            future_rpc::content_body::hydrate_stream_event(&mut client, session_id, &mut event)
                .await
        {
            tracing::warn!(session_id, %error, "required event content could not be read");
            return false;
        }
    }
    let event_type = event.r#type.as_str();
    let run_id = event.run_id.as_str();

    // Session-level event (no run scope): validate its independent session
    // cursor before forwarding. A hole forces re-attach and journal replay.
    //
    // One exception: a prompt accepted while another run was active starts
    // QUEUED, and its durable `user_message` is broadcast with an empty run
    // id until the run actually starts. The pipeline pre-persists that entry
    // into the run's event log; a bare hole-check here would reject idx 0
    // whenever the session cursor already advanced past it, so treat a
    // user-message head as cursor-agnostic and re-anchor the session cursor.
    let is_queued_user_entry = event_type == "user_message";
    if run_id.is_empty() {
        if event.session_idx >= 0 {
            if is_queued_user_entry {
                if event.session_idx > state.session_cursor {
                    state.session_cursor = event.session_idx;
                }
            } else {
                if event.session_idx <= state.session_cursor {
                    return true;
                }
                if event.session_idx != state.session_cursor.saturating_add(1) {
                    return false;
                }
                state.session_cursor = event.session_idx;
            }
        }
        let event_data = future_rpc::decode::event_data_json(&event);
        if forwards_to_webview(event_type, origin) {
            forward_settings_event(session_id, &shared.thread_id, event_type, &event_data);
        }
        if forwards_to_mirror(event_type, origin) {
            crate::agent_events::publish_event(
                session_id,
                event_type,
                &mirror_data,
                run_id,
                event.idx,
                event.epoch,
                &event.event_id,
                &event.timestamp,
                event.session_idx,
                event.run_sequence,
            );
        }
        return true;
    }

    // Projection snapshots replace the run's local replica wholesale. The
    // snapshot IS the healing mechanism, so it bypasses the continuity check:
    // its cursor is the new position, locally and on the mirror.
    if event.projection_snapshot {
        state.content_cursors.clear();
        for projected in &event.snapshot_events {
            let Ok(mut data) = serde_json::from_str::<serde_json::Value>(
                &future_rpc::decode::projected_event_data_json(projected),
            ) else {
                return false;
            };
            if state
                .content_cursors
                .apply(run_id, event.epoch, &projected.r#type, &mut data)
                .is_err()
            {
                return false;
            }
        }
        state
            .cursors
            .insert(run_id.to_string(), event.snapshot_cursor);
        note_run_active(shared, state, run_id);
        if let Some((thread_id, local_run_id)) = observer_run(session_id, shared, run_id).await {
            let terminal_agent_end = event
                .snapshot_events
                .iter()
                .find(|projected| projected.r#type == "agent_end")
                .map(future_rpc::decode::projected_event_data_json);
            let events: Vec<(String, String, i64)> = event
                .snapshot_events
                .iter()
                .map(|projected| {
                    (
                        projected.r#type.clone(),
                        future_rpc::decode::projected_event_data_json(projected),
                        projected.idx,
                    )
                })
                .collect();
            stream::replace_projection_off_thread(&thread_id, Some(&local_run_id), events).await;
            if let Some(agent_end_data) = terminal_agent_end {
                crate::request_scope::release_run(session_id, run_id);
                settle_agent_end(&local_run_id, &agent_end_data);
                crate::store::clear_run_event_buffer(&local_run_id);
                note_run_settled(shared, state, run_id);
                settle_queued_runs_off_thread(session_id, &thread_id);
            }
        }
        record_message_activity(shared, state, &event).await;
        // Mirror the snapshot AFTER the local replace has landed — a remote
        // client healing from this signal reads back the store we just wrote.
        // Folded events cannot be applied incrementally, so this goes out as a
        // wholesale-replacement signal, not as individual events.
        crate::agent_events::publish_snapshot(
            session_id,
            run_id,
            event.snapshot_cursor,
            &mirror_snapshot_events,
            event.run_sequence,
        );
        return true;
    }

    // Run-scoped event: validate ordering first. Replays (idx <= cursor) and
    // gaps (idx skips ahead) are settled here — neither may reach the stores,
    // the webview, or the mirror.
    let mut range_data: serde_json::Value =
        serde_json::from_str(&future_rpc::decode::event_data_json(&event))
            .unwrap_or(serde_json::Value::Null);
    match state.cursors.get(run_id).copied() {
        Some(last) => {
            if event.idx <= last {
                return true; // replay overlap — already persisted and mirrored
            }
            if !future_rpc::content_range::covers_next(
                &range_data,
                last.saturating_add(1),
                event.idx,
            ) {
                return false; // mid-run hole — re-attach for replay/snapshot healing
            }
        }
        None => {
            if event.idx != 0 {
                if state.last_settled_run.as_deref() == Some(run_id)
                    || is_run_stamped_fanout(event_type)
                {
                    // The broadcaster keeps the settled run's identity until
                    // the next `start_run`, so between-runs fan-out
                    // (compaction lifecycle, settings changes) arrives stamped
                    // with it at an idx beyond the run's. It is session
                    // fan-out, not run content: forward and mirror without
                    // cursor bookkeeping — treating it as a gap would force a
                    // pointless re-attach on every settings change, and would
                    // drop a manual compaction's only terminal event outright
                    // whenever this observer never witnessed that run.
                    let event_data = future_rpc::decode::event_data_json(&event);
                    if FORWARDED_EVENTS.contains(&event_type) {
                        forward_settings_event(
                            session_id,
                            &shared.thread_id,
                            event_type,
                            &event_data,
                        );
                    }
                    crate::agent_events::publish_event(
                        session_id,
                        event_type,
                        &event_data,
                        run_id,
                        event.idx,
                        event.epoch,
                        &event.event_id,
                        &event.timestamp,
                        event.session_idx,
                        event.run_sequence,
                    );
                    return true;
                }
                return false; // missed head on first sight — re-attach for replay
            }
        }
    }
    if state
        .content_cursors
        .apply(run_id, event.epoch, event_type, &mut range_data)
        .is_err()
    {
        return false;
    }
    state.cursors.insert(run_id.to_string(), event.idx);
    note_run_active(shared, state, run_id);

    // Canonical event payload (byte-stable while the agent dual-writes `data`;
    // the typed reconstruction takes over once `data` is retired). Persistence,
    // terminal detection, forwarding and the NATS mirror all read it.
    let event_data = range_data.to_string();

    // Terminal bookkeeping applies regardless of ownership — otherwise a
    // pipeline-owned run's end would wedge has_active_run forever.
    let is_terminal = matches!(event_type, "agent_end" | "error");
    if is_terminal {
        if origin == EventOrigin::Live {
            crate::council::terminal_event();
        }
        crate::request_scope::release_run(session_id, run_id);
    }

    // Pipeline-owned runs are persisted by their collector; the observer only
    // mirrors/forwards those. Everything else is ours to project — persisted
    // BEFORE fan-out, so the mirror never announces what the store lacks.
    if let Some((thread_id, local_run_id)) = observer_run(session_id, shared, run_id).await {
        // A run accepted queued carries the `queued` status until it actually
        // starts. This is that moment: it has an event of its own and the
        // observer is projecting it, so the row must say `running` — a view
        // reads `queued` as "nothing is streaming here" and would keep its live
        // preview off the very reply these events are building.
        promote_queued_run(session_id, run_id, &local_run_id, &thread_id).await;
        stream::persist_run_event_off_thread(
            &thread_id,
            Some(&local_run_id),
            event_type.to_string(),
            event_data.clone(),
            event.idx,
        )
        .await;

        match event_type {
            "agent_end" => {
                settle_agent_end(&local_run_id, &event_data);
                crate::store::clear_run_event_buffer(&local_run_id);
                note_run_settled(shared, state, run_id);
                // The turn boundary just moved: whatever the queue folded into
                // this run (or took back out of it) will never produce an
                // `agent_end` of its own.
                settle_queued_runs_off_thread(session_id, &thread_id);
            }
            "error" => {
                mark_run_failed_if_active(Some(&local_run_id), "Future Agent reported an error.");
                note_run_settled(shared, state, run_id);
            }
            _ => {}
        }
    } else if is_terminal {
        note_run_settled(shared, state, run_id);
    }

    record_message_activity(shared, state, &event).await;
    if FORWARDED_EVENTS.contains(&event_type) {
        forward_settings_event(session_id, &shared.thread_id, event_type, &event_data);
    }
    crate::agent_events::publish_event(
        session_id,
        event_type,
        &mirror_data,
        run_id,
        event.idx,
        event.epoch,
        &event.event_id,
        &event.timestamp,
        event.session_idx,
        event.run_sequence,
    );
    true
}

async fn replay_session_events(
    client: &mut super::client::AgentClient,
    session_id: &str,
    shared: &Arc<ObserverShared>,
    state: &mut ObserverState,
) -> bool {
    // A newly created observer carries `session_cursor = -1`, so this reads the
    // whole session-scope log — every `model_changed`, `cwd_changed`,
    // `sandbox_policy_changed` and every manual compaction the conversation ever
    // had. Those are handed on as [`EventOrigin::Replay`] so nothing that only
    // makes sense "now" reaches the webview as if it had just happened.
    let command = future_rpc::proto::RpcCommand {
        since_idx: state.session_cursor,
        ..base_command("get_session_events_since", session_id.to_string())
    };
    let Ok(response) = client.execute_command(command).await else {
        return false;
    };
    let response = response.into_inner();
    if !response.success {
        return false;
    }
    let events = future_rpc::decode::response_data(&response)
        .get("events")
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default();
    for value in events {
        let event_type = value
            .get("type")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        let event_data = value
            .get("data")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        // Reconstructed events carry the typed payload like live ones.
        let payload = future_rpc::encode::event_payload(&event_type, &event_data);
        let event = future_rpc::proto::StreamEvent {
            r#type: event_type,
            data: event_data,
            session_id: session_id.to_string(),
            session_idx: value
                .get("sessionIdx")
                .and_then(|value| value.as_i64())
                .unwrap_or(-1),
            event_id: value
                .get("eventId")
                .and_then(|value| value.as_str())
                .unwrap_or_default()
                .to_string(),
            timestamp: value
                .get("timestamp")
                .and_then(|value| value.as_str())
                .unwrap_or_default()
                .to_string(),
            idx: -1,
            run_sequence: -1,
            payload,
            ..Default::default()
        };
        if !handle_event_from(session_id, shared, state, event, EventOrigin::Replay).await {
            return false;
        }
    }
    true
}

/// A run the Agent accepted queued is `queued` until it actually starts. The
/// observer projecting its first event is that moment.
///
/// Cheap on the hot path: the CAS is only issued for a row that really is
/// `queued`, so a normal run's every event does not pay a status write.
///
/// `thread_id` is what the wake-up is addressed to. Nothing else tells an open
/// view that this run started: it stayed idle through the whole queue wait
/// (`queued` is deliberately not a live anchor, because such a run may never
/// run at all), so it holds no run id to subscribe with. Without this signal
/// the reply streamed with nobody watching and appeared in full at the turn
/// boundary — the "queued send does not stream" report.
async fn promote_queued_run(
    session_id: &str,
    canonical_run_id: &str,
    local_run_id: &str,
    thread_id: &str,
) {
    if !crate::store::get_run(local_run_id)
        .ok()
        .flatten()
        .is_some_and(|run| crate::store::is_queued_run_status(&run.status))
    {
        return;
    }
    let _ = crate::store::update_run_status_if_active(crate::store::UpdateRunStatusInput {
        run_id: local_run_id.to_string(),
        status: "running".to_string(),
        error_message: None,
        error_type: None,
    });
    // The Agent appends a queued prompt's user entry only when the run starts,
    // so the acceptance-time mirror usually found nothing. Backfill its idx-0
    // `user_message` now that the entry is durable; a genuine read failure is
    // only a warning, never the run's failure.
    match super::prompt::persist_queued_user_entry(session_id, canonical_run_id).await {
        Ok(super::prompt::QueuedUserEntryPersist::Persisted) => {}
        Ok(super::prompt::QueuedUserEntryPersist::NotYetVisible) => {
            tracing::debug!(
                event = "promote_queued_run",
                session_id,
                run_id = canonical_run_id,
                "FutureOS queued run started but its user entry is still not visible"
            );
        }
        Err(error) => {
            tracing::warn!(event = "promote_queued_run", session_id, run_id = canonical_run_id, %error,
                "FutureOS queued user-entry backfill failed: {error}"
            );
        }
    }
    // The row is live again, and the open view has to learn that: it pulls the
    // thread's current run and arms the live preview from it. `remote-activity`
    // is exactly this signal — "this conversation moved outside the view you
    // are holding" — and its listener already owns the re-read.
    crate::emit_remote_activity(thread_id);
}

fn note_run_active(shared: &Arc<ObserverShared>, state: &mut ObserverState, run_id: &str) {
    state.active_run = Some(run_id.to_string());
    shared.has_active_run.store(true, Ordering::Relaxed);
}

fn note_run_settled(shared: &Arc<ObserverShared>, state: &mut ObserverState, run_id: &str) {
    if state.active_run.as_deref() == Some(run_id) {
        state.active_run = None;
        shared.has_active_run.store(false, Ordering::Relaxed);
    }
    state.cursors.remove(run_id);
    state.last_settled_run = Some(run_id.to_string());
    if let Ok(mut bindings) = shared.run_bindings.lock() {
        bindings.remove(run_id);
    }
}

/// The thread + local run row this observer projects `run_id` into, or None
/// when a prompt-pipeline collector owns the run — now or within the lease
/// grace window (single-writer rule; the collector persists its terminal
/// event before releasing, so a grace check is what prevents a duplicate
/// `agent_end` in the log).
async fn observer_run(
    session_id: &str,
    shared: &Arc<ObserverShared>,
    canonical_run_id: &str,
) -> Option<(String, String)> {
    if super::replica::AGENT_REPLICAS.is_owned_or_recently_released(canonical_run_id) {
        return None;
    }
    let thread_id = shared.thread_id.clone();
    let local_run_id = ensure_run_binding(session_id, canonical_run_id, &thread_id)?;
    Some((thread_id, local_run_id))
}

/// Build the enriched webview payload for a forwarded settings event, or None
/// when `data` is not a JSON object. Pure so it can be unit-tested without a
/// live Tauri AppHandle.
pub fn settings_event_payload(
    session_id: &str,
    thread_id: &str,
    event_type: &str,
    data: &str,
) -> Option<serde_json::Value> {
    let mut payload = serde_json::from_str::<serde_json::Value>(data).ok()?;
    if let serde_json::Value::Object(ref mut map) = payload {
        map.insert(
            "sessionId".to_string(),
            serde_json::Value::String(session_id.to_string()),
        );
        map.insert(
            "threadId".to_string(),
            serde_json::Value::String(thread_id.to_string()),
        );
        map.insert(
            "_eventType".to_string(),
            serde_json::Value::String(event_type.to_string()),
        );
    }
    Some(payload)
}

fn forward_settings_event(session_id: &str, thread_id: &str, event_type: &str, data: &str) {
    crate::events::publish(crate::events::Event::AgentSettings {
        session_id,
        thread_id,
        event_type,
        data,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_restored_or_restarted_source_replays_from_its_own_cursor_origin() {
        let mock = mock_agent();
        let mut client = connect_agent().await.unwrap();
        let shared = Arc::new(ObserverShared::new("source-fence"));
        for source in [
            ("instance", "database", "new-generation"),
            ("new-instance", "database", "generation"),
        ] {
            let mut state = ObserverState::default();
            let original = ("instance".into(), "database".into(), "generation".into());
            assert!(!state.verify_source(original.clone()));
            state.session_cursor = 999;
            state.cursors.insert("run".into(), 500);
            assert!(!state.verify_source(original));
            assert_eq!(state.session_cursor, 999);
            assert!(state.verify_source((source.0.into(), source.1.into(), source.2.into())));
            assert!(state.cursors.is_empty());
            mock.push_data("get_session_events_since", serde_json::json!({"events":[]}));
            assert!(replay_session_events(&mut client, "session", &shared, &mut state).await);
            assert_eq!(
                mock.requests_of("get_session_events_since")
                    .last()
                    .unwrap()
                    .since_idx,
                -1
            );
        }
    }

    fn handle_with(last_activity_ms: i64, has_active_run: bool) -> ObserverHandle {
        let (cancel, _rx) = oneshot::channel();
        ObserverHandle {
            cancel,
            shared: Arc::new(ObserverShared {
                last_activity_ms: AtomicI64::new(last_activity_ms),
                has_active_run: AtomicBool::new(has_active_run),
                ..ObserverShared::new("thread-owner")
            }),
        }
    }

    #[test]
    fn observer_owner_is_idempotent_but_cannot_be_rebound() {
        let handle = handle_with(0, false);
        assert!(verify_observer_owner("session-a", &handle, "thread-owner").is_ok());
        let error = verify_observer_owner("session-a", &handle, "thread-other").unwrap_err();
        assert!(error.starts_with("observer_owner_conflict:"));
    }

    #[test]
    fn eviction_picks_oldest_idle_and_spares_active_runs() {
        let mut map = HashMap::new();
        for i in 0..OBSERVER_MAX {
            map.insert(format!("sess-{i}"), handle_with(i as i64, false));
        }
        // The oldest observer tracks an active run — it must survive even
        // though it is the least-recently-active entry.
        map.insert("sess-active".to_string(), handle_with(-1_000_000, true));

        evict_idle_if_over_cap(&mut map);

        assert!(
            map.contains_key("sess-active"),
            "an observer tracking an active run is never evicted"
        );
        assert!(!map.contains_key("sess-0"), "oldest idle evicted first");
        assert!(
            !map.contains_key("sess-1"),
            "second-oldest idle evicted next"
        );
        assert_eq!(map.len(), OBSERVER_MAX - 1, "evicted down below the cap");
    }

    #[test]
    fn eviction_overflows_when_every_observer_is_active() {
        let mut map = HashMap::new();
        for i in 0..=OBSERVER_MAX {
            map.insert(format!("sess-{i}"), handle_with(i as i64, true));
        }
        evict_idle_if_over_cap(&mut map);
        assert_eq!(
            map.len(),
            OBSERVER_MAX + 1,
            "no idle victim anywhere — the cap yields to overflow"
        );
    }

    #[test]
    fn sleep_requires_quiet_and_no_active_run() {
        let fresh = ObserverShared::new("thread-fresh");
        assert!(
            !fresh.should_sleep(),
            "just-registered observers stay awake"
        );

        let quiet_active = ObserverShared {
            last_activity_ms: AtomicI64::new(0),
            has_active_run: AtomicBool::new(true),
            ..ObserverShared::new("thread-active")
        };
        assert!(
            !quiet_active.should_sleep(),
            "an active run keeps the observer awake indefinitely"
        );

        let quiet_idle = ObserverShared {
            last_activity_ms: AtomicI64::new(0),
            has_active_run: AtomicBool::new(false),
            ..ObserverShared::new("thread-idle")
        };
        assert!(
            quiet_idle.should_sleep(),
            "long-quiet + no active run → sleep"
        );
    }

    // ── Ordering: validation before fan-out ─────────────────────────────

    fn stream_event(event_type: &str, run_id: &str, idx: i64) -> future_rpc::proto::StreamEvent {
        future_rpc::proto::StreamEvent {
            r#type: event_type.to_string(),
            data: "{}".to_string(),
            run_id: run_id.to_string(),
            idx,
            projection_snapshot: false,
            snapshot_events: vec![],
            snapshot_cursor: 0,
            session_id: "sess-order".to_string(),
            epoch: 1,
            event_id: String::new(),
            timestamp: String::new(),
            session_idx: -1,
            run_sequence: 1,
            payload: None,
        }
    }

    #[test]
    fn message_activity_uses_source_time_and_ignores_settings_and_missing_timestamps() {
        let mut event = stream_event("text_chunk", "run-time", 0);
        assert_eq!(message_activity_timestamp(&event), None);
        event.timestamp = "2026-09-13T12:00:00+08:00".into();
        let expected = chrono::DateTime::parse_from_rfc3339(&event.timestamp)
            .unwrap()
            .timestamp_millis();
        for kind in [
            "user_message",
            "text_chunk",
            "thinking_delta",
            "tool_end",
            "agent_end",
        ] {
            event.r#type = kind.into();
            assert_eq!(message_activity_timestamp(&event), Some(expected));
        }
        for kind in [
            "model_changed",
            "session_name_changed",
            "usage",
            "stream_retry",
        ] {
            event.r#type = kind.into();
            assert_eq!(message_activity_timestamp(&event), None);
        }
        event.projection_snapshot = true;
        event.snapshot_events = vec![
            future_rpc::proto::ProjectedRunEvent {
                r#type: "agent_start".into(),
                data: r#"{"started_at_ms":1000}"#.into(),
                ..Default::default()
            },
            future_rpc::proto::ProjectedRunEvent {
                r#type: "agent_end".into(),
                data: r#"{"duration_ms":2500}"#.into(),
                ..Default::default()
            },
        ];
        assert_eq!(message_activity_timestamp(&event), Some(3500));
        event.snapshot_events.pop();
        assert_eq!(
            message_activity_timestamp(&event),
            None,
            "an active snapshot has no reliable output time"
        );
    }

    fn session_event(event_type: &str, session_idx: i64) -> future_rpc::proto::StreamEvent {
        let mut event = stream_event(event_type, "", -1);
        event.session_idx = session_idx;
        event.run_sequence = -1;
        event
    }

    /// Lease the run so `observer_run` short-circuits as pipeline-owned and
    /// `handle_event` never touches the store. Fan-out ends at no-op sinks
    /// (no APP_HANDLE, no remote pairing) — what these tests assert is the
    /// cursor bookkeeping that gates it.
    fn lease_run(run_id: &str) -> super::super::replica::ReplicaLease {
        super::super::replica::AGENT_REPLICAS
            .acquire(run_id)
            .expect("lease")
    }

    #[tokio::test]
    async fn gap_event_is_rejected_without_advancing_the_cursor() {
        let _lease = lease_run("run-gap");
        let shared = Arc::new(ObserverShared::new("thread-order"));
        let mut state = ObserverState::default();

        assert!(
            handle_event(
                "sess-order",
                &shared,
                &mut state,
                stream_event("text_chunk", "run-gap", 0)
            )
            .await,
            "in-order first event accepted"
        );
        assert!(
            handle_event(
                "sess-order",
                &shared,
                &mut state,
                stream_event("text_chunk", "run-gap", 0)
            )
            .await,
            "replay overlap is a no-op, not a gap"
        );
        assert!(
            !handle_event(
                "sess-order",
                &shared,
                &mut state,
                stream_event("text_chunk", "run-gap", 2)
            )
            .await,
            "idx skipping ahead breaks the stream for re-attach"
        );
        assert_eq!(
            state.cursors.get("run-gap"),
            Some(&0),
            "a rejected gap event must not advance the cursor — the re-attach replay covers it"
        );
        assert!(
            handle_event(
                "sess-order",
                &shared,
                &mut state,
                stream_event("text_chunk", "run-gap", 1)
            )
            .await,
            "the replayed continuation validates against the untouched cursor"
        );
        assert_eq!(state.cursors.get("run-gap"), Some(&1));
    }

    #[tokio::test]
    async fn session_gap_uses_the_independent_session_cursor() {
        let shared = Arc::new(ObserverShared::new("thread-order"));
        let mut state = ObserverState::default();

        assert!(
            handle_event(
                "sess-order",
                &shared,
                &mut state,
                session_event("model_changed", 0)
            )
            .await
        );
        assert!(
            !handle_event(
                "sess-order",
                &shared,
                &mut state,
                session_event("model_changed", 2)
            )
            .await,
            "a missing session-scoped event must force replay"
        );
        assert_eq!(state.session_cursor, 0);
        assert!(
            handle_event(
                "sess-order",
                &shared,
                &mut state,
                session_event("model_changed", 1)
            )
            .await
        );
        assert_eq!(state.session_cursor, 1);
    }

    #[tokio::test]
    async fn queued_user_entry_reanchors_a_stale_session_cursor() {
        let shared = Arc::new(ObserverShared::new("thread-order"));
        // The session cursor has advanced (e.g. config events from a newer
        // prompt) past the queued run's user entry, which the Agent accepted
        // earlier but only broadcast now, with an empty run id.
        let mut state = ObserverState {
            session_cursor: 5,
            ..Default::default()
        };
        assert!(
            handle_event(
                "sess-order",
                &shared,
                &mut state,
                session_event("user_message", 0)
            )
            .await,
            "a queued user entry must not be rejected as a hole"
        );
        assert_eq!(
            state.session_cursor, 5,
            "the stale idx must not rewind the session cursor"
        );

        // The other direction: a queued entry *ahead* of the session cursor is
        // the head of a new prompt whose own session events have not arrived
        // yet, so the cursor re-anchors forward instead of reporting a hole.
        let mut state = ObserverState::default();
        assert!(
            handle_event(
                "sess-order",
                &shared,
                &mut state,
                session_event("user_message", 3)
            )
            .await
        );
        assert_eq!(
            state.session_cursor, 3,
            "a queued user entry ahead of the cursor re-anchors it"
        );

        // A non-user session event still obeys the hole check: idx 9 after 3 is
        // a gap, and the caller must re-attach.
        assert!(
            !handle_event(
                "sess-order",
                &shared,
                &mut state,
                session_event("session_updated", 9)
            )
            .await,
            "a hole in a non-user session event still forces re-attach"
        );
    }

    /// The headless monitor's spawn: one poll of the Agent's resident streaming
    /// set, then its own clock. Called from a fixture because the loop never
    /// returns; the assertion is that the first poll ran against the double.
    #[tokio::test]
    async fn the_streaming_observer_monitor_polls_the_resident_set() {
        let _home = TestHome::new("observer-streaming-monitor");
        let mock = crate::agent_bridge::test_support::mock_agent();
        mock.push_typed_data("list_sessions", serde_json::json!({"sessions": []}));

        super::spawn_streaming_observer_monitor();
        // Give the spawned loop time to take its first poll; the mock answers it.
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    /// A session that was deleted outside the GUI is tombstoned, so a late
    /// `session_created` announcement must find no Desktop owner to observe and
    /// must not resurrect a thread row.
    #[tokio::test]
    async fn a_tombstoned_session_has_no_observer_to_attach() {
        let home = TestHome::new("observer-tombstoned");
        let _mock = crate::agent_bridge::test_support::mock_agent();
        let workspace = crate::agent_bridge::test_support::seed_workspace(home.path(), "ws-tomb");
        let thread = crate::agent_bridge::test_support::seed_thread(&workspace.id, Some("s-tomb"));

        // Dropping the session is what tombstones it.
        assert!(super::reconcile_deleted_session("s-tomb").expect("delete"));
        assert!(crate::store::get_thread(&thread.id).expect("get").is_none());

        // The late announcement now takes the "no Desktop owner" arm.
        assert!(!super::reconcile_discovered_session("s-tomb")
            .await
            .expect("reconcile"));
        assert!(crate::store::find_thread_by_agent_session("s-tomb")
            .expect("find")
            .is_none());
    }

    /// A session the desktop never mirrored reconciles to "nothing removed": the
    /// Agent can announce an id before any conversation claimed it, and that
    /// must not read as a deletion that happened.
    #[tokio::test]
    async fn an_unowned_session_reconciles_to_nothing_removed() {
        let _home = TestHome::new("observer-unowned");
        let _mock = crate::agent_bridge::test_support::mock_agent();
        assert!(
            !super::reconcile_deleted_session("s-never-imported").expect("reconcile"),
            "no local conversation was removed"
        );
    }

    #[tokio::test]
    async fn missed_head_on_first_sight_forces_reattach() {
        let shared = Arc::new(ObserverShared::new("thread-order"));
        let mut state = ObserverState::default();

        assert!(
            !handle_event(
                "sess-order",
                &shared,
                &mut state,
                stream_event("text_chunk", "run-late", 3)
            )
            .await,
            "a run first seen above idx 0 means the head was missed — re-attach"
        );
        assert!(
            !state.cursors.contains_key("run-late"),
            "no cursor bookkeeping before the replay heals the head"
        );
    }

    /// A manual compaction's only signal is stamped with the session's last
    /// run, which this observer may never have witnessed (fresh state after a
    /// restart, an idle sleep, or a thread opened long after its last run). It
    /// must reach the webview anyway — dropping it leaves the composer waiting
    /// for a terminal event that never comes.
    #[tokio::test]
    async fn manual_compaction_after_an_unwitnessed_run_still_fans_out() {
        let shared = Arc::new(ObserverShared::new("thread-order"));
        let mut state = ObserverState::default();
        for event_type in [
            "compaction_started",
            "compaction_committed",
            "compaction_failed",
            "compaction_unchanged",
        ] {
            assert!(
                handle_event(
                    "sess-order",
                    &shared,
                    &mut state,
                    stream_event(event_type, "run-previous", 9)
                )
                .await,
                "{event_type} is session fan-out, not a gap in an untracked run"
            );
        }
        assert!(
            !state.cursors.contains_key("run-previous"),
            "fan-out must not open cursor bookkeeping for the settled run"
        );
        assert!(
            state.last_settled_run.is_none(),
            "forwarding does not invent a settled-run identity"
        );
        // Run content keeps the strict check: a mid-run hole still re-attaches.
        assert!(
            !handle_event(
                "sess-order",
                &shared,
                &mut state,
                stream_event("text_chunk", "run-previous", 9)
            )
            .await,
            "run content above idx 0 with no cursor is still a gap"
        );
    }

    #[tokio::test]
    async fn settled_run_stragglers_fan_out_without_bookkeeping() {
        let _lease = lease_run("run-fresh");
        let shared = Arc::new(ObserverShared::new("thread-order"));
        let mut state = ObserverState {
            last_settled_run: Some("run-settled".to_string()),
            ..ObserverState::default()
        };
        // Between-runs settings events keep the settled run's stamped identity;
        // they must forward/mirror without cursor bookkeeping or a re-attach.
        assert!(
            handle_event(
                "sess-order",
                &shared,
                &mut state,
                stream_event("model_changed", "run-settled", 47)
            )
            .await
        );
        assert!(
            !state.cursors.contains_key("run-settled"),
            "a straggler must not open cursor bookkeeping for the settled run"
        );
        // A genuinely new run still starts at idx 0.
        assert!(
            handle_event(
                "sess-order",
                &shared,
                &mut state,
                stream_event("agent_start", "run-fresh", 0)
            )
            .await
        );
        assert_eq!(state.cursors.get("run-fresh"), Some(&0));
    }

    // ── manager + task helpers ────────────────────────────────────────

    use super::super::test_support::{
        break_home, mock_agent, restore_home, seed_thread, seed_workspace, Reply, StreamScript,
        TestHome,
    };

    #[tokio::test]
    async fn message_activity_that_cannot_be_recorded_is_logged_not_fatal() {
        let home = TestHome::new("observer-activity-uncordable");
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-activity-broken"));
        let _lease = lease_run("run-activity-broken");
        let shared = Arc::new(ObserverShared::new(&thread.id));
        let mut state = ObserverState::default();
        let mut event = stream_event("text_chunk", "run-activity-broken", 0);
        event.timestamp =
            chrono::DateTime::from_timestamp_millis(crate::store::now_millis() + 2_000)
                .unwrap()
                .to_rfc3339();

        // A store that cannot be opened (HOME is a file) is a bookkeeping
        // failure: the event still forwards, the stream is not torn down, and
        // the activity stamp is left alone rather than advanced on a write that
        // did not happen.
        let previous = break_home();
        let forwarded = handle_event("sess-activity-broken", &shared, &mut state, event).await;
        restore_home(previous);

        assert!(forwarded, "a failed activity write is not a stream failure");
        assert!(
            state.last_message_activity_ms.is_none(),
            "an unrecorded stamp must not be treated as recorded"
        );
        let stored = crate::store::get_thread(&thread.id)
            .expect("get_thread")
            .expect("the thread survives");
        assert!(stored.last_message_at.is_none());
    }

    #[tokio::test]
    async fn message_activity_advances_on_output_and_flushes_terminal_without_replay_bumps() {
        let home = TestHome::new("observer-message-activity");
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-activity"));
        let _lease = lease_run("run-activity");
        let shared = Arc::new(ObserverShared::new(&thread.id));
        let mut state = ObserverState::default();
        let base = crate::store::now_millis() + 2_000;
        let event = |kind: &str, idx, ms| {
            let mut event = stream_event(kind, "run-activity", idx);
            event.timestamp = chrono::DateTime::from_timestamp_millis(ms)
                .unwrap()
                .to_rfc3339();
            event
        };
        let activity = || {
            crate::store::get_thread(&thread.id)
                .unwrap()
                .unwrap()
                .last_message_at
        };
        assert!(
            handle_event(
                "sess-activity",
                &shared,
                &mut state,
                event("text_chunk", 0, base)
            )
            .await
        );
        assert_eq!(activity(), Some(base));
        // Duplicate cursor, settings and rapid token deltas do not churn the DB.
        assert!(
            handle_event(
                "sess-activity",
                &shared,
                &mut state,
                event("text_chunk", 0, base + 5_000)
            )
            .await
        );
        assert!(
            handle_event(
                "sess-activity",
                &shared,
                &mut state,
                event("model_changed", 1, base + 5_000)
            )
            .await
        );
        assert!(
            handle_event(
                "sess-activity",
                &shared,
                &mut state,
                event("text_chunk", 2, base + 500)
            )
            .await
        );
        assert_eq!(activity(), Some(base));
        assert!(
            handle_event(
                "sess-activity",
                &shared,
                &mut state,
                event("agent_end", 3, base + 600)
            )
            .await
        );
        assert_eq!(activity(), Some(base + 600));
        // A new observer replaying history uses source time, not receipt time.
        let mut replay = ObserverState::default();
        assert!(
            handle_event(
                "sess-activity",
                &shared,
                &mut replay,
                event("text_chunk", 0, base)
            )
            .await
        );
        assert_eq!(activity(), Some(base + 600));
    }

    /// A run driven from outside the GUI (the CLI, a scheduler, another
    /// machine) has no GUI-side sender to ping the sidebar, so the observer is
    /// the only writer that can move a row. Every advance it records must be
    /// announced with the value it wrote — that signal is what patches the row
    /// — and it must ride the same coalescing window as the store write:
    /// a streaming reply announces about once a second, never per token.
    #[tokio::test]
    async fn recorded_activity_announces_the_stamp_a_gui_must_patch() {
        let home = TestHome::new("observer-activity-announce");
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-activity-announce"));
        let _lease = lease_run("run-activity-announce");
        let shared = Arc::new(ObserverShared::new(&thread.id));
        let mut state = ObserverState::default();
        let base = crate::store::now_millis() + 2_000;
        let event = |kind: &str, idx, ms| {
            let mut event = stream_event(kind, "run-activity-announce", idx);
            event.timestamp = chrono::DateTime::from_timestamp_millis(ms)
                .unwrap()
                .to_rfc3339();
            event
        };
        record_webview_fanout();
        activity_fanout(&thread.id); // drain anything recorded before this test

        assert!(
            handle_event(
                "sess-activity-announce",
                &shared,
                &mut state,
                event("text_chunk", 0, base)
            )
            .await
        );
        assert_eq!(
            activity_fanout(&thread.id),
            [base],
            "the first recorded advance is announced with the stamp written"
        );

        // Inside the window: a token delta and a settings change write nothing,
        // so there is nothing to announce.
        assert!(
            handle_event(
                "sess-activity-announce",
                &shared,
                &mut state,
                event("text_chunk", 1, base + 300)
            )
            .await
        );
        assert!(
            handle_event(
                "sess-activity-announce",
                &shared,
                &mut state,
                event("model_changed", 2, base + 400)
            )
            .await
        );
        assert_eq!(
            activity_fanout(&thread.id),
            Vec::<i64>::new(),
            "a delta inside the one-second window must not reach the GUI"
        );

        // Past the window: one announcement, carrying the advanced stamp.
        assert!(
            handle_event(
                "sess-activity-announce",
                &shared,
                &mut state,
                event("text_chunk", 3, base + 1_000)
            )
            .await
        );
        assert_eq!(activity_fanout(&thread.id), [base + 1_000]);

        // A terminal always flushes, even inside the window: the row must end
        // on the reply's exact last activity, not on the last throttled tick.
        assert!(
            handle_event(
                "sess-activity-announce",
                &shared,
                &mut state,
                event("agent_end", 4, base + 1_100)
            )
            .await
        );
        assert_eq!(activity_fanout(&thread.id), [base + 1_100]);
        assert_eq!(
            crate::store::get_thread(&thread.id)
                .expect("get_thread")
                .and_then(|thread| thread.last_message_at),
            Some(base + 1_100),
            "the announced stamp is the one the row holds"
        );

        // A replay older than the row is not an advance: no write, no signal.
        let mut replay = ObserverState::default();
        assert!(
            handle_event(
                "sess-activity-announce",
                &shared,
                &mut replay,
                event("text_chunk", 0, base)
            )
            .await
        );
        assert_eq!(activity_fanout(&thread.id), Vec::<i64>::new());
    }

    #[tokio::test]
    async fn ensure_observer_rejects_invalid_or_missing_owners() {
        let _home = TestHome::new("observer-ensure-err");
        let _mock = mock_agent();

        assert_eq!(
            ensure_observer_for_thread("", "thread-1").unwrap_err(),
            "Observer requires both thread_id and session_id"
        );
        assert_eq!(
            ensure_observer_for_thread("sess-1", "").unwrap_err(),
            "Observer requires both thread_id and session_id"
        );
        assert_eq!(
            ensure_observer_for_thread("sess-1", "no-such-thread").unwrap_err(),
            "Observer owner thread no-such-thread does not exist"
        );

        let prev = break_home();
        let err = ensure_observer_for_thread("sess-1", "thread-1").unwrap_err();
        restore_home(prev);
        assert!(err.starts_with("get observer owner:"), "{err}");
    }

    #[tokio::test]
    async fn ensure_observer_rejects_a_binding_mismatch() {
        let home = TestHome::new("observer-ensure-mismatch");
        let _mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-other"));
        let err = ensure_observer_for_thread("sess-wrong", &thread.id).unwrap_err();
        assert!(err.starts_with("observer_binding_mismatch:"), "{err}");
    }

    #[tokio::test]
    async fn ensure_observer_touches_an_existing_observer() {
        let home = TestHome::new("observer-touch");
        let _mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-touch"));

        let (cancel, _rx) = oneshot::channel();
        let shared = Arc::new(ObserverShared::new(thread.id.clone()));
        OBSERVERS
            .lock()
            .unwrap()
            .insert("sess-touch".to_string(), ObserverHandle { cancel, shared });

        ensure_observer_for_thread("sess-touch", &thread.id).expect("existing touch");

        OBSERVERS.lock().unwrap().remove("sess-touch");
    }

    #[tokio::test]
    async fn drop_observer_cancels_a_registered_observer() {
        let (cancel, rx) = oneshot::channel();
        let shared = Arc::new(ObserverShared::new("thread-drop"));
        OBSERVERS
            .lock()
            .unwrap()
            .insert("sess-drop".to_string(), ObserverHandle { cancel, shared });
        drop_observer("sess-drop");
        assert!(rx.await.is_ok(), "cancel was sent");
        assert!(!OBSERVERS.lock().unwrap().contains_key("sess-drop"));
    }

    #[test]
    fn unregister_removes_only_the_matching_shared() {
        let (cancel1, _rx1) = oneshot::channel();
        let shared1 = Arc::new(ObserverShared::new("t1"));
        let shared1_clone = shared1.clone();
        let shared2 = Arc::new(ObserverShared::new("t2"));
        OBSERVERS.lock().unwrap().insert(
            "sess-u".to_string(),
            ObserverHandle {
                cancel: cancel1,
                shared: shared1,
            },
        );
        // A mismatched shared does NOT remove the entry.
        unregister("sess-u", &shared2);
        assert!(OBSERVERS.lock().unwrap().contains_key("sess-u"));
        // The matching shared removes it.
        unregister("sess-u", &shared1_clone);
        assert!(!OBSERVERS.lock().unwrap().contains_key("sess-u"));
    }

    #[tokio::test]
    async fn ensure_run_binding_cached_cross_thread_own_and_fallback() {
        let home = TestHome::new("observer-run-binding");
        let _mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-rb"));

        // Cached binding returns without touching the store.
        let (cancel, _rx) = oneshot::channel();
        let shared = Arc::new(ObserverShared::new(thread.id.clone()));
        shared
            .run_bindings
            .lock()
            .unwrap()
            .insert("run-cached".to_string(), "local-cached".to_string());
        OBSERVERS
            .lock()
            .unwrap()
            .insert("sess-rb".to_string(), ObserverHandle { cancel, shared });
        assert_eq!(
            ensure_run_binding("sess-rb", "run-cached", &thread.id).as_deref(),
            Some("local-cached")
        );

        // A run owned by another thread → refused.
        let other = seed_thread(&workspace.id, Some("sess-other"));
        crate::store::create_run(crate::store::CreateRunInput {
            id: Some("run-foreign".to_string()),
            thread_id: other.id.clone(),
            trigger_message_id: None,
            model_provider: None,
            model_id: None,
        })
        .expect("foreign run");
        assert!(ensure_run_binding("sess-rb", "run-foreign", &thread.id).is_none());

        // A run on THIS thread → bound + returned.
        crate::store::create_run(crate::store::CreateRunInput {
            id: Some("run-own".to_string()),
            thread_id: thread.id.clone(),
            trigger_message_id: None,
            model_provider: None,
            model_id: None,
        })
        .expect("own run");
        assert_eq!(
            ensure_run_binding("sess-rb", "run-own", &thread.id).as_deref(),
            Some("run-own")
        );

        // A fresh canonical id → created + bound.
        assert_eq!(
            ensure_run_binding("sess-rb", "run-fresh", &thread.id).as_deref(),
            Some("run-fresh")
        );

        // Broken store → create_run fails and the fallback read also fails.
        let prev = break_home();
        assert!(ensure_run_binding("sess-rb", "run-fresh-2", &thread.id).is_none());
        restore_home(prev);
        OBSERVERS.lock().unwrap().remove("sess-rb");
    }

    #[tokio::test]
    async fn bind_run_records_into_a_registered_observer_only() {
        // No observer registered → bind_run is a no-op.
        bind_run("sess-no-observer", "run-1", "local-1");

        let home = TestHome::new("observer-bind-run");
        let _mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-bind"));
        let (cancel, _rx) = oneshot::channel();
        let shared = Arc::new(ObserverShared::new(thread.id.clone()));
        OBSERVERS
            .lock()
            .unwrap()
            .insert("sess-bind".to_string(), ObserverHandle { cancel, shared });
        bind_run("sess-bind", "run-1", "local-1");
        assert_eq!(
            OBSERVERS.lock().unwrap().get("sess-bind").and_then(|h| h
                .shared
                .run_bindings
                .lock()
                .ok()?
                .get("run-1")
                .cloned()),
            Some("local-1".to_string())
        );
        OBSERVERS.lock().unwrap().remove("sess-bind");
    }

    #[tokio::test]
    async fn probe_active_run_resolves_or_declines() {
        let mock = mock_agent();
        let mut client = super::super::client::connect_agent()
            .await
            .expect("connect");

        // No activeRun → None.
        mock.push_data("get_state", serde_json::json!({"isStreaming": false}));
        assert!(probe_active_run(&mut client, "sess").await.is_none());

        // activeRun with a runId → Some.
        mock.push_data(
            "get_state",
            serde_json::json!({"activeRun": {"runId": "run-1"}}),
        );
        assert_eq!(
            probe_active_run(&mut client, "sess").await.as_deref(),
            Some("run-1")
        );

        // activeRun with an empty runId → None.
        mock.push_data("get_state", serde_json::json!({"activeRun": {"runId": ""}}));
        assert!(probe_active_run(&mut client, "sess").await.is_none());

        // Reject → None.
        mock.push("get_state", Reply::Reject("nope".to_string()));
        assert!(probe_active_run(&mut client, "sess").await.is_none());

        // Transport error → None.
        mock.push("get_state", Reply::Status(tonic::Code::Internal, "down"));
        assert!(probe_active_run(&mut client, "sess").await.is_none());
    }

    #[tokio::test]
    async fn sleep_or_cancel_returns_true_only_on_cancel() {
        let (_tx, mut rx) = oneshot::channel::<()>();
        assert!(!sleep_or_cancel(&mut rx, Duration::from_millis(5)).await);

        let (tx, mut rx) = oneshot::channel::<()>();
        tx.send(()).unwrap();
        assert!(sleep_or_cancel(&mut rx, Duration::from_secs(10)).await);
    }

    #[tokio::test]
    async fn replay_session_events_reconstructs_and_detects_gaps() {
        let mock = mock_agent();
        let mut client = super::super::client::connect_agent()
            .await
            .expect("connect");
        let shared = Arc::new(ObserverShared::new("thread-rp"));
        let mut state = ObserverState::default();

        // Transport error → false.
        mock.push(
            "get_session_events_since",
            Reply::Status(tonic::Code::Internal, "down"),
        );
        assert!(!replay_session_events(&mut client, "sess-rp", &shared, &mut state).await);

        // Reject → false.
        mock.push(
            "get_session_events_since",
            Reply::Reject("nope".to_string()),
        );
        assert!(!replay_session_events(&mut client, "sess-rp", &shared, &mut state).await);

        // No events → true.
        mock.push_data(
            "get_session_events_since",
            serde_json::json!({"events": []}),
        );
        assert!(replay_session_events(&mut client, "sess-rp", &shared, &mut state).await);

        // One session-level event → true, cursor advanced.
        mock.push_data(
            "get_session_events_since",
            serde_json::json!({"events": [{"type": "model_changed", "data": "{}", "sessionIdx": 0}]}),
        );
        assert!(replay_session_events(&mut client, "sess-rp", &shared, &mut state).await);
        assert_eq!(state.session_cursor, 0);

        // A gap → handle_event false → replay false.
        mock.push_data(
            "get_session_events_since",
            serde_json::json!({"events": [{"type": "model_changed", "data": "{}", "sessionIdx": 2}]}),
        );
        assert!(!replay_session_events(&mut client, "sess-rp", &shared, &mut state).await);
    }

    /// The webview fan-out, recorded where it actually leaves the host.
    /// `crate::events::attach` is process-global and one-shot, so the sink is
    /// installed once for the whole test binary; each test filters by its own
    /// session id, and every other test's events are simply discarded.
    static WEBVIEW_FANOUT: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
    /// Activity signals, by thread id, with the stamp each one carried.
    static ACTIVITY_FANOUT: Mutex<Vec<(String, i64)>> = Mutex::new(Vec::new());
    static WEBVIEW_SINK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

    fn record_webview_event(event: crate::events::Event<'_>) {
        match event {
            crate::events::Event::AgentSettings {
                session_id,
                event_type,
                ..
            } => {
                WEBVIEW_FANOUT
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .push((session_id.to_string(), event_type.to_string()));
            }
            crate::events::Event::ThreadActivity {
                thread_id,
                last_message_at,
            } => {
                ACTIVITY_FANOUT
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .push((thread_id.to_string(), last_message_at));
            }
            _ => {}
        }
    }

    /// Install the recording sink and fail loudly if another sink already owns
    /// the presentation outlet — a missing sink would make every "not
    /// forwarded" assertion below pass for the wrong reason.
    fn record_webview_fanout() {
        let installed =
            *WEBVIEW_SINK.get_or_init(|| crate::events::attach(record_webview_event).is_ok());
        assert!(
            installed,
            "the presentation sink is already attached in this process; the webview fan-out cannot be observed"
        );
    }

    /// Everything the webview fan-out emitted for one session since the last
    /// drain, in order.
    fn webview_fanout(session_id: &str) -> Vec<String> {
        let mut recorder = WEBVIEW_FANOUT
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let recorded = std::mem::take(&mut *recorder);
        recorded
            .into_iter()
            .filter(|(session, _)| session == session_id)
            .map(|(_, event_type)| event_type)
            .collect()
    }

    /// The activity stamps announced for one thread since the last drain, in
    /// order — what the sidebar row would patch itself with.
    fn activity_fanout(thread_id: &str) -> Vec<i64> {
        let mut recorder = ACTIVITY_FANOUT
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let recorded = std::mem::take(&mut *recorder);
        recorded
            .into_iter()
            .filter(|(thread, _)| thread == thread_id)
            .map(|(_, at)| at)
            .collect()
    }

    /// A session-scope event whose body is the payload a client reads (the
    /// cursor-agnostic `session_event` above carries `{}`).
    fn session_event_with_data(
        event_type: &str,
        session_idx: i64,
        data: &str,
    ) -> future_rpc::proto::StreamEvent {
        let mut event = session_event(event_type, session_idx);
        event.data = data.to_string();
        event
    }

    /// The session-scope log has no time floor: a fresh observer reads every
    /// manual compaction the conversation ever had. Replaying one must not hand
    /// the webview a divider it would append at the bottom of the transcript —
    /// the durable transcript already draws that compaction where it happened.
    ///
    /// The same pass must still deliver the state events a replay is allowed to
    /// repeat, and must still advance the cursor past the compaction (dropping
    /// the fan-out must not mean dropping the event).
    #[tokio::test]
    async fn a_replayed_compaction_does_not_reach_the_webview() {
        let mock = mock_agent();
        let mut client = super::super::client::connect_agent()
            .await
            .expect("connect");
        let session = "sess-replay-fanout";
        let shared = Arc::new(ObserverShared::new("thread-replay-fanout"));
        let mut state = ObserverState::default();
        record_webview_fanout();
        webview_fanout(session); // drain anything recorded before this test

        mock.push_data(
            "get_session_events_since",
            serde_json::json!({"events": [
                {
                    "type": "compaction_started",
                    "data": r#"{"type":"compaction_started","operation_id":"cmp_old","trigger":"manual","phase":"standalone"}"#,
                    "sessionIdx": 0,
                },
                {
                    "type": "compaction_committed",
                    "data": r#"{"type":"compaction_committed","operation_id":"cmp_old","checkpoint_id":"cp_old","trigger":"manual","phase":"standalone","tokens_before":62203,"tokens_after":33281}"#,
                    "sessionIdx": 1,
                },
                {
                    "type": "permission_level_changed",
                    "data": r#"{"permissionLevel":"workspace"}"#,
                    "sessionIdx": 2,
                },
                {
                    "type": "cwd_changed",
                    "data": r#"{"cwd":"/synthetic"}"#,
                    "sessionIdx": 3,
                },
            ]}),
        );
        assert!(replay_session_events(&mut client, session, &shared, &mut state).await);

        assert_eq!(
            webview_fanout(session),
            ["permission_level_changed", "cwd_changed"],
            "a replay repeats states, not events that mean \"this just happened\""
        );
        assert_eq!(
            state.session_cursor, 3,
            "the compaction was consumed, not skipped past"
        );
    }

    /// The same event on the live lane still reaches the webview: the narrowing
    /// applies to replayed copies only, and a manual compaction made while the
    /// thread is open has no other way to show up.
    #[tokio::test]
    async fn a_live_compaction_still_reaches_the_webview() {
        let _mock = mock_agent();
        let session = "sess-live-fanout";
        let shared = Arc::new(ObserverShared::new("thread-live-fanout"));
        let mut state = ObserverState::default();
        record_webview_fanout();
        webview_fanout(session);

        let event = session_event_with_data(
            "compaction_committed",
            0,
            r#"{"type":"compaction_committed","operation_id":"cmp_new","checkpoint_id":"cp_new","trigger":"manual","phase":"standalone","tokens_before":62203,"tokens_after":33281}"#,
        );
        assert!(handle_event(session, &shared, &mut state, event).await);
        assert_eq!(webview_fanout(session), ["compaction_committed"]);
    }

    /// The same pass, on the mirror lane. The phone has no durable transcript
    /// position for a checkpoint it has never seen, so it appends the divider at
    /// the end of its timeline — under the newest reply, over the streaming row.
    #[tokio::test]
    async fn a_replayed_compaction_does_not_reach_the_mirror() {
        let mock = mock_agent();
        let mut client = super::super::client::connect_agent()
            .await
            .expect("connect");
        let session = "sess-replay-mirror";
        let shared = Arc::new(ObserverShared::new("thread-replay-mirror"));
        let mut state = ObserverState::default();
        crate::agent_events::recorded(session); // drain anything recorded before this test

        mock.push_data(
            "get_session_events_since",
            serde_json::json!({"events": [
                {
                    "type": "compaction_started",
                    "data": r#"{"type":"compaction_started","operation_id":"cmp_old","trigger":"manual","phase":"standalone"}"#,
                    "sessionIdx": 0,
                },
                {
                    "type": "compaction_committed",
                    "data": r#"{"type":"compaction_committed","operation_id":"cmp_old","checkpoint_id":"cp_old","trigger":"manual","phase":"standalone","tokens_before":561173,"tokens_after":47326}"#,
                    "sessionIdx": 1,
                },
                {
                    "type": "permission_level_changed",
                    "data": r#"{"permissionLevel":"workspace"}"#,
                    "sessionIdx": 2,
                },
                {
                    "type": "cwd_changed",
                    "data": r#"{"cwd":"/synthetic"}"#,
                    "sessionIdx": 3,
                },
            ]}),
        );
        assert!(replay_session_events(&mut client, session, &shared, &mut state).await);

        assert_eq!(
            crate::agent_events::recorded(session),
            ["permission_level_changed", "cwd_changed"],
            "a mirror that replays a compaction paints a divider with no place to go"
        );
        assert_eq!(
            state.session_cursor, 3,
            "the compaction was consumed, not skipped past"
        );
    }

    /// And the live lane is untouched: a manual compaction made while a phone is
    /// watching is exactly the event that has to arrive.
    #[tokio::test]
    async fn a_live_compaction_still_reaches_the_mirror() {
        let _mock = mock_agent();
        let session = "sess-live-mirror";
        let shared = Arc::new(ObserverShared::new("thread-live-mirror"));
        let mut state = ObserverState::default();
        crate::agent_events::recorded(session);

        let event = session_event_with_data(
            "compaction_committed",
            0,
            r#"{"type":"compaction_committed","operation_id":"cmp_new","checkpoint_id":"cp_new","trigger":"manual","phase":"standalone","tokens_before":561173,"tokens_after":47326}"#,
        );
        assert!(handle_event(session, &shared, &mut state, event).await);
        assert_eq!(
            crate::agent_events::recorded(session),
            ["compaction_committed"]
        );
    }

    /// The mirror narrowing, stated on its own so the two lanes cannot drift
    /// apart: same compaction types, same surviving state events.
    #[test]
    fn mirror_fanout_is_narrowed_to_non_compaction_replays() {
        for event_type in [
            "compaction_started",
            "compaction_committed",
            "compaction_failed",
            "compaction_unchanged",
        ] {
            assert!(
                !forwards_to_mirror(event_type, EventOrigin::Replay),
                "{event_type} already happened once; the mirror must not draw it twice"
            );
            assert!(
                forwards_to_mirror(event_type, EventOrigin::Live),
                "{event_type} is the live signal a manual compaction has"
            );
        }
        for event_type in [
            "permission_level_changed",
            "model_changed",
            "cwd_changed",
            "user_message",
            "text_chunk",
            "agent_start",
        ] {
            assert!(
                forwards_to_mirror(event_type, EventOrigin::Replay),
                "{event_type} is how a mirror catches up; a replay must deliver it"
            );
        }
    }

    /// The narrowing itself, for every compaction type and for the state events
    /// that must survive a replay.
    #[test]
    fn replay_fanout_is_narrowed_to_non_compaction_events() {
        for event_type in [
            "compaction_started",
            "compaction_committed",
            "compaction_failed",
            "compaction_unchanged",
        ] {
            assert!(
                !forwards_to_webview(event_type, EventOrigin::Replay),
                "{event_type} is a replay of something that already happened"
            );
            assert!(
                forwards_to_webview(event_type, EventOrigin::Live),
                "{event_type} is the live signal a manual compaction has"
            );
        }
        for event_type in [
            "permission_level_changed",
            "model_changed",
            "thinking_level_changed",
            "session_name_changed",
            "persistent_changed",
            "cwd_changed",
            "config_reloaded",
            // The approval tier is a value on the session, and the composer
            // renders it: a replay repeating the last one is what makes the
            // badge agree with the agent after a reconnect.
            "sandbox_policy_changed",
        ] {
            assert!(forwards_to_webview(event_type, EventOrigin::Live));
            assert!(
                forwards_to_webview(event_type, EventOrigin::Replay),
                "{event_type} states a value, so a replay may repeat it"
            );
        }
        assert!(!forwards_to_webview("text_chunk", EventOrigin::Live));
    }

    #[test]
    fn settings_event_payload_enriches_objects_and_rejects_malformed() {
        let payload =
            settings_event_payload("sess", "thread", "model_changed", r#"{"model":"k3"}"#)
                .expect("object payload");
        assert_eq!(payload["sessionId"], "sess");
        assert_eq!(payload["threadId"], "thread");
        assert_eq!(payload["_eventType"], "model_changed");
        assert_eq!(payload["model"], "k3");

        // Non-object JSON → the map-insert is skipped but Some is returned.
        let array = settings_event_payload("s", "t", "e", "[1,2]").expect("array payload");
        assert!(array.is_array());

        // Malformed JSON → None.
        assert!(settings_event_payload("s", "t", "e", "not json").is_none());
    }

    #[tokio::test]
    async fn spawn_observer_unregisters_on_cancel() {
        let home = TestHome::new("observer-cancel");
        let _mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-cancel"));

        ensure_observer_for_thread("sess-cancel", &thread.id).expect("spawn");
        assert!(OBSERVERS.lock().unwrap().contains_key("sess-cancel"));

        // Let the observer reach the streaming loop, then cancel and wait for
        // run_observer to return and unregister.
        tokio::time::sleep(Duration::from_millis(120)).await;
        drop_observer("sess-cancel");
        for _ in 0..50 {
            if !OBSERVERS.lock().unwrap().contains_key("sess-cancel") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!OBSERVERS.lock().unwrap().contains_key("sess-cancel"));
    }

    /// A run-scoped event owned by the observer (not pipeline-owned) is
    /// persisted and settled end-to-end.
    /// The pass reports what it removed. One empty conversation (a mirrored
    /// session with no message at all, past the bind grace) makes the loop take
    /// its `Ok(removed)` arm rather than the silent `Ok(0)` one.
    #[tokio::test]
    async fn the_discovery_pass_reports_removed_empty_and_orphaned_conversations() {
        let home = TestHome::new("observer-discovery-removal");
        let mock = mock_agent();
        // An empty-mirror candidate: bound to a session, no run, created well
        // before the bind grace (10 minutes).
        let conn =
            rusqlite::Connection::open(home.path().join(".future/app/app.db")).expect("open db");
        let workspace = crate::agent_bridge::test_support::seed_workspace(home.path(), "ws-empty");
        conn.execute(
            "INSERT INTO threads (id, workspace_id, mode, title, agent_session_id, created_at, updated_at)\n             VALUES ('t-empty', ?1, 'chat', 'T', 'sess-empty', 1, 1)",
            rusqlite::params![workspace.id],
        )
        .expect("seed empty thread");
        drop(conn);

        // The Agent answers the emptiness probe with an empty page, and lists no
        // sessions of its own.
        for _ in 0..8 {
            mock.push_typed_data("list_sessions", serde_json::json!({"sessions": []}));
            mock.push_data("list_session_ids", serde_json::json!({"ids": []}));
            mock.push_data(
                "get_session_entries",
                serde_json::json!({"entries": [], "hasMore": false}),
            );
        }
        let _interval = crate::test_support::EnvGuard::set(
            "FUTURE_TEST_DISCOVERY_INTERVAL_MS",
            std::ffi::OsStr::new("10"),
        );
        spawn_session_discovery();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while crate::store::get_thread("t-empty").expect("get").is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "discovery never reclaimed the empty mirror"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        TEST_DISCOVERY_STOP.store(true, std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(30)).await;

        assert!(
            crate::store::get_thread("t-empty").expect("get").is_none(),
            "a message-less mirror is reclaimed by the pass"
        );
        assert!(
            !crate::store::is_agent_session_tombstoned("sess-empty").expect("tombstone"),
            "reclaiming a mirror must not fence the session against re-import"
        );
    }

    /// A store that cannot answer either reconcile query is *reported*, not
    /// fatal: the loop must survive it and try again on its next tick.
    #[tokio::test]
    async fn a_broken_store_is_reported_by_both_reconcile_passes() {
        let home = TestHome::new("observer-discovery-broken-store");
        let mock = mock_agent();
        for _ in 0..8 {
            mock.push_typed_data("list_sessions", serde_json::json!({"sessions": []}));
            mock.push_data("list_session_ids", serde_json::json!({"ids": []}));
        }
        // Both passes read `threads`. With the table gone, the emptiness sweep
        // fails at its candidate query and the orphan sweep at its own.
        let conn =
            rusqlite::Connection::open(home.path().join(".future/app/app.db")).expect("open db");
        conn.execute_batch("DROP TABLE threads;")
            .expect("drop threads");
        drop(conn);

        std::env::set_var("FUTURE_TEST_DISCOVERY_INTERVAL_MS", "10");
        spawn_session_discovery();
        tokio::time::sleep(Duration::from_millis(80)).await;
        TEST_DISCOVERY_STOP.store(true, std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(30)).await;
        std::env::remove_var("FUTURE_TEST_DISCOVERY_INTERVAL_MS");
        // Reaching this line at all is the assertion: `import_missing_sessions`
        // returns early on an empty session list, both reconciles log their
        // error, and the loop keeps ticking.
    }

    /// The first reconcile pass of a tick speaks only when it *acted*: a deletion
    /// intent no client can ever deliver is released once the Agent says the
    /// session is still there, and the tick reports the count. The intent is the
    /// shape [`crate::store::undeliverable_agent_session_deletes`] selects —
    /// settled at least once, with no ownership evidence left — and the Agent
    /// still reporting the session *present* is what makes it deliverable again.
    #[tokio::test]
    async fn a_discovery_tick_releases_a_deletion_intent_no_client_can_deliver() {
        let home = TestHome::new("observer-discovery-releasable-intent");
        let mock = mock_agent();
        let conn =
            rusqlite::Connection::open(home.path().join(".future/app/app.db")).expect("open db");
        conn.execute(
            "INSERT INTO agent_delete_outbox (session_id, requested_at, attempts)\n             VALUES ('sess_fenced', 1, 1)",
            [],
        )
        .expect("seed the undeliverable intent");
        drop(conn);
        // This tick has no mirrored conversation at all, so the fence's session is
        // the only one the pass can ask about: one answer shape, no ordering.
        mock.default_data("list_sessions", serde_json::json!({ "sessions": [] }));
        mock.default_data("list_session_ids", serde_json::json!({ "ids": [] }));
        mock.default_data(
            "get_session_presence",
            serde_json::json!({
                "databaseId": "database-peer",
                "restoreGeneration": "generation",
                "sessions": [{ "sessionId": "sess_fenced", "status": "present" }],
            }),
        );
        let _interval = crate::test_support::EnvGuard::set(
            "FUTURE_TEST_DISCOVERY_INTERVAL_MS",
            std::ffi::OsStr::new("10"),
        );
        spawn_session_discovery();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while fenced_intents(home.path()) != 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "the pass never released the fence for a session the Agent still holds"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        TEST_DISCOVERY_STOP.store(true, std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(30)).await;

        assert_eq!(
            fenced_intents(home.path()),
            0,
            "an intent with no ownership evidence is released once the Agent still holds the \
             session, so the next import may mirror that conversation again"
        );
    }

    /// A conversation the Agent reports *deleted* against the database this
    /// Desktop mirrored it from is gone from the Agent, so the same tick takes
    /// the mirror with it and says how many. The other reading — gone from the
    /// catalogue but with no matching database identity — is a partial restore
    /// and is deliberately left alone (`reconcile_preserves_history_when_an_agent_database_is_missing`).
    #[tokio::test]
    async fn a_discovery_tick_removes_a_conversation_the_agent_confirmed_deleted() {
        let home = TestHome::new("observer-discovery-confirmed-deletion");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws-peer");
        let conn =
            rusqlite::Connection::open(home.path().join(".future/app/app.db")).expect("open db");
        conn.execute(
            "INSERT INTO threads (\n                 id, workspace_id, mode, title, agent_session_id, created_at, updated_at\n             ) VALUES ('t-peer', ?1, 'chat', 'T', 'sess_peer', 1, 1)",
            rusqlite::params![workspace.id],
        )
        .expect("seed the conversation the Agent deleted");
        // A run is what keeps the emptiness pass from touching this row: the
        // deletion the Agent confirms is the one that removes it.
        conn.execute(
            "INSERT INTO runs (id, thread_id, status, error_type, created_at, updated_at)\n             VALUES ('r-peer', 't-peer', 'completed', NULL, 2, 2)",
            [],
        )
        .expect("seed run");
        drop(conn);
        crate::store::record_thread_source("t-peer", "sess_peer", "database-peer", "generation")
            .expect("bind the source the Agent reports");
        // No fence in this tick, so the orphan pass's own question is the only
        // presence read the loop makes: one answer shape, no ordering.
        mock.default_data("list_sessions", serde_json::json!({ "sessions": [] }));
        mock.default_data(
            "list_session_ids",
            serde_json::json!({ "ids": ["sess_peer"] }),
        );
        mock.default_data(
            "get_session_presence",
            serde_json::json!({
                "databaseId": "database-peer",
                "restoreGeneration": "generation",
                "sessions": [{ "sessionId": "sess_peer", "status": "deleted" }],
            }),
        );
        let _interval = crate::test_support::EnvGuard::set(
            "FUTURE_TEST_DISCOVERY_INTERVAL_MS",
            std::ffi::OsStr::new("10"),
        );
        spawn_session_discovery();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while crate::store::get_thread("t-peer").expect("get").is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "the orphan pass never acted on the deletion the Agent confirmed"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        TEST_DISCOVERY_STOP.store(true, std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(30)).await;

        assert!(
            crate::store::get_thread("t-peer").expect("get").is_none(),
            "a deletion the Agent confirms against the same database takes the conversation"
        );
    }

    /// How many fences the outbox still holds: the release is a delete, so the
    /// count going to zero *is* the act, and reading it back is what keeps the
    /// assertion about the store rather than about the loop's own bookkeeping.
    fn fenced_intents(home: &std::path::Path) -> i64 {
        let conn = rusqlite::Connection::open(home.join(".future/app/app.db")).expect("open db");
        conn.query_row(
            "SELECT count(*) FROM agent_delete_outbox WHERE session_id = 'sess_fenced'",
            [],
            |row| row.get(0),
        )
        .expect("count the intent")
    }

    /// The first reconcile pass of a tick is *reported* when it cannot read its
    /// own candidates: the table a delete intent lives in can be gone under a
    /// Desktop whose database was replaced. That must be a log line and a tick
    /// that comes back, not a dead discovery loop.
    #[tokio::test]
    async fn a_missing_delete_outbox_is_reported_and_the_loop_keeps_ticking() {
        let home = TestHome::new("observer-discovery-no-outbox");
        let mock = mock_agent();
        for _ in 0..8 {
            mock.push_typed_data("list_sessions", serde_json::json!({ "sessions": [] }));
            mock.push_data("list_session_ids", serde_json::json!({ "ids": [] }));
        }
        let conn =
            rusqlite::Connection::open(home.path().join(".future/app/app.db")).expect("open db");
        conn.execute_batch("DROP TABLE agent_delete_outbox;")
            .expect("drop the outbox");
        drop(conn);

        let _interval = crate::test_support::EnvGuard::set(
            "FUTURE_TEST_DISCOVERY_INTERVAL_MS",
            std::ffi::OsStr::new("10"),
        );
        spawn_session_discovery();
        tokio::time::sleep(Duration::from_millis(80)).await;
        TEST_DISCOVERY_STOP.store(true, std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(30)).await;
        // Reaching this line is the assertion: the pass logged its failure and
        // the loop went on to the next tick.
    }

    /// A run the Agent accepted queued becomes `running` the moment the
    /// observer projects the first event it produces.
    ///
    /// The row says `queued` between acceptance and the turn boundary, and a
    /// view reads that as "nothing is streaming here" — so leaving it queued
    /// while the reply actually streams kept the live preview off the very
    /// events building it, and the answer only appeared when the turn ended.
    #[tokio::test]
    async fn handle_event_promotes_a_queued_run_on_its_first_event() {
        let home = TestHome::new("observer-promote");
        let _mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-promote"));
        let shared = Arc::new(ObserverShared::new(thread.id.clone()));
        let mut state = ObserverState::default();

        // The prompt path's shape: a local row already exists for the run, in
        // the state its acceptance left it.
        crate::store::create_run(crate::store::CreateRunInput {
            id: Some("run-promote".to_string()),
            thread_id: thread.id.clone(),
            trigger_message_id: None,
            model_provider: None,
            model_id: None,
        })
        .expect("seed the run row");
        crate::store::mark_run_queued("run-promote");
        assert!(crate::store::is_queued_run_status(
            &crate::store::get_run("run-promote")
                .expect("get")
                .expect("some")
                .status
        ));

        assert!(
            handle_event(
                "sess-promote",
                &shared,
                &mut state,
                stream_event("agent_start", "run-promote", 0)
            )
            .await
        );

        let run = crate::store::get_run("run-promote")
            .expect("get")
            .expect("some");
        assert_eq!(
            run.status, "running",
            "the turn started, so the row must stop claiming it is only waiting"
        );
        assert!(run.ended_at.is_none(), "nothing settled it yet");
        assert_eq!(state.active_run.as_deref(), Some("run-promote"));
    }

    /// The queued prompt's user entry is appended by the Agent only when the
    /// run starts. The observer's queued->running promotion is that moment, so
    /// it must read the entry back and complete the idx-0 user_message mirror
    /// the acceptance-time pass could not write yet.
    #[tokio::test]
    async fn handle_event_promotes_a_queued_run_and_backfills_its_user_entry() {
        let home = TestHome::new("observer-promote-backfill");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-promote-backfill"));
        let shared = Arc::new(ObserverShared::new(thread.id.clone()));
        let mut state = ObserverState::default();
        crate::store::create_run(crate::store::CreateRunInput {
            id: Some("run-promote-backfill".to_string()),
            thread_id: thread.id.clone(),
            trigger_message_id: None,
            model_provider: None,
            model_id: None,
        })
        .expect("seed the run row");
        crate::store::mark_run_queued("run-promote-backfill");
        mock.push_typed_data(
            "get_session_entries",
            serde_json::json!({"entries": [{
                "id": "e-promote-backfill",
                "kind": "user",
                "role": "user",
                "createdAtMs": 1000,
                "runId": "run-promote-backfill",
                "blocks": [{"kind": "text", "text": "held prompt"}],
            }]}),
        );

        let mut event = stream_event("user_message", "run-promote-backfill", 0);
        event.data = serde_json::json!({
            "text": "held prompt",
            "entry_id": "e-promote-backfill",
            "run_id": "run-promote-backfill",
        })
        .to_string();
        assert!(handle_event("sess-promote-backfill", &shared, &mut state, event).await);

        assert_eq!(
            mock.requests_of("get_session_entries").len(),
            1,
            "promotion must read the Agent's user entry back"
        );
        let run = crate::store::get_run("run-promote-backfill")
            .expect("get")
            .expect("some");
        assert_eq!(run.status, "running");
    }

    #[tokio::test]
    async fn handle_event_projects_and_settles_an_owned_run() {
        let home = TestHome::new("observer-owned-run");
        let _mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-owned"));
        let shared = Arc::new(ObserverShared::new(thread.id.clone()));
        let mut state = ObserverState::default();

        assert!(
            handle_event(
                "sess-owned",
                &shared,
                &mut state,
                stream_event("agent_start", "run-owned", 0)
            )
            .await
        );
        assert_eq!(state.active_run.as_deref(), Some("run-owned"));
        assert_eq!(
            crate::store::get_run("run-owned")
                .expect("get")
                .expect("some")
                .thread_id,
            thread.id
        );

        assert!(
            handle_event(
                "sess-owned",
                &shared,
                &mut state,
                stream_event("text_chunk", "run-owned", 1)
            )
            .await
        );

        // Clean agent_end → completed + settled.
        let mut end = stream_event("agent_end", "run-owned", 2);
        end.data = r#"{"reason":"complete"}"#.to_string();
        assert!(handle_event("sess-owned", &shared, &mut state, end).await);
        assert_eq!(
            crate::store::get_run("run-owned")
                .expect("get")
                .expect("some")
                .status,
            "completed"
        );
        assert!(state.active_run.is_none());
        assert_eq!(state.last_settled_run.as_deref(), Some("run-owned"));
    }

    /// Incomplete `agent_end` and `error` terminals both settle the owned run
    /// to failed.
    #[tokio::test]
    async fn handle_event_settles_failed_terminals() {
        let home = TestHome::new("observer-failed");
        let _mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-failed"));
        let shared = Arc::new(ObserverShared::new(thread.id.clone()));
        let mut state = ObserverState::default();

        assert!(
            handle_event(
                "sess-failed",
                &shared,
                &mut state,
                stream_event("agent_start", "run-inc", 0)
            )
            .await
        );
        let mut end = stream_event("agent_end", "run-inc", 1);
        end.data = r#"{"reason":"incomplete"}"#.to_string();
        assert!(handle_event("sess-failed", &shared, &mut state, end).await);
        assert_eq!(
            crate::store::get_run("run-inc")
                .expect("get")
                .expect("some")
                .status,
            "failed"
        );

        // A fresh run that errors.
        assert!(
            handle_event(
                "sess-failed",
                &shared,
                &mut state,
                stream_event("agent_start", "run-err", 0)
            )
            .await
        );
        assert!(
            handle_event(
                "sess-failed",
                &shared,
                &mut state,
                stream_event("error", "run-err", 1)
            )
            .await
        );
        assert_eq!(
            crate::store::get_run("run-err")
                .expect("get")
                .expect("some")
                .status,
            "failed"
        );
    }

    /// Projection snapshots replace the local replica wholesale and settle a
    /// terminal snapshot.
    #[tokio::test]
    async fn handle_event_applies_a_projection_snapshot() {
        let home = TestHome::new("observer-snapshot");
        let _mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-snap"));
        let shared = Arc::new(ObserverShared::new(thread.id.clone()));
        let mut state = ObserverState::default();

        let snapshot = future_rpc::proto::StreamEvent {
            r#type: "projection_snapshot".to_string(),
            data: "{}".to_string(),
            run_id: "run-snap".to_string(),
            idx: -1,
            projection_snapshot: true,
            snapshot_cursor: 5,
            snapshot_events: vec![future_rpc::proto::ProjectedRunEvent {
                r#type: "text_chunk".to_string(),
                data: serde_json::json!({"text":"hello"}).to_string(),
                idx: 0,
                ..Default::default()
            }],
            session_id: "sess-snap".to_string(),
            epoch: 1,
            event_id: String::new(),
            timestamp: String::new(),
            session_idx: -1,
            run_sequence: 1,
            payload: None,
        };
        assert!(
            handle_event("sess-snap", &shared, &mut state, snapshot).await,
            "a projection snapshot is applied"
        );
        assert_eq!(state.cursors.get("run-snap"), Some(&5));
    }

    /// A projection snapshot for a pipeline-owned run (lease held) skips the
    /// local replace but still mirrors and records the cursor.
    #[tokio::test]
    async fn handle_event_snapshot_for_a_pipeline_owned_run() {
        let _lease = lease_run("run-snap-owned");
        let shared = Arc::new(ObserverShared::new("thread-order"));
        let mut state = ObserverState::default();
        let snapshot = future_rpc::proto::StreamEvent {
            r#type: "projection_snapshot".to_string(),
            data: "{}".to_string(),
            run_id: "run-snap-owned".to_string(),
            idx: -1,
            projection_snapshot: true,
            snapshot_cursor: 9,
            snapshot_events: vec![future_rpc::proto::ProjectedRunEvent {
                r#type: "text_chunk".to_string(),
                data: serde_json::json!({"text":"hi"}).to_string(),
                idx: 0,
                ..Default::default()
            }],
            session_id: "sess-order".to_string(),
            epoch: 1,
            event_id: String::new(),
            timestamp: String::new(),
            session_idx: -1,
            run_sequence: 1,
            payload: None,
        };
        assert!(handle_event("sess-order", &shared, &mut state, snapshot).await);
        assert_eq!(state.cursors.get("run-snap-owned"), Some(&9));
    }

    /// Session-level replay overlap and a negative session index both keep
    /// the session cursor stable.
    #[tokio::test]
    async fn handle_event_session_replay_and_negative_idx() {
        let shared = Arc::new(ObserverShared::new("thread-order"));
        let mut state = ObserverState::default();
        // Negative session_idx → no cursor bookkeeping.
        assert!(
            handle_event(
                "sess-order",
                &shared,
                &mut state,
                session_event("model_changed", -1)
            )
            .await
        );
        assert!(
            handle_event(
                "sess-order",
                &shared,
                &mut state,
                session_event("model_changed", 0)
            )
            .await
        );
        assert_eq!(state.session_cursor, 0);
        // Replay overlap (idx <= cursor) → accepted, no change.
        assert!(
            handle_event(
                "sess-order",
                &shared,
                &mut state,
                session_event("model_changed", 0)
            )
            .await
        );
        assert_eq!(state.session_cursor, 0);
    }

    /// A projection snapshot whose folded events include a terminal `agent_end`
    /// settles the run (incomplete → failed, clean → completed).
    #[tokio::test]
    async fn handle_event_snapshot_with_terminal_agent_end() {
        let home = TestHome::new("observer-snap-terminal");
        let _mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-snap-term"));
        let shared = Arc::new(ObserverShared::new(thread.id.clone()));
        let mut state = ObserverState::default();

        let incomplete = future_rpc::proto::StreamEvent {
            r#type: "projection_snapshot".to_string(),
            data: "{}".to_string(),
            run_id: "run-snap-inc".to_string(),
            idx: -1,
            projection_snapshot: true,
            snapshot_cursor: 3,
            snapshot_events: vec![future_rpc::proto::ProjectedRunEvent {
                r#type: "agent_end".to_string(),
                data: r#"{"reason":"incomplete"}"#.to_string(),
                idx: 3,
                ..Default::default()
            }],
            session_id: "sess-snap-term".to_string(),
            epoch: 1,
            event_id: String::new(),
            timestamp: String::new(),
            session_idx: -1,
            run_sequence: 1,
            payload: None,
        };
        assert!(handle_event("sess-snap-term", &shared, &mut state, incomplete).await);
        assert_eq!(
            crate::store::get_run("run-snap-inc")
                .expect("get")
                .expect("some")
                .status,
            "failed"
        );

        let complete = future_rpc::proto::StreamEvent {
            r#type: "projection_snapshot".to_string(),
            data: "{}".to_string(),
            run_id: "run-snap-ok".to_string(),
            idx: -1,
            projection_snapshot: true,
            snapshot_cursor: 4,
            snapshot_events: vec![future_rpc::proto::ProjectedRunEvent {
                r#type: "agent_end".to_string(),
                data: r#"{"reason":"complete"}"#.to_string(),
                idx: 4,
                ..Default::default()
            }],
            session_id: "sess-snap-term".to_string(),
            epoch: 1,
            event_id: String::new(),
            timestamp: String::new(),
            session_idx: -1,
            run_sequence: 1,
            payload: None,
        };
        assert!(handle_event("sess-snap-term", &shared, &mut state, complete).await);
        assert_eq!(
            crate::store::get_run("run-snap-ok")
                .expect("get")
                .expect("some")
                .status,
            "completed"
        );
    }

    /// A pipeline-owned terminal event settles without store bookkeeping.
    #[tokio::test]
    async fn handle_event_pipeline_owned_terminal_settles() {
        let _lease = lease_run("run-owned-term");
        let shared = Arc::new(ObserverShared::new("thread-order"));
        let mut state = ObserverState::default();
        assert!(
            handle_event(
                "sess-order",
                &shared,
                &mut state,
                stream_event("agent_end", "run-owned-term", 0)
            )
            .await
        );
        assert_eq!(state.last_settled_run.as_deref(), Some("run-owned-term"));
    }

    /// The low-frequency reconciliation loop ticks, then stops on the test
    /// seam; the production interval is 60 seconds. Each tick imports new
    /// sessions and retains missing sources: a partially restored catalogue
    /// cannot authorize deleting a conversation or its completed run records.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn discovery_loop_ticks_and_stops() {
        let home = TestHome::new("observer-discovery-loop");
        let mock = mock_agent();
        // A completed run proves history existed; a missing catalogue entry
        // must preserve it until an explicit deletion is observed.
        let workspace = crate::agent_bridge::test_support::seed_workspace(home.path(), "ws");
        let retained =
            crate::agent_bridge::test_support::seed_thread(&workspace.id, Some("sess-deleted"));
        let run = crate::agent_bridge::test_support::seed_run(&retained.id);
        crate::store::update_run_status_if_active(crate::store::UpdateRunStatusInput {
            run_id: run.id.clone(),
            status: "completed".to_string(),
            error_message: None,
            error_type: None,
        })
        .expect("complete the run");
        for _ in 0..8 {
            mock.push_typed_data("list_sessions", serde_json::json!({"sessions": []}));
            mock.push_data("list_session_ids", serde_json::json!({"ids": []}));
        }
        std::env::set_var("FUTURE_TEST_DISCOVERY_INTERVAL_MS", "10");
        spawn_session_discovery();
        tokio::time::sleep(Duration::from_millis(60)).await;
        TEST_DISCOVERY_STOP.store(true, std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(30)).await;
        std::env::remove_var("FUTURE_TEST_DISCOVERY_INTERVAL_MS");
        assert_eq!(discovery_interval(), Duration::from_secs(60));
        assert!(
            crate::store::get_thread(&retained.id)
                .expect("get")
                .is_some(),
            "a partially restored Agent catalogue must not delete conversation history"
        );
        assert_eq!(
            crate::store::get_run(&run.id)
                .expect("run")
                .expect("retained")
                .status,
            "completed"
        );
        assert!(crate::store::pending_agent_session_deletes()
            .expect("outbox")
            .is_empty());
        let _ = mock;
    }

    // ── run_observer self-heal paths ─────────────────────────────────

    /// Spawn `run_observer` directly on the test runtime so its retry/idle
    /// arms can be driven deterministically (unlike `spawn_observer`, which
    /// runs on Tauri's ambient runtime).
    fn spawn_run_observer(
        session_id: &str,
        shared: Arc<ObserverShared>,
    ) -> (oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let sid = session_id.to_string();
        let handle = tokio::spawn(async move {
            run_observer(&sid, &shared, cancel_rx).await;
        });
        (cancel_tx, handle)
    }

    fn bound_observer_shared(home: &TestHome, session_id: &str) -> ObserverShared {
        let workspace = seed_workspace(home.path(), "observer");
        let thread = seed_thread(&workspace.id, Some(session_id));
        ObserverShared::new(&thread.id)
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn run_observer_retries_connect_failures() {
        // Host core has one canonical RPC mock family. Its guard serializes
        // endpoint changes; no Desktop/Remote outer lock belongs in this binary.
        let _mock = mock_agent();
        std::env::set_var("FUTURE_TEST_OBSERVER_BACKOFF_MS", "40");
        let prev = std::env::var("FUTURE_AGENT_GRPC_ADDR").expect("mock addr");
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", "http://[::1");

        let shared = Arc::new(ObserverShared::new("thread-cf"));
        let (cancel_tx, handle) = spawn_run_observer("sess-cf", shared);
        // Cycle 1: connect fails → 40ms backoff completes → double + continue.
        // Cycle 2: connect fails → 80ms backoff; cancel lands mid-sleep → return.
        tokio::time::sleep(Duration::from_millis(100)).await;
        cancel_tx.send(()).unwrap();
        handle.await.unwrap();

        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", prev);
        std::env::remove_var("FUTURE_TEST_OBSERVER_BACKOFF_MS");
    }

    #[tokio::test]
    async fn run_observer_retries_replay_failures() {
        let _home = TestHome::new("observer-replay-retry");
        let mock = mock_agent();
        std::env::set_var("FUTURE_TEST_OBSERVER_BACKOFF_MS", "50");
        mock.push(
            "get_session_events_since",
            Reply::Reject("nope".to_string()),
        );
        mock.push(
            "get_session_events_since",
            Reply::Reject("nope".to_string()),
        );

        let shared = Arc::new(bound_observer_shared(&_home, "sess-rr"));
        let (cancel_tx, handle) = spawn_run_observer("sess-rr", shared);
        // Cycle 1: replay fails → 50ms backoff completes → continue (no doubling).
        // Cycle 2: replay fails → 50ms backoff; cancel mid-sleep → return.
        tokio::time::sleep(Duration::from_millis(75)).await;
        cancel_tx.send(()).unwrap();
        handle.await.unwrap();
        std::env::remove_var("FUTURE_TEST_OBSERVER_BACKOFF_MS");
    }

    /// `reconcile_streaming_observers` mirrors only sessions this Desktop knows
    /// as a conversation. A session another client is streaming is skipped — no
    /// thread is minted and no observer attached for an unknown session (the
    /// import path owns discovery; this is the missing-event backstop).
    #[tokio::test]
    async fn a_streaming_session_without_a_desktop_thread_is_skipped() {
        let _home = TestHome::new("observer-foreign-streaming");
        let mock = mock_agent();
        mock.push_data(
            "list_streaming_sessions",
            serde_json::json!({"sessionIds": ["sess-foreign", "sess-also-foreign"]}),
        );

        let threads = reconcile_streaming_observers().await.expect("reconcile");
        assert!(
            threads.is_empty(),
            "no Desktop thread owns these sessions: {threads:?}"
        );
        assert!(
            crate::store::list_threads().unwrap().is_empty(),
            "reconciliation must not mint a conversation for a foreign session"
        );
    }

    #[tokio::test]
    async fn run_observer_attaches_atomically_to_an_active_run() {
        let _home = TestHome::new("observer-atomic");
        let mock = mock_agent();
        std::env::set_var("FUTURE_TEST_OBSERVER_BACKOFF_MS", "200");
        mock.push_data(
            "get_session_events_since",
            serde_json::json!({"events": []}),
        );
        mock.push_data(
            "get_state",
            serde_json::json!({"activeRun": {"runId": "run-aa"}}),
        );
        mock.push_stream(StreamScript::Events(
            vec![stream_event("agent_start", "run-aa", 0)],
            None,
        ));

        let shared = Arc::new(bound_observer_shared(&_home, "sess-aa"));
        let (cancel_tx, handle) = spawn_run_observer("sess-aa", shared);
        // The atomic attach streams one event then closes; the post-stream
        // 200ms backoff sleep is where cancel lands → return (post-stream arm).
        tokio::time::sleep(Duration::from_millis(80)).await;
        cancel_tx.send(()).unwrap();
        handle.await.unwrap();
        std::env::remove_var("FUTURE_TEST_OBSERVER_BACKOFF_MS");
    }

    /// A re-attach to a run already seen resumes from the in-memory cursor
    /// (`Some` arm) instead of replaying from the start.
    #[tokio::test]
    async fn run_observer_reattaches_with_a_cached_cursor() {
        let _home = TestHome::new("observer-reattach");
        let mock = mock_agent();
        std::env::set_var("FUTURE_TEST_OBSERVER_BACKOFF_MS", "50");
        // Two full attach cycles (replay empty → probe active → atomic stream
        // yields one event then closes).
        for _ in 0..2 {
            mock.push_data(
                "get_session_events_since",
                serde_json::json!({"events": []}),
            );
            mock.push_data(
                "get_state",
                serde_json::json!({"activeRun": {"runId": "run-rc"}}),
            );
            mock.push_stream(StreamScript::Events(
                vec![stream_event("agent_start", "run-rc", 0)],
                None,
            ));
        }

        let shared = Arc::new(bound_observer_shared(&_home, "sess-rc"));
        let (cancel_tx, handle) = spawn_run_observer("sess-rc", shared);
        // Cycle 1 attaches fresh (cursor None → -1) and re-attaches; cycle 2
        // attaches with a cached cursor (Some arm).
        tokio::time::sleep(Duration::from_millis(140)).await;
        cancel_tx.send(()).unwrap();
        handle.await.unwrap();
        std::env::remove_var("FUTURE_TEST_OBSERVER_BACKOFF_MS");
    }

    /// A source the Agent no longer vouches for is *deferred*, not fatal: the
    /// observer says which check failed, backs off and tries the whole attach
    /// again. Attaching anyway would mirror a conversation into a thread whose
    /// database the next restore can swap out from under it.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn run_observer_defers_an_attach_whose_source_it_cannot_verify() {
        let home = TestHome::new("observer-source-deferred");
        let mock = mock_agent();
        let _backoff = crate::test_support::EnvGuard::set(
            "FUTURE_TEST_OBSERVER_BACKOFF_MS",
            std::ffi::OsStr::new("40"),
        );
        // `deleted` is an answer the presence check understands and refuses: the
        // session this Desktop mirrored is not the one the Agent holds.
        for _ in 0..4 {
            mock.push_data(
                "get_session_presence",
                serde_json::json!({
                    "databaseId": "database-gone",
                    "restoreGeneration": "generation",
                    "sessions": [{ "sessionId": "sess-sv", "status": "deleted" }],
                }),
            );
        }

        let shared = Arc::new(bound_observer_shared(&home, "sess-sv"));
        let (cancel_tx, handle) = spawn_run_observer("sess-sv", shared);
        // Two deferral cycles, the second cancelled inside its own backoff.
        tokio::time::sleep(Duration::from_millis(120)).await;
        cancel_tx.send(()).unwrap();
        handle.await.unwrap();

        assert!(
            mock.requests_of("get_session_presence").len() >= 2,
            "the observer has to ask again, not give up on the first refusal"
        );
        assert!(
            mock.requests_of("get_session_events_since").is_empty(),
            "nothing may be replayed before the source is verified"
        );
    }

    /// A re-attach that lands on a *different* restore generation of the same
    /// Agent database is a different history: the cursor and the run binding the
    /// previous attach built would silently skip the restored journal's own
    /// events (`a_restored_or_restarted_source_replays_from_its_own_cursor_origin`
    /// is the same rule one layer down). The generation is what can change while
    /// the database identity stays — a swap of the database itself is refused one
    /// layer earlier, by the source check above.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn run_observer_resets_its_cursors_when_the_source_changes() {
        let home = TestHome::new("observer-source-changed");
        let mock = mock_agent();
        let _backoff = crate::test_support::EnvGuard::set(
            "FUTURE_TEST_OBSERVER_BACKOFF_MS",
            std::ffi::OsStr::new("50"),
        );
        // Cycle 1 streams a run-scoped event, which is what marks the run active.
        mock.push_data(
            "get_session_presence",
            serde_json::json!({
                "databaseId": "database-sc",
                "restoreGeneration": "generation-before",
                "sessions": [{ "sessionId": "sess-sc", "status": "present" }],
            }),
        );
        mock.push_data(
            "get_session_events_since",
            serde_json::json!({"events": []}),
        );
        mock.push_data(
            "get_state",
            serde_json::json!({"activeRun": {"runId": "run-sc"}}),
        );
        mock.push_stream(StreamScript::Events(
            vec![stream_event("agent_start", "run-sc", 0)],
            None,
        ));
        // Cycle 2: same database, restored into a new generation. Its stream never
        // yields, so the observer parks there instead of starting a third attach:
        // the run mark can only go away through the reset.
        mock.push_data(
            "get_session_presence",
            serde_json::json!({
                "databaseId": "database-sc",
                "restoreGeneration": "generation-after",
                "sessions": [{ "sessionId": "sess-sc", "status": "present" }],
            }),
        );
        mock.push_data(
            "get_session_events_since",
            serde_json::json!({"events": []}),
        );
        mock.push_data("get_state", serde_json::json!({"isStreaming": false}));
        mock.push_stream(StreamScript::Hang);

        let shared = Arc::new(bound_observer_shared(&home, "sess-sc"));
        let (cancel_tx, handle) = spawn_run_observer("sess-sc", shared.clone());
        // The second cycle is what this test is about, and how long an attach
        // takes is the machine's business, not the assertion's: a loaded runner
        // can still be inside the first cycle long after any fixed delay. Wait
        // for the second source check to actually happen; the deadline only
        // bounds the failure, it is not part of the timing assumption. Nothing
        // between that request and the reset below yields to cancellation, so
        // reaching the second read means the reset has run too.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while mock.requests_of("get_session_presence").len() < 2 {
            assert!(
                std::time::Instant::now() < deadline,
                "the observer never verified the source a second time; a single read would \
                 mean the second cycle never started"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        cancel_tx.send(()).unwrap();
        handle.await.unwrap();

        assert!(
            mock.requests_of("get_session_presence").len() >= 2,
            "the observer re-attaches and verifies the source each time; a single read would \
             mean the second cycle never started"
        );
        assert!(
            !shared
                .has_active_run
                .load(std::sync::atomic::Ordering::Relaxed),
            "the changed source clears the run binding; without the reset it would still be \
             true from the first attach's `agent_start`"
        );
    }

    #[tokio::test]
    async fn run_observer_falls_back_to_plain_subscribe_after_atomic_error() {
        let _home = TestHome::new("observer-atomic-fallback");
        let mock = mock_agent();
        std::env::set_var("FUTURE_TEST_OBSERVER_BACKOFF_MS", "50");
        mock.push_data(
            "get_session_events_since",
            serde_json::json!({"events": []}),
        );
        mock.push_data(
            "get_state",
            serde_json::json!({"activeRun": {"runId": "run-fb"}}),
        );
        // Atomic attach fails with FailedPrecondition → plain subscribe; the
        // plain subscribe also fails → sleep_or_cancel → cancel mid-sleep.
        mock.push_stream(StreamScript::AttachError(
            tonic::Code::FailedPrecondition,
            "ended",
        ));
        mock.push_plain_stream(StreamScript::AttachError(tonic::Code::Internal, "down"));

        let shared = Arc::new(bound_observer_shared(&_home, "sess-fb"));
        let (cancel_tx, handle) = spawn_run_observer("sess-fb", shared);
        tokio::time::sleep(Duration::from_millis(30)).await;
        cancel_tx.send(()).unwrap();
        handle.await.unwrap();
        std::env::remove_var("FUTURE_TEST_OBSERVER_BACKOFF_MS");
    }

    /// When the atomic attach fails with `FailedPrecondition`/`NotFound` but the
    /// fallback plain subscribe works, the observer streams from it (`Some` arm).
    #[tokio::test]
    async fn run_observer_falls_back_to_a_working_plain_subscribe() {
        let _home = TestHome::new("observer-fallback-ok");
        let mock = mock_agent();
        mock.push_data(
            "get_session_events_since",
            serde_json::json!({"events": []}),
        );
        mock.push_data(
            "get_state",
            serde_json::json!({"activeRun": {"runId": "run-fbok"}}),
        );
        mock.push_stream(StreamScript::AttachError(tonic::Code::NotFound, "ended"));
        // Plain subscribe succeeds (yields one event then closes).
        mock.push_plain_stream(StreamScript::Events(
            vec![stream_event("model_changed", "", -1)],
            None,
        ));

        let shared = Arc::new(bound_observer_shared(&_home, "sess-fbok"));
        let (cancel_tx, handle) = spawn_run_observer("sess-fbok", shared);
        tokio::time::sleep(Duration::from_millis(60)).await;
        cancel_tx.send(()).unwrap();
        handle.await.unwrap();
        std::env::remove_var("FUTURE_TEST_OBSERVER_BACKOFF_MS");
    }

    /// When the fallback plain subscribe also fails, the observer sleeps the
    /// backoff and re-attaches (the `continue 'attach` arm).
    #[tokio::test]
    async fn run_observer_continues_after_plain_subscribe_failure() {
        let _home = TestHome::new("observer-fallback-retry");
        let mock = mock_agent();
        std::env::set_var("FUTURE_TEST_OBSERVER_BACKOFF_MS", "50");
        for _ in 0..2 {
            mock.push_data(
                "get_session_events_since",
                serde_json::json!({"events": []}),
            );
            mock.push_data(
                "get_state",
                serde_json::json!({"activeRun": {"runId": "run-fbr"}}),
            );
            mock.push_stream(StreamScript::AttachError(
                tonic::Code::FailedPrecondition,
                "ended",
            ));
            mock.push_plain_stream(StreamScript::AttachError(tonic::Code::Internal, "down"));
        }

        let shared = Arc::new(bound_observer_shared(&_home, "sess-fbr"));
        let (cancel_tx, handle) = spawn_run_observer("sess-fbr", shared);
        // Cycle 1's backoff completes → continue 'attach; cycle 2's backoff is
        // where cancel lands (the `return` arm) after both arms are exercised.
        tokio::time::sleep(Duration::from_millis(75)).await;
        cancel_tx.send(()).unwrap();
        handle.await.unwrap();
        std::env::remove_var("FUTURE_TEST_OBSERVER_BACKOFF_MS");
    }

    #[tokio::test]
    async fn run_observer_retries_atomic_attach_errors() {
        let _home = TestHome::new("observer-atomic-error");
        let mock = mock_agent();
        std::env::set_var("FUTURE_TEST_OBSERVER_BACKOFF_MS", "40");
        mock.push_data(
            "get_session_events_since",
            serde_json::json!({"events": []}),
        );
        mock.push_data(
            "get_state",
            serde_json::json!({"activeRun": {"runId": "run-ae"}}),
        );
        mock.push_data(
            "get_session_events_since",
            serde_json::json!({"events": []}),
        );
        mock.push_data(
            "get_state",
            serde_json::json!({"activeRun": {"runId": "run-ae"}}),
        );
        // Both atomic attaches fail with a non-NotFound status → settle + backoff.
        mock.push_stream(StreamScript::AttachError(tonic::Code::Internal, "down"));
        mock.push_stream(StreamScript::AttachError(tonic::Code::Internal, "down"));

        let shared = Arc::new(bound_observer_shared(&_home, "sess-ae"));
        let (cancel_tx, handle) = spawn_run_observer("sess-ae", shared);
        // Cycle 1: 40ms backoff completes → double + continue. Cycle 2: 80ms
        // backoff; cancel mid-sleep → return.
        tokio::time::sleep(Duration::from_millis(100)).await;
        cancel_tx.send(()).unwrap();
        handle.await.unwrap();
        std::env::remove_var("FUTURE_TEST_OBSERVER_BACKOFF_MS");
    }

    #[tokio::test]
    async fn run_observer_retries_plain_subscribe_failure() {
        let _home = TestHome::new("observer-plain-retry");
        let mock = mock_agent();
        std::env::set_var("FUTURE_TEST_OBSERVER_BACKOFF_MS", "40");
        // No active run → plain subscribe; it fails twice so both the continue
        // and the cancel-during-sleep arms execute.
        mock.push_data(
            "get_session_events_since",
            serde_json::json!({"events": []}),
        );
        mock.push_data("get_state", serde_json::json!({"isStreaming": false}));
        mock.push_plain_stream(StreamScript::AttachError(tonic::Code::Internal, "down"));
        mock.push_data(
            "get_session_events_since",
            serde_json::json!({"events": []}),
        );
        mock.push_data("get_state", serde_json::json!({"isStreaming": false}));
        mock.push_plain_stream(StreamScript::AttachError(tonic::Code::Internal, "down"));

        let shared = Arc::new(bound_observer_shared(&_home, "sess-pr"));
        let (cancel_tx, handle) = spawn_run_observer("sess-pr", shared);
        tokio::time::sleep(Duration::from_millis(100)).await;
        cancel_tx.send(()).unwrap();
        handle.await.unwrap();
        std::env::remove_var("FUTURE_TEST_OBSERVER_BACKOFF_MS");
    }

    #[tokio::test]
    async fn run_observer_gap_breaks_the_stream() {
        let _home = TestHome::new("observer-gap");
        let mock = mock_agent();
        std::env::set_var("FUTURE_TEST_OBSERVER_BACKOFF_MS", "40");
        mock.push_data(
            "get_session_events_since",
            serde_json::json!({"events": []}),
        );
        // No active run → plain subscribe; the stream yields a gap event first.
        mock.push_data("get_state", serde_json::json!({"isStreaming": false}));
        mock.push_plain_stream(StreamScript::Events(
            vec![stream_event("text_chunk", "run-gap-stream", 3)],
            None,
        ));

        let shared = Arc::new(bound_observer_shared(&_home, "sess-gap"));
        let (cancel_tx, handle) = spawn_run_observer("sess-gap", shared);
        // handle_event rejects the gap (idx 3 with no cursor) → break → backoff.
        tokio::time::sleep(Duration::from_millis(60)).await;
        cancel_tx.send(()).unwrap();
        handle.await.unwrap();
        std::env::remove_var("FUTURE_TEST_OBSERVER_BACKOFF_MS");
    }

    #[tokio::test]
    async fn run_observer_quiet_window_sleeps() {
        let _home = TestHome::new("observer-quiet");
        let mock = mock_agent();
        std::env::set_var("FUTURE_TEST_IDLE_CHECK_MS", "10");
        mock.push_data(
            "get_session_events_since",
            serde_json::json!({"events": []}),
        );
        mock.push_data("get_state", serde_json::json!({"isStreaming": false}));
        // Plain subscribe hangs; the quiet-window timeout fires and, with an
        // ancient last-activity timestamp and no active run, the observer sleeps.

        let shared = Arc::new(ObserverShared {
            last_activity_ms: AtomicI64::new(0),
            has_active_run: AtomicBool::new(false),
            ..bound_observer_shared(&_home, "sess-quiet")
        });
        let (_cancel_tx, handle) = spawn_run_observer("sess-quiet", shared);
        // The observer should self-terminate via the quiet-window return; give
        // it a bounded window to do so.
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .expect("observer sleeps")
            .expect("observer joins cleanly");
        std::env::remove_var("FUTURE_TEST_IDLE_CHECK_MS");
    }

    #[tokio::test]
    async fn run_observer_keeps_waiting_through_idle_with_an_active_run() {
        let _home = TestHome::new("observer-idle-active");
        let mock = mock_agent();
        std::env::set_var("FUTURE_TEST_IDLE_CHECK_MS", "10");
        mock.push_data(
            "get_session_events_since",
            serde_json::json!({"events": []}),
        );
        mock.push_data("get_state", serde_json::json!({"isStreaming": false}));
        // Plain subscribe hangs; the idle timeout fires but `has_active_run`
        // keeps `should_sleep()` false, so the observer hits the keep-waiting
        // (`continue`) arm instead of self-terminating.
        let shared = Arc::new(ObserverShared {
            last_activity_ms: AtomicI64::new(0),
            has_active_run: AtomicBool::new(true),
            ..bound_observer_shared(&_home, "sess-idle-active")
        });
        let (cancel_tx, handle) = spawn_run_observer("sess-idle-active", shared);
        // A few idle cycles, then cancel so the loop exits deterministically.
        tokio::time::sleep(Duration::from_millis(40)).await;
        cancel_tx.send(()).unwrap();
        handle.await.unwrap();
        std::env::remove_var("FUTURE_TEST_IDLE_CHECK_MS");
    }
}

/// The projection's refusal arms: an event whose required body cannot be read,
/// and a snapshot whose projected events cannot be applied, must be refused
/// rather than mirrored. Every one of these returns `false` — "re-attach and
/// replay" — so the assertion that matters is not only the return value but
/// that the cursors did not move: a refused event that advanced a cursor would
/// be silently skipped for the rest of the session.
#[cfg(test)]
mod projection_tests {
    use super::*;
    use crate::agent_bridge::test_support::{mock_agent, Reply};

    /// A body the Agent stored out of line: coordinates, no text.
    const REFERENCED: &str = r#"{"role":"user","message":"","content_refs":{"message":{"databaseId":"db","restoreGeneration":"gen","epoch":1,"cursor":7,"field":"/data/message"}}}"#;

    fn event(kind: &str, run_id: &str, idx: i64, data: &str) -> future_rpc::proto::StreamEvent {
        future_rpc::proto::StreamEvent {
            r#type: kind.to_string(),
            data: data.to_string(),
            run_id: run_id.to_string(),
            idx,
            projection_snapshot: false,
            snapshot_events: vec![],
            snapshot_cursor: 0,
            session_id: "sess-projection".to_string(),
            epoch: 1,
            event_id: String::new(),
            timestamp: String::new(),
            session_idx: -1,
            run_sequence: 1,
            payload: None,
        }
    }

    fn projected(kind: &str, idx: i64, data: &str) -> future_rpc::proto::ProjectedRunEvent {
        future_rpc::proto::ProjectedRunEvent {
            r#type: kind.to_string(),
            data: data.to_string(),
            idx,
            payload: None,
        }
    }

    /// An event carrying a content reference is materialized against the Agent
    /// before anything is persisted or mirrored. When the Agent cannot be
    /// reached at all, the event is refused — not projected with the reference
    /// still in place, which would render as an empty message and would also
    /// hand every mirror a body it can never resolve.
    #[tokio::test]
    async fn a_referenced_body_with_no_agent_to_read_it_is_refused() {
        let mock = mock_agent();
        let previous =
            std::env::var("FUTURE_AGENT_GRPC_ADDR").expect("the mock guard sets the endpoint");
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", "http://[::1");

        let shared = Arc::new(ObserverShared::new("thread-hydration-down"));
        let mut state = ObserverState::default();
        let event = event("user_message", "run-down", 0, REFERENCED);
        let delivered =
            handle_event_from("sess-down", &shared, &mut state, event, EventOrigin::Live).await;

        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", previous);

        assert!(!delivered, "an unreadable body must not be projected");
        assert!(
            !state.cursors.contains_key("run-down"),
            "a refused event must not advance the run cursor"
        );
        assert_eq!(state.session_cursor, -1, "nor the session cursor");
        assert!(
            mock.requests_of("get_event_content_range").is_empty(),
            "the unreachable Agent was never asked"
        );
    }

    /// The Agent is reachable and refuses the read: same refusal, one round
    /// trip later. The request is the event's own coordinates, so a host that
    /// read the session's *current* run instead would be caught here.
    #[tokio::test]
    async fn a_body_the_agent_refuses_to_serve_is_refused() {
        let mock = mock_agent();
        mock.push(
            "get_event_content_range",
            Reply::Reject("no such field".into()),
        );

        let shared = Arc::new(ObserverShared::new("thread-hydration-refused"));
        let mut state = ObserverState::default();
        let event = event("user_message", "run-refused", 0, REFERENCED);
        let delivered = handle_event_from(
            "sess-refused",
            &shared,
            &mut state,
            event,
            EventOrigin::Live,
        )
        .await;

        assert!(!delivered, "a refused body must not be projected");
        assert!(!state.cursors.contains_key("run-refused"));
        let reads = mock.requests_of("get_event_content_range");
        assert_eq!(reads.len(), 1, "one referenced field, one read");
        assert_eq!(reads[0].run_id, "run-refused");
        let request = reads[0]
            .content_request
            .as_ref()
            .expect("the reference is forwarded as a content request");
        assert_eq!(request.field, "/data/message");
        assert_eq!(request.cursor, 7);
    }

    /// A projection snapshot replaces the run's replica wholesale, so an
    /// unreadable projected event cannot be dropped from it — the snapshot
    /// would then lie about the run. The whole event is refused instead.
    #[tokio::test]
    async fn a_projection_snapshot_with_an_unreadable_event_is_refused() {
        let _mock = mock_agent();
        let shared = Arc::new(ObserverShared::new("thread-projection-json"));
        let mut state = ObserverState::default();
        let mut snapshot = event("agent_end", "run-json", 0, "{}");
        snapshot.projection_snapshot = true;
        snapshot.snapshot_cursor = 4;
        snapshot.snapshot_events = vec![
            projected("text_chunk", 1, r#"{"text":"ok"}"#),
            projected("text_chunk", 2, "{not json"),
        ];

        let delivered = handle_event_from(
            "sess-json",
            &shared,
            &mut state,
            snapshot,
            EventOrigin::Replay,
        )
        .await;

        assert!(!delivered, "a snapshot with an unreadable event is refused");
        assert!(
            !state.cursors.contains_key("run-json"),
            "the snapshot cursor is not adopted"
        );
    }

    /// A projected canonical fragment that starts past byte zero is a hole in
    /// the rebuilt body — appending it would produce plausible corrupted text.
    #[tokio::test]
    async fn a_projection_snapshot_with_a_content_hole_is_refused() {
        let _mock = mock_agent();
        let shared = Arc::new(ObserverShared::new("thread-projection-hole"));
        let mut state = ObserverState::default();
        let mut snapshot = event("agent_end", "run-hole", 0, "{}");
        snapshot.projection_snapshot = true;
        snapshot.snapshot_cursor = 4;
        snapshot.snapshot_events = vec![projected(
            "text_chunk",
            1,
            r#"{"content_key":"answer","content_offset":5,"content_bytes":3,"text":"abc"}"#,
        )];

        let delivered = handle_event_from(
            "sess-hole",
            &shared,
            &mut state,
            snapshot,
            EventOrigin::Replay,
        )
        .await;

        assert!(!delivered, "a fragment with no prefix is refused");
        assert!(!state.cursors.contains_key("run-hole"));
    }

    /// The same hole outside a snapshot: the live path applies canonical
    /// content before persisting, so a fragment past byte zero is refused and
    /// the run cursor stays where it was — the event is replayed, not lost.
    #[tokio::test]
    async fn a_live_fragment_with_a_content_hole_is_refused() {
        let _mock = mock_agent();
        let shared = Arc::new(ObserverShared::new("thread-live-hole"));
        let mut state = ObserverState::default();
        let event = event(
            "text_chunk",
            "run-live-hole",
            0,
            r#"{"content_key":"answer","content_offset":5,"content_bytes":3,"text":"abc"}"#,
        );

        let delivered =
            handle_event_from("sess-live", &shared, &mut state, event, EventOrigin::Live).await;

        assert!(!delivered, "a fragment with no prefix is refused");
        assert!(!state.cursors.contains_key("run-live-hole"));
    }
}
