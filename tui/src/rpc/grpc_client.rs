//! gRPC client — port of `tui/src/rpc/grpc-client.ts` `GrpcClient`.
//!
//! The TS client keeps a persistent `StreamEvents` subscription with reconnect
//! (1 s `tryConnect` polling, 3 consecutive-failure channel reset), a 10 s
//! heartbeat, and a 5 s first-data watchdog. This port reproduces all of it
//! with tonic + tokio, but adds exponential backoff to the reconnect poll and
//! makes the heartbeat tear down only on a *definitive* transport failure:
//! under CPU contention the client's own wall-clock timeouts otherwise fire
//! spuriously, and the resulting reconnect churn is self-sustaining.
//!
//!   - the stream is driven by a long-lived manager task spawned by the
//!     client (restarted on session change / reconnect)
//!   - parsed events are pushed into an `UnboundedSender<AgentEvent>` owned
//!     by the caller (the app loop)
//!   - connection-state changes are signalled through a `watch` channel
//!   - unary calls reuse the CLI port's per-call connect + deadline pattern
//!     (tonic `Endpoint::timeout`), which also makes the TS "recreate the
//!     channel after 3 failures" step a no-op — every call already gets a
//!     fresh channel.
//!
//! Like the TS client, transport failures and `success:false` responses
//! surface as plain `String` messages.

use crate::approval_mode::ApprovalMode;
use crate::rpc::provider_types::{
    parse_providers_response, validate_provider_input, ProviderInfo, ProviderInput,
};
use crate::rpc::types::{
    AgentEvent, CompactAck, ModelInfo, ProjectedRunEvent, RpcSessionState, RunAck,
    SessionEntriesPage, SessionSummary,
};
use future_rpc::connection::ConnectionError;
use future_rpc::proto::{Attachment, RpcCommand, StreamEvent, StreamRequest};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, watch, Notify};
use uuid::Uuid;

/// Default gRPC deadline (seconds) for unary calls (grpc-client.ts
/// `GRPC_DEADLINE_SEC`).
const GRPC_DEADLINE_SEC: u64 = 30;
/// `tryConnect` timeout (seconds).
const TRY_CONNECT_TIMEOUT_SEC: u64 = 3;
/// First-data watchdog: if the stream delivers nothing within 5 s the
/// underlying channel is likely stuck — cancel and reconnect.
const CONNECT_WATCHDOG_MS: u64 = 5_000;
/// Reconnect backoff: the delay between reconnect attempts. Starts at the
/// base and doubles on each failed attempt up to the cap. Without a cap a
/// CPU-starved TUI (another process hogging the machine) flapped
/// "lost/reconnected" every poll interval, and the reconnect churn itself
/// then kept the runtime too busy to ever complete a healthy handshake — a
/// self-sustaining storm that outlived the original CPU pressure.
const RECONNECT_BACKOFF_BASE_MS: u64 = 1_000;
const RECONNECT_BACKOFF_MAX_MS: u64 = 30_000;
/// A connection is "stable" (backoff resets to base) once it has stayed up
/// this long, so a drop after a long stable period reconnects promptly while
/// a rapid connect/flap keeps backing off. Tests shorten it so the stable-reset
/// path is exercisable without a multi-second wait.
#[cfg(not(test))]
const RECONNECT_STABLE_MS: u64 = 15_000;
#[cfg(test)]
const RECONNECT_STABLE_MS: u64 = 200;
/// Heartbeat interval (silent-disconnection detection). Tests run it fast
/// so the dead-agent path is exercisable without multi-second waits.
#[cfg(not(test))]
const HEARTBEAT_MS: u64 = 10_000;
#[cfg(test)]
const HEARTBEAT_MS: u64 = 50;
/// How long `call` waits for the event stream to deliver its first frame.
const CALL_CONNECT_WAIT_MS: u64 = 5_000;
/// Exchanges in a conversation's *first* page — the read a switch waits for.
///
/// Three, not ten: what a reader needs the moment a conversation opens is its
/// tail, and the rest is a scroll away. Measured on a 147-conversation store, a
/// first read costs **33.7 ms median instead of 49.3 ms**, and on the
/// conversations where it bites at all it ships 62 rows instead of 193 (26
/// instead of 66, 82 instead of 124). It does *not* help a conversation whose
/// history is one or two huge turns — there three exchanges already is the
/// whole transcript, and the page is bounded by the entries in it, not by their
/// number (541 rows, 310 ms either way); that one needs a page bounded by rows.
const HISTORY_TAIL_EXCHANGES: i64 = 3;

/// User exchanges per page *above* the tail, and the size every page used to be.
///
/// A page-up is deliberate and a reader wants a screenful for it, so it still
/// asks for ten while the first page asks for three.
const HISTORY_PAGE_EXCHANGES: i64 = 10;

/// `String(Date.now())` — millisecond epoch, used as the request correlation id.
fn now_id() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .to_string()
}

/// `crypto.randomUUID().replaceAll("-", "")` — hex uuid without dashes.
pub(crate) fn uuid_hex() -> String {
    Uuid::new_v4().simple().to_string()
}

/// Mirrors the TS `isTransport` check on the error message.
fn is_transport_error(msg: &str) -> bool {
    msg.contains("transport")
        || msg.contains("14 UNAVAILABLE")
        || msg.contains("Connect Failed")
        || msg.contains("ECONNREFUSED")
}

/// Explicit TCP override, otherwise automatic per-user local IPC discovery.
pub fn grpc_addr() -> String {
    std::env::var("FUTURE_AGENT_GRPC_ADDR")
        .unwrap_or_else(|_| future_rpc::transport::AUTO_ENDPOINT.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunStatus {
    Queued,
    Running,
    Terminal,
}

/// Client state shared between the app loop and the stream manager task.
struct ClientState {
    connected: bool,
    current_session_id: String,
    active_run_id: Option<String>,
    /// The most recent run of this session, kept after the run ends: the
    /// run-scoped reads (`list_tool_calls` / `get_tool_output`) are asked for
    /// exactly when a run has finished and `active_run_id` is already `None`.
    last_run_id: Option<String>,
    runs: HashMap<String, RunStatus>,
    agent_instance_id: Option<String>,
    lost_queued_run_ids: Vec<String>,
}

#[cfg(test)]
#[derive(Default)]
struct TestHooks {
    before_empty_wait: Option<Arc<tokio::sync::Barrier>>,
}

struct Inner {
    addr: String,
    state: Mutex<ClientState>,
    /// Parsed stream events — consumed by the app loop.
    event_tx: mpsc::UnboundedSender<AgentEvent>,
    /// Connection-change notifications (mirrors `notifyConnectionChange`).
    conn_tx: watch::Sender<bool>,
    /// Poke counter — bumped by `connect_events`/session changes to wake the
    /// stream manager (wakes it even when the value is unchanged, so a plain
    /// `Notify` cannot drop the wakeup).
    poke_count: AtomicU64,
    poke_notify: Notify,
    #[cfg(test)]
    before_empty_wait: Mutex<Option<Arc<tokio::sync::Barrier>>>,
    #[cfg(test)]
    before_reconnect_wait: Mutex<Option<Arc<tokio::sync::Barrier>>>,
    #[cfg(test)]
    before_subscribe_wait: Mutex<Option<Arc<tokio::sync::Barrier>>>,
    #[cfg(test)]
    before_stable_reset: Mutex<Option<Arc<tokio::sync::Barrier>>>,
    #[cfg(test)]
    subscription_attempts: Mutex<Vec<String>>,
    #[cfg(test)]
    connection_edges: Mutex<Vec<bool>>,
    /// Permanent stop (disconnect).
    stop: AtomicBool,
    stop_notify: Notify,
    /// Reconnect backoff delay in milliseconds — grows on each failed
    /// reconnect, resets on a stable connection or session change.
    backoff_ms: AtomicU64,
}

/// gRPC client for FutureAgent (port of `GrpcClient`).
///
/// The client is shared between the app loop and spawned tasks via `Arc`;
/// the event stream receiver and connection-change watch are split out by
/// `new()` (a single-consumer receiver cannot live behind a shared `Arc`).
pub struct GrpcClient {
    inner: Arc<Inner>,
    no_context_files: bool,
}

impl GrpcClient {
    /// Create a client bound to `addr` (default `localhost:50051`). Returns
    /// the client plus its event stream receiver and connection-change watch
    /// (initial value `false`), both meant for the app's event loop.
    pub fn new(
        addr: &str,
    ) -> (
        GrpcClient,
        mpsc::UnboundedReceiver<AgentEvent>,
        watch::Receiver<bool>,
    ) {
        Self::new_inner(
            addr,
            #[cfg(test)]
            TestHooks::default(),
        )
    }

    // Both entry paths initialize all state before spawning either task.
    // Startup gates must be supplied here: installing one after `new` returns
    // races the manager's first iteration on a multi-thread runtime.
    fn new_inner(
        addr: &str,
        #[cfg(test)] hooks: TestHooks,
    ) -> (
        GrpcClient,
        mpsc::UnboundedReceiver<AgentEvent>,
        watch::Receiver<bool>,
    ) {
        let (event_tx, events) = mpsc::unbounded_channel();
        let (conn_tx, connection_changes) = watch::channel(false);
        let inner = Arc::new(Inner {
            addr: addr.to_string(),
            state: Mutex::new(ClientState {
                connected: false,
                current_session_id: String::new(),
                active_run_id: None,
                last_run_id: None,
                runs: HashMap::new(),
                agent_instance_id: None,
                lost_queued_run_ids: Vec::new(),
            }),
            event_tx,
            conn_tx,
            poke_count: AtomicU64::new(0),
            poke_notify: Notify::new(),
            #[cfg(test)]
            before_empty_wait: Mutex::new(hooks.before_empty_wait),
            #[cfg(test)]
            before_reconnect_wait: Mutex::new(None),
            #[cfg(test)]
            before_subscribe_wait: Mutex::new(None),
            #[cfg(test)]
            before_stable_reset: Mutex::new(None),
            #[cfg(test)]
            subscription_attempts: Mutex::new(Vec::new()),
            #[cfg(test)]
            connection_edges: Mutex::new(Vec::new()),
            stop: AtomicBool::new(false),
            stop_notify: Notify::new(),
            backoff_ms: AtomicU64::new(RECONNECT_BACKOFF_BASE_MS),
        });

        // Stream manager: subscribes to the current session's event stream,
        // reconnects on failure (1 s tryConnect polling), restarts when the
        // session changes or `connect_events` is called.
        spawn_stream_manager(inner.clone());
        // Heartbeat: detects silent disconnections (agent SIGKILL'd).
        spawn_heartbeat(inner.clone());

        (
            GrpcClient {
                inner,
                no_context_files: false,
            },
            events,
            connection_changes,
        )
    }

    /// Keep the CLI opt-out across /new, switch, fork and agent reconnects.
    pub fn with_no_context_files(mut self, disabled: bool) -> Self {
        self.no_context_files = disabled;
        self
    }

    // ─── Connection state ──────────────────────────────────────────────

    /// `isConnected()`.
    pub fn is_connected(&self) -> bool {
        self.inner.state.lock().connected
    }

    /// `getCurrentSessionId()`.
    pub fn get_current_session_id(&self) -> String {
        self.inner.state.lock().current_session_id.clone()
    }

    /// `setCurrentSessionId(sessionId)` — clears the run bookkeeping and
    /// wakes the stream manager (session changed → resubscribe).
    pub fn set_current_session_id(&self, session_id: &str) {
        {
            let mut st = self.inner.state.lock();
            st.current_session_id = session_id.to_string();
            st.active_run_id = None;
            st.last_run_id = None;
            st.runs.clear();
        }
        self.poke();
    }

    /// `connectEvents()` — cancel the existing stream and resubscribe.
    pub fn connect_events(&self) {
        self.poke();
    }

    /// `disconnect()` — stop the stream + heartbeat and mark disconnected.
    pub fn disconnect(&self) {
        self.inner.stop.store(true, Ordering::SeqCst);
        self.inner.stop_notify.notify_waiters();
        self.inner.state.lock().connected = false;
    }

    fn poke(&self) {
        self.inner.poke_count.fetch_add(1, Ordering::SeqCst);
        self.inner.poke_notify.notify_waiters();
    }

    // ─── Event streaming ───────────────────────────────────────────────

    /// Lightweight connectivity check (`tryConnect`): `get_agent_readiness`
    /// unary with a 3 s deadline. Returns true if the agent is reachable.
    ///
    /// The check must stay as cheap as the question it asks ("is the agent
    /// there?"). It used to send `list_models`, which resolves every catalog
    /// model against the registry — half a second of agent CPU per probe,
    /// paid on each 1 s `wait_for_agent` retry and on every 10 s heartbeat.
    /// `get_agent_readiness` exists for exactly this: it reports the agent's
    /// identity and version without touching session hydration, skill
    /// discovery or the model catalog.
    pub async fn try_connect(&self) -> bool {
        let cmd = RpcCommand {
            id: now_id(),
            r#type: "get_agent_readiness".to_string(),
            ..Default::default()
        };
        execute_unary(&self.inner.addr, cmd, TRY_CONNECT_TIMEOUT_SEC)
            .await
            .is_ok()
    }

    /// `takeLostQueuedRunIds()` — queued work lost across an agent restart.
    pub fn take_lost_queued_run_ids(&self) -> Vec<String> {
        let mut st = self.inner.state.lock();
        std::mem::take(&mut st.lost_queued_run_ids)
    }

    /// `hasRunningRun()`.
    pub fn has_running_run(&self) -> bool {
        self.inner
            .state
            .lock()
            .runs
            .values()
            .any(|s| *s == RunStatus::Running)
    }

    // ─── RPC call helper ───────────────────────────────────────────────

    /// `call(type, cmd)` — injects `id`/`type`/`sessionId` (from the current
    /// session) into `cmd`, waits up to 5 s for the stream to connect when
    /// disconnected, executes with a 30 s deadline, and parses the JSON data
    /// payload (typed-first decode, `Null` when empty or non-JSON).
    async fn call(&self, r#type: &str, mut cmd: RpcCommand) -> Result<Value, String> {
        // Wait for connection if not yet connected (first call or
        // reconnecting): await the event stream's first frame, bounded by 5 s.
        // With no session yet (startup), skip the wait — the TS
        // `Promise.race([connectPromise, timeout])` resolves immediately when
        // `connectPromise` is null (connectEvents returns early on an empty
        // session id).
        if !self.is_connected() && !self.inner.state.lock().current_session_id.is_empty() {
            self.wait_connected(CALL_CONNECT_WAIT_MS).await;
        }

        {
            let st = self.inner.state.lock();
            cmd.id = now_id();
            cmd.r#type = r#type.to_string();
            // TS: `sessionId: this.currentSessionId || undefined` spread
            // BEFORE `...cmd` — an explicit sessionId in cmd wins.
            // `new_session` must stay session-less: the agent treats a
            // non-empty session_id as "create THIS id" and restores its
            // persisted entries, so inheriting the current id would hand
            // back the same session with its full history (TS expressed
            // this as `sessionId: undefined` overriding the spread).
            if cmd.session_id.is_empty()
                && !st.current_session_id.is_empty()
                && r#type != "new_session"
            {
                cmd.session_id = st.current_session_id.clone();
            }
        }

        // Apply the opt-out to the exact session this request addresses, even
        // after /new or reconnect. Fail closed: an older/unavailable agent must
        // not receive a prompt with project instructions unexpectedly enabled.
        if self.no_context_files
            && !cmd.session_id.is_empty()
            && matches!(r#type, "prompt" | "get_state" | "reload_config")
        {
            execute_unary(
                &self.inner.addr,
                RpcCommand {
                    id: now_id(),
                    r#type: "set_context_files".to_string(),
                    session_id: cmd.session_id.clone(),
                    enabled: false,
                    ..Default::default()
                },
                GRPC_DEADLINE_SEC,
            )
            .await?;
        }
        let result = execute_unary(&self.inner.addr, cmd, GRPC_DEADLINE_SEC).await;
        if let Err(ref err) = result {
            // On transport error, trigger reconnect so the stream comes back.
            // Don't retry the call — for non-idempotent commands like 'prompt'
            // the request may have already reached the agent. When the stream
            // still reports connected, a transient unary failure must NOT tear
            // down the working stream (TS comment).
            if is_transport_error(err) && !self.is_connected() {
                self.connect_events();
            }
        }
        result
    }

    /// Wait (bounded) for the event stream to deliver its first frame.
    async fn wait_connected(&self, max_ms: u64) {
        let mut rx = self.inner.conn_tx.subscribe();
        // wait_for returns on the first `true`; a closed channel (teardown)
        // errors out of it — either way the timeout caps the wait.
        let _ = tokio::time::timeout(
            Duration::from_millis(max_ms),
            rx.wait_for(|connected| *connected),
        )
        .await;
    }

    // ─── Session management ────────────────────────────────────────────

    /// `newSession(opts?)` — `new_session` with `createdBy: "tui"`.
    ///
    /// `session_id` is the id the caller wants the session to have; `None`
    /// lets the agent mint one. A chat names its scratch directory after the
    /// session id, so it has to mint the id itself (see `Live::new_session`).
    pub async fn new_session(
        &self,
        session_id: Option<&str>,
        cwd: Option<&str>,
        model_id: Option<&str>,
        level: Option<&str>,
    ) -> Result<Value, String> {
        let default_cwd = std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let cmd = RpcCommand {
            session_id: session_id.unwrap_or("").to_string(),
            cwd: cwd.unwrap_or(&default_cwd).to_string(),
            model_id: model_id.unwrap_or("").to_string(),
            level: level.unwrap_or("").to_string(),
            created_by: "tui".to_string(),
            ..Default::default()
        };
        let result = self.call("new_session", cmd).await?;
        if let Some(sid) = result.get("sessionId").and_then(Value::as_str) {
            self.set_current_session_id(sid);
            self.connect_events();
        }
        Ok(result)
    }

    /// `switchSession(sessionId)`.
    pub async fn switch_session(&self, session_id: &str) -> Result<Value, String> {
        let cmd = RpcCommand {
            session_id: session_id.to_string(),
            ..Default::default()
        };
        let result = self.call("switch_session", cmd).await?;
        let cancelled = result
            .get("cancelled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !cancelled {
            self.set_current_session_id(session_id);
            self.connect_events();
        }
        Ok(result)
    }

    /// `fork(entryId)`.
    pub async fn fork(&self, entry_id: &str) -> Result<Value, String> {
        let cmd = RpcCommand {
            entry_id: entry_id.to_string(),
            ..Default::default()
        };
        let result = self.call("fork", cmd).await?;
        if let Some(sid) = result.get("sessionId").and_then(Value::as_str) {
            self.set_current_session_id(sid);
            self.connect_events();
        }
        Ok(result)
    }

    /// `clone()`.
    pub async fn clone_session(&self) -> Result<Value, String> {
        let result = self.call("clone", RpcCommand::default()).await?;
        if let Some(sid) = result.get("sessionId").and_then(Value::as_str) {
            self.set_current_session_id(sid);
            self.connect_events();
        }
        Ok(result)
    }

    /// `getForkEntries()` for an explicit session — `{entries: [...]}`, every
    /// persisted question *and* answer a `/fork` can stop after, in transcript
    /// order. The ones a still-running reply is writing are left out by the
    /// agent, which is what makes the prompt of the live turn the newest point.
    pub async fn fork_entries_for(&self, session_id: &str) -> Result<Value, String> {
        self.call(
            "get_fork_entries",
            RpcCommand {
                session_id: session_id.to_string(),
                ..Default::default()
            },
        )
        .await
    }

    /// Fork `session_id` so the child ends **with the chosen message**.
    ///
    /// `through_entry` is the mode that says exactly that: the parent's entries
    /// up to and including `entry_id`, and nothing after it. The picker lists
    /// both kinds of message, so both kinds are points — picking a question
    /// stops the child at the question (a clean place to ask again), picking an
    /// answer stops it at the answer. (`through_turn` would extend a question's
    /// fork to the answer it produced, which is no longer what the reader chose:
    /// the answer is its own row in the same list.)
    pub async fn fork_from(&self, session_id: &str, entry_id: &str) -> Result<Value, String> {
        self.call(
            "fork",
            RpcCommand {
                session_id: session_id.to_string(),
                entry_id: entry_id.to_string(),
                mode: "through_entry".to_string(),
                created_by: "tui".to_string(),
                ..Default::default()
            },
        )
        .await
    }

    /// Same-run path rule; not a persistent workspace rule.
    pub async fn add_session_rule(&self, path: &str, access: &str) -> Result<(), String> {
        self.call(
            "add_session_rule",
            RpcCommand {
                message: path.to_string(),
                mode: access.to_string(),
                ..Default::default()
            },
        )
        .await?;
        Ok(())
    }

    /// `setSessionName(name)`.
    pub async fn set_session_name(&self, name: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            name: name.to_string(),
            ..Default::default()
        };
        self.call("set_session_name", cmd).await?;
        Ok(())
    }

    /// `listSessions()` — `{sessions: [SessionSummary, ...]}`.
    pub async fn list_sessions(&self) -> Result<Vec<SessionSummary>, String> {
        let resp = self.call("list_sessions", RpcCommand::default()).await?;
        let sessions = resp
            .get("sessions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let parsed = sessions
            .iter()
            .filter_map(|s| serde_json::from_value::<SessionSummary>(s.clone()).ok())
            .collect::<Vec<_>>();
        Ok(parsed)
    }

    // ─── Core RPC methods ──────────────────────────────────────────────

    /// `prompt(message, images?, busyPolicy)` — generates `requestedRunId`
    /// and `clientRequestId` like the TS client and records the ack's run
    /// status.
    ///
    /// `attachments` are the images the draft references: only their paths
    /// cross the wire (the agent reads and encodes the bytes itself), and the
    /// agent turns each one into an `image_url` block when the active model
    /// accepts image input — otherwise it lists the path in the prompt so the
    /// model can still read the file with its own tools.
    pub async fn prompt(
        &self,
        message: &str,
        busy_policy: &str,
        attachments: Vec<Attachment>,
    ) -> Result<RunAck, String> {
        if let Some(task) = future_fusion::fusion_prompt(message) {
            if task.is_empty() {
                return Err("Use /fusion followed by a task".into());
            }
            let capability = self
                .call("get_fusion_status", RpcCommand::default())
                .await?;
            if capability["enabled"] == false {
                return Err("Fusion is disabled in settings".into());
            }
            if capability["available"] != true {
                return Err("Fusion is unavailable: start or upgrade the FutureOS host".into());
            }
        }
        let request_id = uuid_hex();
        let cmd = RpcCommand {
            message: message.to_string(),
            requested_run_id: format!("run_{}", uuid_hex()),
            client_request_id: format!("request_{request_id}"),
            busy_policy: busy_policy.to_string(),
            attachments,
            ..Default::default()
        };
        let resp = self.call("prompt", cmd).await?;
        let ack: RunAck = serde_json::from_value(resp).map_err(|e| e.to_string())?;
        let mut st = self.inner.state.lock();
        st.last_run_id = Some(ack.run_id.clone());
        if ack.accepted_state == "running" {
            st.active_run_id = Some(ack.run_id.clone());
            st.runs.insert(ack.run_id.clone(), RunStatus::Running);
        } else if ack.accepted_state == "queued" {
            st.runs.insert(ack.run_id.clone(), RunStatus::Queued);
        }
        Ok(ack)
    }

    pub async fn persistent_get(&self) -> Result<Value, String> {
        self.call("persistent_get", RpcCommand::default()).await
    }

    pub async fn persistent_control(&self, input: Value) -> Result<Value, String> {
        self.call(
            "persistent_control",
            RpcCommand {
                message: input.to_string(),
                ..Default::default()
            },
        )
        .await
    }

    pub async fn fusion_settings(
        &self,
        patch: Option<future_fusion::SettingsPatch>,
    ) -> Result<future_fusion::Settings, String> {
        let (command, fields) = if let Some(patch) = patch {
            (
                "update_fusion_settings",
                RpcCommand {
                    fusion_settings_json: serde_json::to_string(&patch)
                        .map_err(|error| error.to_string())?,
                    ..Default::default()
                },
            )
        } else {
            ("get_fusion_settings", RpcCommand::default())
        };
        serde_json::from_value(self.call(command, fields).await?).map_err(|error| error.to_string())
    }

    pub async fn fusion_discussion(&self, step: &str, offset: i64) -> Result<Value, String> {
        self.call(
            "get_fusion",
            RpcCommand {
                entry_id: step.into(),
                offset: Some(offset),
                ..Default::default()
            },
        )
        .await
    }

    /// Is a turn in flight this client started? The interrupt chord reads it:
    /// a stop with nothing running is nothing (`Live::abort`).
    pub fn has_active_run(&self) -> bool {
        self.inner.state.lock().active_run_id.is_some()
    }

    /// Publish a run the agent's `get_state` named as in flight.
    ///
    /// [`Self::set_current_session_id`] clears the run bookkeeping because the
    /// id it held belonged to the session the client is leaving. That is right
    /// for a real switch and wrong for the attach path: there the state being
    /// installed *is* the new session's, and dropping its live run left the
    /// interrupt chord (`ctrl+c`) a no-op on a terminal that had just attached
    /// to a session already streaming.
    pub fn adopt_active_run(&self, run_id: &str) {
        let mut st = self.inner.state.lock();
        st.active_run_id = Some(run_id.to_string());
        st.last_run_id = Some(run_id.to_string());
        st.runs.insert(run_id.to_string(), RunStatus::Running);
    }

    /// `abort()`.
    pub async fn abort(&self) -> Result<(), String> {
        let run_id = self.inner.state.lock().active_run_id.clone();
        let cmd = RpcCommand {
            run_id: run_id.unwrap_or_default(),
            ..Default::default()
        };
        self.call("abort", cmd).await?;
        Ok(())
    }

    /// `cancelQueuedRun(runId)`.
    pub async fn cancel_queued_run(&self, run_id: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            run_id: run_id.to_string(),
            ..Default::default()
        };
        self.call("cancel_queued_run", cmd).await?;
        self.inner.state.lock().runs.remove(run_id);
        Ok(())
    }

    /// `getState()` — typed `RpcSessionState`; updates the run bookkeeping
    /// and detects agent restarts (lost queued runs).
    pub async fn get_state(&self) -> Result<RpcSessionState, String> {
        self.get_state_of("").await
    }

    /// `getState()` for one named session, whichever session this client is
    /// currently pointed at.
    ///
    /// A switch reads the state of the conversation it is *about to* show, and
    /// names it for the same reason it names the transcript page: the two reads
    /// then go out together, instead of `switch_session` telling the agent
    /// which session this is (an RPC of its own) and the reads following it.
    /// The agent hydrates the named session on the way — the same
    /// `try_get_session` `switch_session` performs — so nothing is skipped.
    ///
    /// Bookkeeping note: the run maps below are updated for `session_id`, so a
    /// caller that asks about a session it then fails to open has to re-read
    /// its own (`get_state`, i.e. the addressed-by-current form).
    pub async fn get_state_of(&self, session_id: &str) -> Result<RpcSessionState, String> {
        let state = self.fetch_state_of(session_id).await?;
        self.adopt_state(&state);
        Ok(state)
    }

    /// The read half of [`Self::get_state_of`], with no bookkeeping.
    ///
    /// A switch the driver does not wait for reads state from another task
    /// (see `Live::start_step_switch`), and two such reads can finish out of
    /// order: the answer a reader has already stepped past must not move this
    /// client's run map, so the fetch is separated from the adoption — the
    /// thread that owns the client adopts the answer it keeps, and only that
    /// one.
    pub async fn fetch_state_of(&self, session_id: &str) -> Result<RpcSessionState, String> {
        let command = RpcCommand {
            session_id: session_id.to_string(),
            ..Default::default()
        };
        let resp = self.call("get_state", command).await?;
        serde_json::from_value(resp).map_err(|e| e.to_string())
    }

    /// The bookkeeping half of [`Self::get_state_of`]: record the agent
    /// instance, the run map and the active run of the state just read.
    ///
    /// Idempotent for one state — a caller may adopt a state it also fetched
    /// through [`Self::get_state_of`] — except for the lost-queued-run tally,
    /// which is only appended to when the agent instance changed, so a caller
    /// adopts each answer exactly once.
    pub fn adopt_state(&self, state: &RpcSessionState) {
        let mut st = self.inner.state.lock();
        if let (Some(prev), Some(cur)) = (&st.agent_instance_id, &state.agent_instance_id) {
            if prev != cur {
                let lost: Vec<String> = st
                    .runs
                    .iter()
                    .filter(|(_, status)| **status == RunStatus::Queued)
                    .map(|(run_id, _)| run_id.clone())
                    .collect();
                st.lost_queued_run_ids.extend(lost);
            }
        }
        if let Some(id) = &state.agent_instance_id {
            st.agent_instance_id = Some(id.clone());
        }
        st.runs.clear();
        if let Some(active) = &state.active_run {
            st.active_run_id = Some(active.run_id.clone());
            st.last_run_id = Some(active.run_id.clone());
            st.runs.insert(active.run_id.clone(), RunStatus::Running);
        } else {
            st.active_run_id = None;
        }
        for queued in &state.queued_runs {
            st.runs.insert(queued.run_id.clone(), RunStatus::Queued);
        }
    }

    /// `getMessages()` — the session's whole in-memory context in one
    /// response. Untyped-key read, uncapped: prefer
    /// [`Self::session_entries_page`] for display history, which the agent
    /// serves from its index in bounded pages.
    pub async fn get_messages(&self) -> Result<Value, String> {
        self.call("get_messages", RpcCommand::default()).await
    }

    /// The tail of a session's display history — page 1 of the backward read.
    /// The tail of a session's display history — page 1 of the backward read.
    ///
    /// `ExchangeStart::Anywhere`: this is the read a switch waits for, and a page
    /// is bounded by rows and bytes as well as exchanges now. Completing the
    /// exchange would hand back the whole of a turn with hundreds of rows in it —
    /// exactly what the row ceiling exists to stop — so the tail page is taken as
    /// the agent cut it, and the reader scrolls up for the rest.
    pub async fn session_tail_page(&self, session_id: &str) -> Result<SessionEntriesPage, String> {
        self.session_entries_page_from(
            session_id,
            i64::MAX,
            HISTORY_TAIL_EXCHANGES,
            future_rpc::history::ExchangeStart::Anywhere,
        )
        .await
    }

    /// The page above an already loaded one: same size, resuming at the
    /// exclusive `before` cursor the previous page returned.
    ///
    /// Also `ExchangeStart::Anywhere`: a page is bounded by rows and bytes now,
    /// and completing an exchange would undo that bound (it fetches the whole
    /// turn back). A page-up therefore reads what the agent cut, and the next one
    /// continues above it.
    pub async fn session_older_page(
        &self,
        session_id: &str,
        before: i64,
    ) -> Result<SessionEntriesPage, String> {
        self.session_entries_page_from(
            session_id,
            before,
            HISTORY_PAGE_EXCHANGES,
            future_rpc::history::ExchangeStart::Anywhere,
        )
        .await
    }

    /// One backward page of a session's display history
    /// (`get_session_entries`).
    ///
    /// `get_messages` serializes the session's whole context into a single
    /// response with no cursor, so a long session costs one huge message (and
    /// used to fail outright at tonic's 4 MiB decoding default). This reads the
    /// agent's indexed history instead: `before` is the exclusive backward
    /// cursor — `i64::MAX` starts at the tail — and `limit` counts *user
    /// exchanges*, which the agent clamps to 1..=100. Transport pages pay a
    /// byte budget; the client assembles fragments and incomplete exchanges.
    /// `hasMore`/`nextOffset`
    /// carry the continuation; a page that ends the history reports neither.
    pub async fn session_entries_page(
        &self,
        session_id: &str,
        before: i64,
        limit: i64,
    ) -> Result<SessionEntriesPage, String> {
        self.session_entries_page_from(
            session_id,
            before,
            limit,
            future_rpc::history::ExchangeStart::Complete,
        )
        .await
    }

    /// [`Self::session_entries_page`], naming what the page may do to the
    /// exchange it starts in (see [`SessionEntriesPage`]'s first page).
    async fn session_entries_page_from(
        &self,
        session_id: &str,
        before: i64,
        limit: i64,
        start: future_rpc::history::ExchangeStart,
    ) -> Result<SessionEntriesPage, String> {
        let cmd = RpcCommand {
            session_id: session_id.to_string(),
            before: Some(before),
            limit: Some(limit),
            ..Default::default()
        };
        let page = future_rpc::history::read_page_from(cmd, start, |command| async move {
            let value = self.call("get_session_entries", command).await?;
            serde_json::from_value::<future_rpc::payloads::SessionEntriesPage<Value>>(value)
                .map_err(|e| format!("invalid history page: {e}"))
        })
        .await?;
        let value = serde_json::to_value(page).map_err(|e| e.to_string())?;
        Ok(SessionEntriesPage::from_value(&value))
    }

    /// `setModel(modelId)`.
    pub async fn set_model(&self, model_id: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            model_id: model_id.to_string(),
            ..Default::default()
        };
        self.call("set_model", cmd).await?;
        Ok(())
    }

    /// `cycleModel()` — `{model, thinkingLevel, isScoped} | null`.
    pub async fn cycle_model(&self) -> Result<Value, String> {
        self.call("cycle_model", RpcCommand::default()).await
    }

    /// `listModels()` — `list_models` response with `models: ModelInfo[]`.
    pub async fn list_models(&self) -> Result<Vec<ModelInfo>, String> {
        let resp = self.call("list_models", RpcCommand::default()).await?;
        let models = resp
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let parsed = models
            .iter()
            .filter_map(|m| serde_json::from_value::<ModelInfo>(m.clone()).ok())
            .collect::<Vec<_>>();
        Ok(parsed)
    }

    /// `setThinkingLevel(level)`.
    pub async fn set_thinking_level(&self, level: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            level: level.to_string(),
            ..Default::default()
        };
        self.call("set_thinking_level", cmd).await?;
        Ok(())
    }

    /// `cycleThinkingLevel()` — `{level} | null`.
    pub async fn cycle_thinking_level(&self) -> Result<Value, String> {
        self.call("cycle_thinking_level", RpcCommand::default())
            .await
    }

    /// `compact(customInstructions?)` — the agent's acknowledgement.
    ///
    /// The answer only says the compaction was accepted (and names its
    /// operation): the work runs on the agent's worker, and the token counts
    /// come with `compaction_committed` on the event stream.
    pub async fn compact(&self, custom_instructions: Option<&str>) -> Result<CompactAck, String> {
        let cmd = RpcCommand {
            custom_instructions: custom_instructions.unwrap_or("").to_string(),
            ..Default::default()
        };
        let resp = self.call("compact", cmd).await?;
        serde_json::from_value::<CompactAck>(resp).map_err(|error| {
            format!("the agent acknowledged the compaction in a shape this client does not read: {error}")
        })
    }

    /// `setCwd(cwd)`.
    pub async fn set_cwd(&self, cwd: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            cwd: cwd.to_string(),
            ..Default::default()
        };
        self.call("set_cwd", cmd).await?;
        Ok(())
    }

    /// `approvalDecision(requestId, approved, note?)`.
    pub async fn approval_decision(
        &self,
        request_id: &str,
        approved: bool,
        note: &str,
    ) -> Result<(), String> {
        let cmd = RpcCommand {
            mode: if approved { "approved" } else { "rejected" }.to_string(),
            message: note.to_string(),
            entry_id: request_id.to_string(),
            ..Default::default()
        };
        self.call("approval_decision", cmd).await?;
        Ok(())
    }

    /// `setPermissionLevel(level)`.
    pub async fn set_permission_level(&self, level: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            level: level.to_string(),
            ..Default::default()
        };
        self.call("set_permission_level", cmd).await?;
        Ok(())
    }

    // ─── Sandbox (tier + availability probe) ────────────────────────────

    /// `probeSandbox()` — `{available, code, backend, path?, version?}` for the
    /// host's OS sandbox. Read-only: the agent caches the answer per process,
    /// so a client may call it once and keep the result.
    pub async fn probe_sandbox(&self) -> Result<Value, String> {
        self.call("probe_sandbox", RpcCommand::default()).await
    }

    /// `probeWindowsSandbox()` — the Windows write-protection probe. Only
    /// meaningful on a Windows host (elsewhere the agent reports the host
    /// probe's diagnostic).
    pub async fn probe_windows_sandbox(&self) -> Result<Value, String> {
        self.call("probe_windows_sandbox", RpcCommand::default())
            .await
    }

    /// `setSandboxPolicy(mode)` — one of the four product approval modes.
    ///
    /// `auto` is not a wire tier: it maps to `tier = sandbox, reviewer =
    /// model` (the agent's `SandboxPolicy::mode()` spelling), like the CLI's
    /// `--sandbox auto` and the desktop bridge.
    ///
    /// Returns the agent's *own* summary rather than `()`: the agent answers
    /// `tier:"manual"` with `requestedTier:"sandbox"` when the probe found no
    /// usable backend, and `effectiveMode:"sandbox"` with
    /// `configuredMode:"auto"` when the account is missing — reporting those
    /// as applied requests would lie to the user. Callers must read
    /// `effectiveMode`/`configuredMode` from the response.
    pub async fn set_sandbox_policy(&self, mode: ApprovalMode) -> Result<Value, String> {
        let (tier, reviewer) = mode.to_wire();
        let cmd = RpcCommand {
            sandbox_policy: Some(future_rpc::proto::SandboxPolicy {
                tier: tier.to_string(),
                reviewer: reviewer.to_string(),
            }),
            ..Default::default()
        };
        self.call("set_sandbox_policy", cmd).await
    }

    // ─── Skills catalogue ──────────────────────────────────────────────

    /// `getCommands()` — `{commands:[{name, description, nameZh?, descriptionZh?,
    /// source}]}`. Rows with `source == "skill"` are the discovered skills.
    pub async fn get_commands(&self) -> Result<Value, String> {
        self.call("get_commands", RpcCommand::default()).await
    }

    /// `refreshSkills()` — re-scan the skill directories. The agent's payload
    /// is snake_case (`{refreshed, skills, skills_count}`), unlike most commands.
    pub async fn refresh_skills(&self) -> Result<Value, String> {
        self.call("refresh_skills", RpcCommand::default()).await
    }

    /// `suggestSkill(query, candidates)` — at most one recommended skill, or
    /// `None` when the agent declines, times out, has no key configured, or the
    /// request fails.
    ///
    /// Best-effort by contract: the caller supplies the candidate set
    /// (catalogue − installed) and every failure means "no recommendation", so
    /// an error here must never surface to the user or delay a prompt. The agent
    /// logs the real reason (`grep "skill reco"`).
    pub async fn suggest_skill(
        &self,
        query: &str,
        candidates: &[(String, String)],
    ) -> Option<(String, String)> {
        let cmd = RpcCommand {
            suggest_query: query.to_string(),
            suggest_candidates: candidates
                .iter()
                .map(|(name, description)| future_rpc::proto::SkillCandidate {
                    name: name.clone(),
                    description: description.clone(),
                })
                .collect(),
            ..Default::default()
        };
        let resp = self.call("suggest_skill", cmd).await.ok()?;
        let skill = resp.get("skill")?;
        if skill.is_null() {
            return None;
        }
        let name = skill.get("name")?.as_str()?.to_string();
        let description = skill
            .get("description")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        Some((name, description))
    }

    /// `reloadConfig()` — `{skills, contextFiles}`.
    pub async fn reload_config(&self) -> Result<Value, String> {
        self.call("reload_config", RpcCommand::default()).await
    }

    // ─── Provider / auth configuration (sessionless) ────────────────────

    /// `listProviders()` — the agent's provider view (`{builtin, custom}`)
    /// flattened to built-ins first. Entries the parser cannot use are skipped
    /// rather than failing the list.
    pub async fn list_providers(&self) -> Result<Vec<ProviderInfo>, String> {
        let resp = self.call("list_providers", RpcCommand::default()).await?;
        Ok(parse_providers_response(&resp))
    }

    /// `upsertProvider(input)` — create/update a **custom** provider (plus its
    /// optional API key). Validated client-side first so the form gets the same
    /// message without a round-trip; the agent stays authoritative.
    ///
    /// Built-in providers cannot be redefined (the agent rejects it) — their
    /// key/URL go through [`Self::set_auth_key`] instead.
    pub async fn upsert_provider(&self, provider: &ProviderInput) -> Result<(), String> {
        validate_provider_input(provider)?;
        let cmd = RpcCommand {
            provider_config: Some(provider.to_proto()),
            ..Default::default()
        };
        self.call("upsert_provider", cmd).await?;
        Ok(())
    }

    /// `deleteProvider(id)` — removes the models.json entry and the auth.json
    /// entry. Built-in provider ids are refused by the agent.
    pub async fn delete_provider(&self, id: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            provider_config: Some(future_rpc::proto::ProviderUpsert {
                id: id.trim().to_string(),
                ..Default::default()
            }),
            ..Default::default()
        };
        self.call("delete_provider", cmd).await?;
        Ok(())
    }

    /// `setAuthKey(provider, key)` — store `key` for `provider`, or clear the
    /// stored key when `key` is `None`/blank. Applies to built-in providers too
    /// (this is how the Future sign-in key is set or removed).
    pub async fn set_auth_key(&self, provider: &str, key: Option<&str>) -> Result<(), String> {
        let key = key.filter(|key| !key.trim().is_empty());
        let cmd = RpcCommand {
            auth_update: Some(future_rpc::proto::AuthUpdate {
                provider: provider.trim().to_string(),
                key: key.unwrap_or("").to_string(),
                clear_key: key.is_none(),
                ..Default::default()
            }),
            ..Default::default()
        };
        self.call("set_auth", cmd).await?;
        Ok(())
    }

    /// `reloadAuth()` — rebuild the agent's provider registry from disk.
    pub async fn reload_auth(&self) -> Result<(), String> {
        self.call("reload_auth", RpcCommand::default()).await?;
        Ok(())
    }

    pub async fn cli_adapter(
        &self,
        adapter: future_rpc::cli_adapter::CliAdapter,
        action: &str,
        enabled_models: Vec<String>,
    ) -> Result<Value, String> {
        self.call(
            adapter.command(),
            RpcCommand {
                message: action.into(),
                enabled_models,
                ..Default::default()
            },
        )
        .await
    }

    /// `syncFutureModels()` — fetch the Future catalogue; returns
    /// `{synced, modelCount, revision}`.
    pub async fn sync_future_models(&self) -> Result<Value, String> {
        self.call("sync_future_models", RpcCommand::default()).await
    }

    /// `setDefaultModel(modelId)` — persist the global default model.
    pub async fn set_default_model(&self, model_id: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            model_id: model_id.to_string(),
            ..Default::default()
        };
        self.call("set_default_model", cmd).await?;
        Ok(())
    }

    /// `getAgentInfo()` — `{version, agentInstanceId, skillsCount}`.
    pub async fn get_agent_info(&self) -> Result<Value, String> {
        self.call("get_agent_info", RpcCommand::default()).await
    }

    // ─── Session inspection (session-scoped) ───────────────────────────

    /// `getSessionStats()` — message/tool/token counters plus cost.
    pub async fn get_session_stats(&self) -> Result<Value, String> {
        self.call("get_session_stats", RpcCommand::default()).await
    }

    /// The run the run-scoped reads address: the live run, else the most
    /// recent one of this session.
    fn inspection_run_id(&self) -> Option<String> {
        let st = self.inner.state.lock();
        st.active_run_id.clone().or_else(|| st.last_run_id.clone())
    }

    /// `listToolCalls()` — stored tool calls of the current (or last) run.
    /// Errors when the session has no run yet: the agent requires a run id.
    pub async fn list_tool_calls(&self) -> Result<Value, String> {
        let run_id = self
            .inspection_run_id()
            .ok_or_else(|| "no run to list tool calls for".to_string())?;
        let cmd = RpcCommand {
            run_id,
            ..Default::default()
        };
        self.call("list_tool_calls", cmd).await
    }

    /// `getToolOutput(toolCallId)` — the full stored output of one tool call of
    /// the current (or last) run.
    pub async fn get_tool_output(&self, tool_call_id: &str) -> Result<Value, String> {
        let run_id = self
            .inspection_run_id()
            .ok_or_else(|| "no run to read tool output for".to_string())?;
        let cmd = RpcCommand {
            run_id,
            tool_call_id: Some(tool_call_id.to_string()),
            ..Default::default()
        };
        self.call("get_tool_output", cmd).await
    }

    /// `searchSessionHistory(query, limit)` — search the persisted session's
    /// original visible history (`message` carries the literal query).
    pub async fn search_session_history(&self, query: &str, limit: usize) -> Result<Value, String> {
        let cmd = RpcCommand {
            message: query.to_string(),
            limit: Some(limit as i64),
            ..Default::default()
        };
        self.call("search_session_history", cmd).await
    }

    /// `deleteSession(sessionId)` — delete one session (its record and file).
    /// The id is explicit so the caller never deletes "whatever is current" by
    /// accident.
    pub async fn delete_session(&self, session_id: &str) -> Result<Value, String> {
        let cmd = RpcCommand {
            session_id: session_id.to_string(),
            ..Default::default()
        };
        self.call("delete_session", cmd).await
    }

    /// `generateSessionTitle(mode)` — a model-suggested title for the current
    /// session. `mode` is the locale the agent's prompt is written in
    /// (`"zh"` | `"en"`; anything else is an agent-side error). The agent never
    /// persists the suggestion — apply it with [`Self::set_session_name`].
    pub async fn generate_session_title(&self, mode: &str) -> Result<Value, String> {
        let cmd = RpcCommand {
            mode: mode.to_string(),
            ..Default::default()
        };
        self.call("generate_session_title", cmd).await
    }

    /// `getRuntimeMetrics()` — the session's live runtime counters.
    pub async fn get_runtime_metrics(&self) -> Result<Value, String> {
        self.call("get_runtime_metrics", RpcCommand::default())
            .await
    }

    /// `getRunSnapshot(runId)` — the projection snapshot of one run.
    pub async fn get_run_snapshot(&self, run_id: &str) -> Result<Value, String> {
        let cmd = RpcCommand {
            run_id: run_id.to_string(),
            ..Default::default()
        };
        self.call("get_run_snapshot", cmd).await
    }

    /// The run `/snapshot` addresses: the live run, else the most recent one.
    /// Errors when the session has no run yet (the agent requires a run id).
    pub fn snapshot_run_id(&self) -> Result<String, String> {
        self.inspection_run_id()
            .ok_or_else(|| "no run to snapshot yet".to_string())
    }

    // ─── Prompt steering + session lifecycle ───────────────────────────

    /// `setContextFiles(enabled)` — whether the agent loads the workspace's
    /// project instructions (AGENTS.md, …) into the prompt.
    pub async fn set_context_files(&self, enabled: bool) -> Result<(), String> {
        let cmd = RpcCommand {
            enabled,
            ..Default::default()
        };
        self.call("set_context_files", cmd).await?;
        Ok(())
    }

    /// `shell(command)` — run one command through the agent's shell (the same
    /// `bash -c` / PowerShell contract as the shell tool, in the session cwd).
    /// `timeout_ms == 0` selects the agent's default.
    pub async fn shell(&self, command: &str, timeout_ms: u64) -> Result<Value, String> {
        let cmd = RpcCommand {
            command: command.to_string(),
            shell_timeout_ms: timeout_ms,
            ..Default::default()
        };
        self.call("shell", cmd).await
    }

    // ─── Session settings ──────────────────────────────────────────────

    /// `setAutoCompaction(enabled)`.
    pub async fn set_auto_compaction(&self, enabled: bool) -> Result<(), String> {
        let cmd = RpcCommand {
            enabled,
            ..Default::default()
        };
        self.call("set_auto_compaction", cmd).await?;
        Ok(())
    }

    /// `setAutoRetry(enabled)`.
    pub async fn set_auto_retry(&self, enabled: bool) -> Result<(), String> {
        let cmd = RpcCommand {
            enabled,
            ..Default::default()
        };
        self.call("set_auto_retry", cmd).await?;
        Ok(())
    }

    /// `setTools(tools)` — replace the session's enabled tool set.
    pub async fn set_tools(&self, tools: &[String]) -> Result<(), String> {
        let cmd = RpcCommand {
            tools: tools.to_vec(),
            ..Default::default()
        };
        self.call("set_tools", cmd).await?;
        Ok(())
    }

    /// `disableTools()` — turn every tool off for this session.
    pub async fn disable_tools(&self) -> Result<(), String> {
        self.call("disable_tools", RpcCommand::default()).await?;
        Ok(())
    }

    /// `exportHtml()` — write the session to an HTML file, `{path}`.
    pub async fn export_html(&self) -> Result<Value, String> {
        self.call("export_html", RpcCommand::default()).await
    }
}

// ─── Unary RPC ─────────────────────────────────────────────────────────────

/// One-shot `ExecuteCommand` with a deadline (mirrors the CLI port; the TS
/// client reuses a channel, per-call connect is equivalent for our use).
///
/// Both futures are `Box::pin`ned, and that is load-bearing: the connect (TCP
/// plus the readiness handshake, a unary call of its own) and the command are
/// debug-build tonic/hyper state machines of a few hundred kilobytes, and an
/// `async fn` that awaits them inline keeps that state in its own frame. Every
/// caller up the chain then pays for it — measured on the test binary:
/// `Live::apply`'s frame 708 KiB inline against 316 KiB boxed, `Live::command`
/// 620 KiB against 248 KiB, `run::quit` 780 KiB against 344 KiB. A single TUI
/// test needed 1.9 MiB of the 2 MiB stack a `cargo test` thread gets and died
/// there on x86-64 CI (`a_launchpad_submit_creates_the_session_and_sends_the_prompt`,
/// stack overflow, SIGABRT); boxed, the same test needs 1.05 MiB. A release
/// build's frames are a fraction of that, so the shipped surface never noticed
/// — but the depth is not free, and the tests are where it lands.
async fn execute_unary(addr: &str, cmd: RpcCommand, timeout_secs: u64) -> Result<Value, String> {
    let mut client = Box::pin(future_rpc::connection::connect_verified(
        addr,
        future_rpc::connection::EXPECTED_AGENT_VERSION,
        Duration::from_secs(timeout_secs.min(5)),
        Duration::from_secs(5),
    ))
    .await
    .map_err(|error| error.to_string())?;
    let response =
        Box::pin(client.execute_command(future_rpc::command_policy::request_with_timeout(cmd)))
            .await
            .map_err(|status| {
                let msg = status.message();
                if msg.is_empty() {
                    status.to_string()
                } else {
                    msg.to_string()
                }
            })?
            .into_inner();

    if !response.success {
        return Err(if response.error.is_empty() {
            "unknown error".to_string()
        } else {
            response.error
        });
    }

    // Typed-first decode, shared with the CLI/GUI clients: the typed
    // `payload` wins, then the JSON `data` string. Non-JSON `data` yields
    // `Null` rather than a string passthrough.
    Ok(future_rpc::decode::response_data(&response))
}

// ─── Event stream manager ──────────────────────────────────────────────────

/// Build the `AgentEvent` the TS client pushes: the envelope keys in order,
/// then the parsed `data` spread over them (data wins on key collisions,
/// envelope keys keep their position).
fn parse_stream_event(event: &StreamEvent, raw_data: &Map<String, Value>) -> AgentEvent {
    let mut data = Map::new();
    data.insert(
        "type".to_string(),
        Value::String(if event.r#type.is_empty() {
            "message".to_string()
        } else {
            event.r#type.clone()
        }),
    );
    data.insert(
        "sessionId".to_string(),
        Value::String(event.session_id.clone()),
    );
    data.insert("runId".to_string(), Value::String(event.run_id.clone()));
    data.insert("epoch".to_string(), json!(event.epoch));
    data.insert("idx".to_string(), json!(event.idx));
    data.insert("eventId".to_string(), Value::String(event.event_id.clone()));
    data.insert(
        "timestamp".to_string(),
        Value::String(event.timestamp.clone()),
    );
    data.insert(
        "projectionSnapshot".to_string(),
        Value::Bool(event.projection_snapshot),
    );
    data.insert("snapshotCursor".to_string(), json!(event.snapshot_cursor));
    data.insert(
        "snapshotEvents".to_string(),
        Value::Array(
            event
                .snapshot_events
                .iter()
                .map(|e| {
                    json!({
                        "type": e.r#type,
                        "data": e.data,
                        "idx": e.idx,
                    })
                })
                .collect(),
        ),
    );
    for (k, v) in raw_data {
        data.insert(k.clone(), v.clone());
    }

    AgentEvent {
        r#type: if event.r#type.is_empty() {
            "message".to_string()
        } else {
            event.r#type.clone()
        },
        session_id: if event.session_id.is_empty() {
            None
        } else {
            Some(event.session_id.clone())
        },
        run_id: if event.run_id.is_empty() {
            None
        } else {
            Some(event.run_id.clone())
        },
        epoch: event.epoch,
        idx: event.idx,
        event_id: if event.event_id.is_empty() {
            None
        } else {
            Some(event.event_id.clone())
        },
        timestamp: if event.timestamp.is_empty() {
            None
        } else {
            Some(event.timestamp.clone())
        },
        projection_snapshot: event.projection_snapshot,
        snapshot_cursor: event.snapshot_cursor,
        snapshot_events: event
            .snapshot_events
            .iter()
            .map(|e| ProjectedRunEvent {
                r#type: e.r#type.clone(),
                data: e.data.clone(),
                idx: e.idx,
            })
            .collect(),
        data: Value::Object(data),
    }
}

/// Whether a reconnect probe reached the agent, and — when it didn't — how
/// definitively. A healthy-but-slow agent (CPU contention) times out and must
/// NOT be treated as gone: tearing down a working stream on a transient
/// timeout is what turned a brief CPU spike into a self-sustaining reconnect
/// storm.
enum AgentReachability {
    /// `connect_verified` succeeded — the agent answered a readiness handshake.
    Reachable,
    /// The agent process is definitively gone (connect refused / socket gone).
    Gone,
    /// Neither reached nor definitively gone (timed out, busy, incompatible…).
    Uncertain,
}

/// Probe the agent with a single readiness handshake. This is the cheapest
/// check that proves the agent is both alive and compatible; unlike
/// [`GrpcClient::try_connect`] it does not add the extra `verify()` +
/// command round-trip that `execute_unary` performs.
async fn probe_agent(addr: &str) -> AgentReachability {
    match future_rpc::connection::connect_verified(
        addr,
        future_rpc::connection::EXPECTED_AGENT_VERSION,
        Duration::from_secs(TRY_CONNECT_TIMEOUT_SEC),
        Duration::from_secs(TRY_CONNECT_TIMEOUT_SEC),
    )
    .await
    {
        Ok(_) => AgentReachability::Reachable,
        Err(ConnectionError::Transport(error)) => match error.kind {
            Some(std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused) => {
                AgentReachability::Gone
            }
            _ => AgentReachability::Uncertain,
        },
        Err(_) => AgentReachability::Uncertain,
    }
}

/// Reset the reconnect backoff to its base (stable connection / session change).
fn reset_backoff(inner: &Inner) {
    inner
        .backoff_ms
        .store(RECONNECT_BACKOFF_BASE_MS, Ordering::SeqCst);
}

/// Double the reconnect backoff, capped at [`RECONNECT_BACKOFF_MAX_MS`].
fn grow_backoff(inner: &Inner) {
    let current = inner.backoff_ms.load(Ordering::SeqCst);
    inner.backoff_ms.store(
        current.saturating_mul(2).min(RECONNECT_BACKOFF_MAX_MS),
        Ordering::SeqCst,
    );
}

/// The current reconnect delay.
fn backoff_delay(inner: &Inner) -> Duration {
    Duration::from_millis(inner.backoff_ms.load(Ordering::SeqCst))
}

/// Long-lived task: subscribe to the current session's event stream; on
/// stream end/error/watchdog, mark disconnected and probe the agent with
/// exponential backoff until it answers (then resubscribe). A poke (session
/// change or explicit `connect_events`) aborts the current subscription and
/// restarts.
fn spawn_stream_manager(inner: Arc<Inner>) {
    tokio::spawn(async move {
        loop {
            // Register before reading state: notify_waiters does not retain a
            // permit for a future created after the notification.
            let poked = inner.poke_notify.notified();
            tokio::pin!(poked);
            poked.as_mut().enable();
            let stopped = inner.stop_notify.notified();
            tokio::pin!(stopped);
            stopped.as_mut().enable();
            if inner.stop.load(Ordering::SeqCst) {
                return;
            }

            let session = inner.state.lock().current_session_id.clone();
            if session.is_empty() {
                #[cfg(test)]
                {
                    let barrier = inner.before_empty_wait.lock().take();
                    if let Some(barrier) = barrier {
                        barrier.wait().await;
                        barrier.wait().await;
                    }
                }
                // Never subscribe without a session ID — an empty session_id
                // may leak events from ALL sessions (TS comment). Wait for a
                // poke or stop.
                tokio::select! {
                    _ = &mut poked => {}
                    _ = &mut stopped => {
                        if inner.stop.load(Ordering::SeqCst) { return; }
                    }
                }
                continue;
            }

            // Subscribe until the stream ends, errors, the 5 s first-data
            // watchdog fires, or the session changes.
            match subscribe_stream(&inner, &session).await {
                StreamExit::Poked => {
                    // Silent resubscribe (session change / connectEvents):
                    // like TS, the cancelled stale stream never notifies
                    // false and `connected` stays true. Loop back to the top
                    // to subscribe with the current session immediately.
                    if inner.stop.load(Ordering::SeqCst) {
                        return;
                    }
                    reset_backoff(&inner);
                    continue;
                }
                StreamExit::Lost => {}
            }
            if inner.stop.load(Ordering::SeqCst) {
                return;
            }

            let was_connected = {
                let mut st = inner.state.lock();
                let was = st.connected;
                st.connected = false;
                #[cfg(test)]
                if was {
                    inner.connection_edges.lock().push(false);
                }
                was
            };
            if was_connected {
                let _ = inner.conn_tx.send(false);
            }
            // A connection just failed — back off before the next attempt so
            // a flapping stream cannot pin the CPU (see backoff docs).
            grow_backoff(&inner);

            // Reconnect poll: probe the agent, doubling the backoff on each
            // failure (the TS reconnect loop — polling via a readiness unary
            // instead of blindly re-subscribing, since a dead channel returns
            // a stream that never emits data/error/end).
            loop {
                // Register both wakeups before inspecting the state they signal.
                let stopped = inner.stop_notify.notified();
                let poked = inner.poke_notify.notified();
                tokio::pin!(stopped, poked);
                stopped.as_mut().enable();
                poked.as_mut().enable();
                if inner.stop.load(Ordering::SeqCst) {
                    return;
                }
                let session_now = inner.state.lock().current_session_id.clone();
                if session_now != session {
                    break; // session changed — resubscribe at the top
                }
                #[cfg(test)]
                {
                    let gate = inner.before_reconnect_wait.lock().take();
                    if let Some(gate) = gate {
                        gate.wait().await;
                        gate.wait().await;
                    }
                }
                let woke_by_poke = tokio::select! {
                    _ = &mut poked => {
                        // Session change or explicit connect_events: try the
                        // stream right away.
                        true
                    }
                    _ = &mut stopped => {
                        if inner.stop.load(Ordering::SeqCst) { return; }
                        false
                    }
                    _ = tokio::time::sleep(backoff_delay(&inner)) => false,
                };
                if inner.stop.load(Ordering::SeqCst) {
                    return;
                }
                if inner.state.lock().current_session_id != session {
                    break;
                }
                if woke_by_poke {
                    break;
                }
                let reachability = tokio::select! {
                    _ = &mut stopped => return,
                    result = probe_agent(&inner.addr) => result,
                };
                if inner.stop.load(Ordering::SeqCst) {
                    return;
                }
                if matches!(reachability, AgentReachability::Reachable) {
                    // Agent confirmed alive — resubscribe at the top. (The TS
                    // "recreate the client after 3 failures" step is a no-op
                    // here: every call already uses a fresh tonic channel.)
                    break;
                }
                // Not reachable (or not definitively) — grow the backoff so
                // repeated failures space themselves out instead of hammering.
                grow_backoff(&inner);
            }
        }
    });
}

/// Why a stream subscription returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamExit {
    /// The stream ended / errored / the 5 s first-data watchdog fired —
    /// the connection is genuinely lost and the reconnect poll must run.
    Lost,
    /// A poke arrived (session change / explicit `connectEvents`) — the TS
    /// `connectEvents()` cancels the old call and ignores its stale
    /// end/error handlers (`this.streamCall !== call` guard), so this is a
    /// SILENT resubscribe: no false notification, `connected` stays true.
    Poked,
}

/// Subscribe to the session's event stream. Loops until the stream ends,
/// errors, the 5 s first-data watchdog fires, the session changes, or a
/// poke arrives.
async fn subscribe_stream(inner: &Arc<Inner>, session: &str) -> StreamExit {
    #[cfg(test)]
    inner.subscription_attempts.lock().push(session.to_string());
    // Keep cancellation registered during connection and readiness, too.
    let stopped = inner.stop_notify.notified();
    tokio::pin!(stopped);
    stopped.as_mut().enable();
    if inner.stop.load(Ordering::SeqCst) {
        return StreamExit::Lost;
    }
    let poke_version = inner.poke_count.load(Ordering::SeqCst);
    let poked = inner.poke_notify.notified();
    tokio::pin!(poked);
    poked.as_mut().enable();
    if inner.poke_count.load(Ordering::SeqCst) != poke_version
        || inner.state.lock().current_session_id != session
    {
        return StreamExit::Poked;
    }
    let mut client = match tokio::select! {
        _ = &mut stopped => return StreamExit::Lost,
        _ = &mut poked => return StreamExit::Poked,
        result = future_rpc::connection::connect_verified(
        &inner.addr,
        future_rpc::connection::EXPECTED_AGENT_VERSION,
        Duration::from_secs(TRY_CONNECT_TIMEOUT_SEC),
        Duration::from_secs(TRY_CONNECT_TIMEOUT_SEC),
        ) => result,
    } {
        Ok(client) => client,
        Err(_) => return StreamExit::Lost,
    };
    let request = StreamRequest {
        session_id: session.to_string(),
        ..Default::default()
    };
    let mut stream = match tokio::select! {
        _ = &mut stopped => return StreamExit::Lost,
        _ = &mut poked => return StreamExit::Poked,
        result = client.stream_events(request) => result,
    } {
        Ok(resp) => resp.into_inner(),
        Err(_) => return StreamExit::Lost,
    };

    let mut connected = false;
    // TS: the connect watchdog is armed ONCE at subscribe time and cleared
    // on the FIRST data event (`if (connectWatchdog) { clearTimeout(...) }`)
    // — it is never re-armed. Long-term detection of a dead-but-open stream
    // is the heartbeat's job (tryConnect unary every 10 s). Re-arming on
    // every event would fire the watchdog on an idle stream (no events
    // flowing) and flap the connection every 5 s. The select precondition
    // below disables the arm once the first event has arrived.
    let watchdog = tokio::time::sleep(Duration::from_millis(CONNECT_WATCHDOG_MS));
    tokio::pin!(watchdog);
    // Once the stream has stayed up for RECONNECT_STABLE_MS it counts as
    // stable and the reconnect backoff resets to base. Armed on the first
    // data event so the stability window is measured from connect, not from
    // subscribe (a slow handshake under contention must not eat into it).
    let stable = tokio::time::sleep(Duration::from_millis(RECONNECT_STABLE_MS));
    tokio::pin!(stable);
    let mut stable_armed = false;
    loop {
        let poked = inner.poke_notify.notified();
        tokio::pin!(poked);
        poked.as_mut().enable();
        if inner.poke_count.load(Ordering::SeqCst) != poke_version {
            return StreamExit::Poked;
        }
        // Session changed — silent resubscribe (TS connectEvents semantics).
        if inner.state.lock().current_session_id != session {
            return StreamExit::Poked;
        }
        if inner.stop.load(Ordering::SeqCst) {
            return StreamExit::Lost;
        }

        #[cfg(test)]
        {
            let gate = inner.before_subscribe_wait.lock().take();
            if let Some(gate) = gate {
                gate.wait().await;
                gate.wait().await;
            }
        }
        tokio::select! {
            msg = stream.message() => {
                match msg {
                    Ok(Some(mut event)) => {
                        if future_rpc::content_body::hydrate_stream_event(&mut client, session, &mut event).await.is_err() {
                            return StreamExit::Lost;
                        }
                        let raw_data: Map<String, Value> = if event.data.is_empty() {
                            Map::new()
                        } else {
                            match serde_json::from_str::<Value>(&event.data) {
                                Ok(Value::Object(map)) => map,
                                // TS: parse errors inside the data handler are
                                // swallowed and the whole event dropped.
                                _ => continue,
                            }
                        };
                        let agent_event = parse_stream_event(&event, &raw_data);

                        // Run bookkeeping (TS "data" handler).
                        if let Some(run_id) = &agent_event.run_id {
                            if agent_event.r#type == "agent_start" {
                                let mut st = inner.state.lock();
                                st.active_run_id = Some(run_id.clone());
                                st.last_run_id = Some(run_id.clone());
                                st.runs.insert(run_id.clone(), RunStatus::Running);
                            } else if agent_event.r#type == "agent_end" {
                                let mut st = inner.state.lock();
                                st.runs.insert(run_id.clone(), RunStatus::Terminal);
                                if st.active_run_id.as_deref() == Some(run_id.as_str()) {
                                    st.active_run_id = None;
                                }
                            }
                        }

                        if !connected {
                            connected = true;
                            {
                                let mut st = inner.state.lock();
                                st.connected = true;
                                #[cfg(test)]
                                inner.connection_edges.lock().push(true);
                            }
                            let _ = inner.conn_tx.send(true);
                            stable.as_mut().reset(
                                tokio::time::Instant::now()
                                    + Duration::from_millis(RECONNECT_STABLE_MS),
                            );
                            stable_armed = true;
                        }
                        if inner.event_tx.send(agent_event).is_err() {
                            return StreamExit::Lost; // app gone
                        }
                    }
                    Ok(None) => return StreamExit::Lost, // stream end
                    Err(_) => return StreamExit::Lost,   // stream error
                }
            }
            _ = &mut watchdog, if !connected => {
                // No data within 5 s of subscribing — the channel is likely
                // stuck. Cancel and let the caller run the tryConnect
                // reconnect poll. Disabled after the first event (TS clears
                // the watchdog on first data and never re-arms it).
                return StreamExit::Lost;
            }
            _ = &mut stable, if stable_armed => {
                // The stream has been continuously up for RECONNECT_STABLE_MS
                // — the connection is healthy, so a future drop should
                // reconnect promptly (base backoff) rather than inherit a
                // backoff grown during an earlier flap.
                #[cfg(test)]
                {
                    let gate = inner.before_stable_reset.lock().take();
                    if let Some(gate) = gate { gate.wait().await; gate.wait().await; }
                }
                reset_backoff(inner);
                stable_armed = false;
            }
            _ = &mut poked => {
                // Session change or explicit connect_events — silent
                // resubscribe (TS ignores the cancelled stale stream).
                return StreamExit::Poked;
            }
            _ = &mut stopped => {
                if inner.stop.load(Ordering::SeqCst) { return StreamExit::Lost; }
            }
        }
    }
}

/// Periodic health-check: every 10 s, if connected, probe the agent and tear
/// the stream down only when the agent is *definitively* gone (connect
/// refused / socket removed — the SIGKILL case a silent stream can't see). A
/// timeout or handshake failure means the agent is merely slow (e.g. another
/// process hogging the CPU), and tearing down a working stream on that alone
/// is exactly what turned a brief CPU spike into a self-sustaining reconnect
/// storm.
fn spawn_heartbeat(inner: Arc<Inner>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(HEARTBEAT_MS));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let stopped = inner.stop_notify.notified();
            tokio::pin!(stopped);
            stopped.as_mut().enable();
            if inner.stop.load(Ordering::SeqCst) {
                return;
            }
            tokio::select! {
                _ = interval.tick() => {
                    if !inner.state.lock().connected {
                        continue;
                    }
                    let reachability = tokio::select! {
                        _ = &mut stopped => return,
                        result = probe_agent(&inner.addr) => result,
                    };
                    if inner.stop.load(Ordering::SeqCst) { return; }
                    if matches!(reachability, AgentReachability::Gone) {
                        let was_connected = {
                            let mut st = inner.state.lock();
                            let was = st.connected;
                            st.connected = false;
                            #[cfg(test)]
                            if was { inner.connection_edges.lock().push(false); }
                            was
                        };
                        if was_connected {
                            let _ = inner.conn_tx.send(false);
                        }
                        inner.poke_count.fetch_add(1, Ordering::SeqCst);
                        inner.poke_notify.notify_waiters();
                    }
                }
                _ = &mut stopped => {
                    if inner.stop.load(Ordering::SeqCst) { return; }
                }
            }
        }
    });
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::rpc::provider_types::ProviderModelInput;

    fn sample_stream_event() -> StreamEvent {
        StreamEvent {
            r#type: "text_chunk".into(),
            data: r#"{"text":"Hello"}"#.into(),
            run_id: "run-1".into(),
            idx: 3,
            session_id: "s1".into(),
            epoch: 2,
            event_id: "evt".into(),
            timestamp: "2026-08-07T00:00:00Z".into(),
            session_idx: 1,
            run_sequence: 1,
            ..Default::default()
        }
    }

    #[test]
    fn parse_event_spreads_data_over_envelope() {
        let event = sample_stream_event();
        let raw: Map<String, Value> = serde_json::from_str(&event.data).expect("valid payload");
        let parsed = parse_stream_event(&event, &raw);
        assert_eq!(parsed.r#type, "text_chunk");
        assert_eq!(parsed.run_id.as_deref(), Some("run-1"));
        assert_eq!(parsed.idx, 3);
        assert_eq!(
            parsed.data.get("text").and_then(Value::as_str),
            Some("Hello")
        );
        assert_eq!(
            parsed.data.get("type").and_then(Value::as_str),
            Some("text_chunk")
        );
        assert_eq!(
            parsed.data.get("runId").and_then(Value::as_str),
            Some("run-1")
        );
        assert_eq!(parsed.data.get("epoch").and_then(Value::as_i64), Some(2));
    }

    #[test]
    fn parse_event_defaults_type_to_message() {
        let mut event = sample_stream_event();
        event.r#type = String::new();
        let raw: Map<String, Value> = Map::new();
        let parsed = parse_stream_event(&event, &raw);
        assert_eq!(parsed.r#type, "message");
        assert_eq!(
            parsed.data.get("type").and_then(Value::as_str),
            Some("message")
        );
    }

    #[test]
    fn parse_event_handles_empty_data() {
        let event = StreamEvent {
            r#type: "ping".into(),
            data: String::new(),
            ..Default::default()
        };
        let parsed = parse_stream_event(&event, &Map::new());
        assert_eq!(parsed.r#type, "ping");
        assert_eq!(
            parsed.data.get("type").and_then(Value::as_str),
            Some("ping")
        );
        assert!(parsed.data.get("text").is_none());
    }

    #[test]
    fn uuid_hex_has_no_dashes() {
        let id = uuid_hex();
        assert_eq!(id.len(), 32);
        assert!(!id.contains('-'));
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn transport_error_detection_matches_ts() {
        assert!(is_transport_error("14 UNAVAILABLE: connect ECONNREFUSED"));
        assert!(is_transport_error("transport error"));
        assert!(is_transport_error("Connect Failed"));
        assert!(is_transport_error("ECONNREFUSED"));
        assert!(!is_transport_error("2 UNKNOWN: unknown error"));
        assert!(!is_transport_error("model not found"));
    }

    #[test]
    fn run_ack_deserializes() {
        let ack: RunAck = serde_json::from_str(
            r#"{"run_id":"run-1","run_epoch":1,"accepted_state":"queued","run_sequence":2,"queue_position":1}"#,
        )
        .expect("parse");
        assert_eq!(ack.run_id, "run-1");
        assert_eq!(ack.accepted_state, "queued");
        assert_eq!(ack.queue_position, Some(1));
    }

    // ─── Stream-manager integration tests (in-process mock agent) ────────
    //
    // These exercise `spawn_stream_manager` against a real tonic server so
    // the reconnect / resubscribe / watchdog semantics are tested the way
    // they run: over an actual gRPC stream.

    use future_rpc::proto::future_agent_server::{FutureAgent, FutureAgentServer};
    use future_rpc::proto::{
        response_payload, AgentInfo, ResponsePayload, RpcCommand, RpcResponse,
        SessionStatsResponse, StatsTokens, StreamEvent, StreamRequest, SyncFutureModelsResult,
    };
    use futures_util::stream;
    use futures_util::StreamExt;
    use std::pin::Pin;
    use tokio_stream::wrappers::UnboundedReceiverStream;
    use tonic::transport::server::TcpIncoming;
    use tonic::transport::Server;

    /// Mock agent: `stream_events` emits ONE event then goes silent (idle
    /// stream, never ends). `execute_command` answers unary calls.
    #[derive(Clone)]
    struct MockAgent {
        /// Events to emit per stream subscription (first item sent, rest
        /// held back until the test pokes the sender).
        event_tx: Arc<tokio::sync::Mutex<Option<mpsc::UnboundedSender<StreamEvent>>>>,
    }

    #[tonic::async_trait]
    impl FutureAgent for MockAgent {
        async fn execute_command(
            &self,
            request: tonic::Request<RpcCommand>,
        ) -> Result<tonic::Response<RpcResponse>, tonic::Status> {
            let cmd = request.into_inner();
            if cmd.r#type == "get_agent_readiness" {
                return Ok(tonic::Response::new(future_rpc::proto::RpcResponse {
                id: cmd.id, r#type: "response".into(), command: "get_agent_readiness".into(), success: true,
                data: serde_json::json!({"version": future_rpc::connection::EXPECTED_AGENT_VERSION, "agentInstanceId":"mock-agent", "protocolVersion": future_rpc::connection::AGENT_PROTOCOL_VERSION, "dataRootId":"0".repeat(64), "storageSchemaVersion": future_rpc::connection::AGENT_STORAGE_SCHEMA_VERSION}).to_string(),
                ..Default::default()
            }));
            }
            Ok(tonic::Response::new(RpcResponse {
                id: cmd.id,
                r#type: "response".into(),
                command: cmd.r#type.clone(),
                success: true,
                data: "{}".into(),
                error: String::new(),
                error_code: String::new(),
                error_data: String::new(),
                payload: None,
            }))
        }

        type StreamEventsStream =
            Pin<Box<dyn tokio_stream::Stream<Item = Result<StreamEvent, tonic::Status>> + Send>>;

        async fn stream_events(
            &self,
            _request: tonic::Request<StreamRequest>,
        ) -> Result<tonic::Response<Self::StreamEventsStream>, tonic::Status> {
            let (tx, rx) = mpsc::unbounded_channel::<StreamEvent>();
            *self.event_tx.lock().await = Some(tx);
            // Push a first event so the client's `connected` edge fires.
            let first = StreamEvent {
                r#type: "ping".into(),
                data: String::new(),
                ..Default::default()
            };
            let stream = UnboundedReceiverStream::new(rx);
            let stream = stream::once(async move { Ok(first) }).chain(stream.map(Ok));
            Ok(tonic::Response::new(Box::pin(stream)))
        }
    }

    /// Bind an ephemeral port, serve the mock agent, return (join handle, addr).
    async fn spawn_mock_agent() -> (
        tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
        String,
    ) {
        // Serve on the listener bound here: probe-binding the port, dropping
        // it and letting tonic re-bind left a window where a concurrent mock
        // could steal it (intermittent "transport error" in the suite).
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let incoming = TcpIncoming::from_listener(listener, true, None).unwrap();
        let agent = MockAgent {
            event_tx: Arc::new(tokio::sync::Mutex::new(None)),
        };
        // Spawn the serve future directly — no async-block tail that can
        // never complete.
        let handle = tokio::spawn(
            Server::builder()
                .add_service(FutureAgentServer::new(agent))
                .serve_with_incoming(incoming),
        );
        (handle, format!("127.0.0.1:{}", addr.port()))
    }

    /// Wait until `conn` reports connected (first stream data).
    async fn wait_connected(conn: &mut watch::Receiver<bool>) {
        wait_conn(conn, true, "never connected").await;
    }

    /// Bound on a connect/disconnect state wait in these tests.
    ///
    /// A fixture must not assert the host's speed. Measured 2026-10-19 on a
    /// loaded host (32-core, 8 concurrent whole-suite copies, load 86), the
    /// *same* handshake took 0.91 s in one copy and 14.96 s in another, so the
    /// former 10 s bound sat inside the spread: `subscribe_failure_modes` red
    /// with `never connected: Elapsed(())` here, and again on `main` and on
    /// PR #1283's head on 2026-10-21. 60 s is 4x that worst value — a real
    /// regression still reports, it just takes longer to say so.
    const CONNECT_STATE_BOUND: Duration = Duration::from_secs(60);

    /// Wait until `conn` reads `want` (bounded by [`CONNECT_STATE_BOUND`]).
    async fn wait_conn(conn: &mut watch::Receiver<bool>, want: bool, what: &str) {
        tokio::time::timeout(CONNECT_STATE_BOUND, conn.wait_for(|v| *v == want))
            .await
            .expect(what)
            .expect("conn channel closed");
    }

    async fn wait_test_state(what: &str, budget: Duration, mut ready: impl FnMut() -> bool) {
        tokio::time::timeout(budget, async {
            while !ready() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect(what);
    }

    async fn wait_at_gate(gate: &tokio::sync::Barrier, phase: &str) {
        let budget = Duration::from_secs(10);
        tokio::time::timeout(budget, gate.wait())
            .await
            .unwrap_or_else(|_| panic!("timed out after {budget:?} waiting for {phase}"));
    }

    #[tokio::test(start_paused = true)]
    #[should_panic(expected = "waiting for idle manager release")]
    async fn gate_timeout_identifies_the_waiting_phase() {
        let gate = tokio::sync::Barrier::new(2);
        wait_at_gate(&gate, "idle manager release").await;
    }

    async fn wait_client_released(inner: std::sync::Weak<Inner>) {
        wait_test_state(
            "background tasks retained a disconnected client",
            Duration::from_secs(10),
            || inner.upgrade().is_none(),
        )
        .await;
    }

    /// Assert that no `false` (connection-lost) notification arrives within
    /// `dur`.
    async fn assert_no_disconnect(conn: &mut watch::Receiver<bool>, dur: Duration) {
        let deadline = tokio::time::sleep(dur);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                changed = conn.changed() => {
                    changed.expect("conn channel closed");
                    assert!(*conn.borrow());
                }
                _ = &mut deadline => break,
            }
        }
    }

    /// An idle stream (no events after the first) must NOT fire the 5 s
    /// first-data watchdog — TS arms it once and clears it on the first data
    /// event (`if (connectWatchdog) { clearTimeout(...) }`), never re-arms it.
    /// A port that re-armed the watchdog on every event flapped the
    /// connection every 5 s on an idle TUI (PTY smoke test found:
    /// "Connection to agent lost — reconnecting; …" right after the
    /// welcome screen, before any input).
    #[tokio::test(flavor = "multi_thread")]
    async fn idle_stream_does_not_flap_after_first_data() {
        let (_server, addr) = spawn_mock_agent().await;
        let (client, _events, mut conn) = GrpcClient::new(&addr);
        client.set_current_session_id("sess-1");
        client.connect_events();

        wait_connected(&mut conn).await;
        // 6 s > 5 s watchdog: an idle stream must stay connected.
        assert_no_disconnect(&mut conn, Duration::from_millis(6_200)).await;
        assert!(client.is_connected());
        client.disconnect();
    }

    /// `setCurrentSessionId` + `connectEvents` (session change) must be a
    /// SILENT resubscribe: TS cancels the old stream and its stale end/error
    /// handlers are ignored (`this.streamCall !== call`), so no false
    /// notification and `connected` stays true. A poke-driven resubscribe
    /// that notified false produced a spurious "Connection to agent lost"
    /// on every /new during the PTY smoke test.
    #[tokio::test(flavor = "multi_thread")]
    async fn session_change_resubscribes_silently() {
        let (_server, addr) = spawn_mock_agent().await;
        let (client, _events, mut conn) = GrpcClient::new(&addr);
        client.set_current_session_id("sess-1");
        client.connect_events();

        wait_connected(&mut conn).await;

        // Session change → poke → silent resubscribe; must stay connected.
        client.set_current_session_id("sess-2");
        client.connect_events();
        assert_no_disconnect(&mut conn, Duration::from_millis(1_500)).await;
        assert!(client.is_connected());
        client.disconnect();
    }

    // ─── API surface tests (configurable mock) ───────────────────────

    use std::collections::HashMap as StdHashMap;

    /// Mock with per-command-type canned response data (swappable at
    /// runtime) and tonic Status failures, plus a command log.
    #[derive(Default)]
    struct ReadinessGate {
        entered: Notify,
        release: Notify,
    }

    impl ReadinessGate {
        async fn wait_entered(&self) {
            tokio::time::timeout(Duration::from_secs(10), self.entered.notified())
                .await
                .expect("readiness probe did not reach the mock");
        }
        fn release(&self) {
            // The HTTP/2 handler may already have been cancelled by disconnect.
            // Releasing it must not require that handler to still be alive.
            self.release.notify_one();
        }
    }

    #[derive(Clone, Default)]
    pub(crate) struct ApiMock {
        pub(crate) data_by_type: Arc<std::sync::Mutex<StdHashMap<String, String>>>,
        /// Typed `payload` per command type — exercises the typed-first decode
        /// (`data` is usually left empty for these).
        payload_by_type: StdHashMap<String, ResponsePayload>,
        status_errors: StdHashMap<String, tonic::Status>,
        pub(crate) seen: Arc<std::sync::Mutex<Vec<String>>>,
        /// (type, session_id) of every command, for routing assertions.
        pub(crate) seen_sessions: Arc<std::sync::Mutex<Vec<(String, String)>>>,
        requests: Arc<std::sync::Mutex<Vec<RpcCommand>>>,
        /// Answer success=false with this error string for these types.
        fail_with: StdHashMap<String, String>,
        /// Answers keyed by `(type, offset)` as well: a command the caller reads
        /// **page by page** (`get_fusion`) answers differently at each offset,
        /// which a table keyed by type alone cannot express.
        pub(crate) data_by_page: Arc<std::sync::Mutex<StdHashMap<(String, i64), String>>>,
        /// The same key answered as a failure: the page that fails *after* a
        /// page that worked.
        fail_by_page: Arc<std::sync::Mutex<StdHashMap<(String, i64), String>>>,
        /// stream_events returns a tonic error immediately.
        stream_fails: bool,
        /// The stream ends right after the first event.
        stream_ends: bool,
        /// The stream never emits anything (watchdog bait).
        stream_idle: bool,
        /// Delay before answering unary calls (slow-agent scenarios).
        unary_delay_ms: u64,
        readiness_gate: Arc<Mutex<Option<Arc<ReadinessGate>>>>,
    }

    #[tonic::async_trait]
    impl FutureAgent for ApiMock {
        async fn execute_command(
            &self,
            request: tonic::Request<RpcCommand>,
        ) -> Result<tonic::Response<RpcResponse>, tonic::Status> {
            let cmd = request.into_inner();
            if cmd.r#type == "get_agent_readiness" {
                let gate = self.readiness_gate.lock().take();
                if let Some(gate) = gate {
                    gate.entered.notify_one();
                    gate.release.notified().await;
                    return Err(tonic::Status::unavailable("gated readiness failure"));
                }
                return Ok(tonic::Response::new(future_rpc::proto::RpcResponse {
                id: cmd.id, r#type: "response".into(), command: "get_agent_readiness".into(), success: true,
                data: serde_json::json!({"version": future_rpc::connection::EXPECTED_AGENT_VERSION, "agentInstanceId":"mock-agent", "protocolVersion": future_rpc::connection::AGENT_PROTOCOL_VERSION, "dataRootId":"0".repeat(64), "storageSchemaVersion": future_rpc::connection::AGENT_STORAGE_SCHEMA_VERSION}).to_string(),
                ..Default::default()
            }));
            }
            self.requests.lock().unwrap().push(cmd.clone());
            self.seen.lock().unwrap().push(cmd.r#type.clone());
            self.seen_sessions
                .lock()
                .unwrap()
                .push((cmd.r#type.clone(), cmd.session_id.clone()));
            if let Some(status) = self.status_errors.get(&cmd.r#type) {
                return Err(status.clone());
            }
            if self.unary_delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(self.unary_delay_ms)).await;
            }
            let page = cmd.offset.map(|offset| (cmd.r#type.clone(), offset));
            let page_body = page
                .as_ref()
                .and_then(|key| self.data_by_page.lock().unwrap().get(key).cloned());
            let data = page_body.unwrap_or_else(|| {
                self.data_by_type
                    .lock()
                    .unwrap()
                    .get(&cmd.r#type)
                    .cloned()
                    .unwrap_or_else(|| "{}".to_string())
            });
            let fail = page
                .as_ref()
                .and_then(|key| self.fail_by_page.lock().unwrap().get(key).cloned())
                .or_else(|| self.fail_with.get(&cmd.r#type).cloned());
            Ok(tonic::Response::new(RpcResponse {
                id: cmd.id,
                r#type: "response".into(),
                command: cmd.r#type.clone(),
                success: fail.is_none(),
                data,
                error: fail.unwrap_or_default(),
                error_code: String::new(),
                error_data: String::new(),
                payload: self.payload_by_type.get(&cmd.r#type).cloned(),
            }))
        }

        type StreamEventsStream =
            Pin<Box<dyn tokio_stream::Stream<Item = Result<StreamEvent, tonic::Status>> + Send>>;

        async fn stream_events(
            &self,
            _request: tonic::Request<StreamRequest>,
        ) -> Result<tonic::Response<Self::StreamEventsStream>, tonic::Status> {
            if self.stream_fails {
                return Err(tonic::Status::internal("stream boom"));
            }
            if self.stream_idle {
                return Ok(tonic::Response::new(Box::pin(stream::pending())));
            }
            // One event, then idle (stream stays open).
            let first = StreamEvent {
                r#type: "ping".into(),
                data: String::new(),
                ..Default::default()
            };
            let idle = stream::pending();
            let once = stream::once(async move { Ok(first) });
            if self.stream_ends {
                return Ok(tonic::Response::new(Box::pin(once)));
            }
            Ok(tonic::Response::new(Box::pin(once.chain(idle))))
        }
    }

    /// The last request of `command_type` the mock received, for wire-shape
    /// asserts.
    fn last_request(
        requests: &Arc<std::sync::Mutex<Vec<RpcCommand>>>,
        command_type: &str,
    ) -> RpcCommand {
        requests
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|cmd| cmd.r#type == command_type)
            .cloned()
            .unwrap_or_else(|| panic!("no {command_type} request was sent"))
    }

    /// [`last_request`] for another test module: the surface lives in
    /// `workbench::live`, and only this module can reach the mock's log.
    pub(crate) fn last_request_of(mock: &ApiMock, command_type: &str) -> RpcCommand {
        last_request(&mock.requests, command_type)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn provider_configuration_calls_send_the_documented_wire_shape() {
        let mock = ApiMock {
            data_by_type: Arc::new(std::sync::Mutex::new(StdHashMap::from([
                (
                    "list_providers".into(),
                    r#"{"builtin":[{"id":"future","name":"Future","baseUrl":"https://api.future.test","hasApiKey":true,"modelCount":900}],"custom":[{"id":"acme","name":"Acme","api":"openai-completions","baseUrl":"https://api.acme.test/v1","hasApiKey":false,"models":[{"id":"m1","name":"M1"}]}]}"#
                        .into(),
                ),
                (
                    "sync_future_models".into(),
                    r#"{"synced":true,"modelCount":42,"revision":7}"#.into(),
                ),
                (
                    "get_agent_info".into(),
                    r#"{"version":"1.2.3","agentInstanceId":"agent-9","skillsCount":4}"#
                        .into(),
                ),
                (
                    "export_html".into(),
                    r#"{"path":"/tmp/session.html"}"#.into(),
                ),
                ("list_tool_calls".into(), r#"{"toolCalls":[]}"#.into()),
                (
                    "get_tool_output".into(),
                    r#"{"output":"hello"}"#.into(),
                ),
                (
                    "search_session_history".into(),
                    r#"{"hits":[]}"#.into(),
                ),
            ]))),
            ..Default::default()
        };
        let requests = mock.requests.clone();
        let addr = spawn_api_mock(mock).await;
        let (client, _events, _conn) = GrpcClient::new(&addr);
        client.set_current_session_id("sess-1");

        // ── Providers / auth ───────────────────────────────────────────
        let providers = client.list_providers().await.unwrap();
        assert_eq!(providers.len(), 2);
        assert_eq!(providers[0].id, "future");
        assert!(providers[0].builtin);
        assert_eq!(providers[0].model_count, 900);
        assert_eq!(providers[1].id, "acme");
        assert_eq!(providers[1].models.len(), 1);

        let input = ProviderInput {
            id: "acme".into(),
            name: "Acme".into(),
            api_type: "openai-completions".into(),
            base_url: "https://api.acme.test/v1".into(),
            models: vec![ProviderModelInput::new("m1", "M1")],
            api_key: Some("sk-test".into()),
            clear_api_key: false,
            create_only: true,
        };
        client.upsert_provider(&input).await.unwrap();
        let sent = last_request(&requests, "upsert_provider");
        let spec = sent.provider_config.clone().expect("provider_config");
        assert_eq!(spec.id, "acme");
        assert_eq!(spec.name, "Acme");
        assert_eq!(spec.api, "openai-completions");
        assert_eq!(spec.base_url, "https://api.acme.test/v1");
        assert_eq!(spec.api_key, "sk-test");
        assert!(spec.replace_models);
        assert!(spec.create_only);
        assert_eq!(spec.models.len(), 1);
        assert_eq!(spec.models[0].id, "m1");
        assert_eq!(spec.models[0].modalities, vec!["text".to_string()]);
        assert_eq!(spec.models[0].reasoning, Some(true));

        client.delete_provider("acme").await.unwrap();
        let spec = last_request(&requests, "delete_provider")
            .provider_config
            .expect("provider_config");
        assert_eq!(spec.id, "acme");
        // delete_provider only reads the id — nothing else may travel with it.
        assert_eq!(
            spec,
            future_rpc::proto::ProviderUpsert {
                id: "acme".into(),
                ..Default::default()
            }
        );

        client.set_auth_key("future", Some("sk-x")).await.unwrap();
        let update = last_request(&requests, "set_auth")
            .auth_update
            .expect("auth_update");
        assert_eq!(update.provider, "future");
        assert_eq!(update.key, "sk-x");
        assert!(!update.clear_key);
        // `None` and whitespace-only both clear the stored key.
        for key in [None, Some("   ")] {
            client.set_auth_key("future", key).await.unwrap();
            let update = last_request(&requests, "set_auth")
                .auth_update
                .expect("auth_update");
            assert_eq!(update.key, "");
            assert!(update.clear_key);
        }

        client.reload_auth().await.unwrap();
        assert!(!last_request(&requests, "reload_auth").id.is_empty());
        let synced = client.sync_future_models().await.unwrap();
        assert_eq!(synced.get("modelCount").and_then(Value::as_i64), Some(42));
        client.set_default_model("future/gpt-5").await.unwrap();
        assert_eq!(
            last_request(&requests, "set_default_model").model_id,
            "future/gpt-5"
        );
        let info = client.get_agent_info().await.unwrap();
        assert_eq!(info.get("version").and_then(Value::as_str), Some("1.2.3"));

        // ── Session inspection ─────────────────────────────────────────
        // The run-scoped reads address the run the client tracks (here: a
        // second mock whose `prompt` answers with a real run ack).
        let ack_data = "{\"run_id\":\"r1\",\"run_epoch\":1,\"accepted_state\":\"running\"}";
        let mock2 = ApiMock {
            data_by_type: Arc::new(std::sync::Mutex::new(StdHashMap::from([
                ("prompt".into(), ack_data.to_string()),
                ("list_tool_calls".into(), r#"{"toolCalls":[]}"#.into()),
                ("get_tool_output".into(), r#"{"output":"hello"}"#.into()),
            ]))),
            ..Default::default()
        };
        let requests2 = mock2.requests.clone();
        let addr2 = spawn_api_mock(mock2).await;
        let (client2, _events2, _conn2) = GrpcClient::new(&addr2);
        client2.set_current_session_id("sess-1");
        client2
            .prompt("go", "enqueue_if_busy", Vec::new())
            .await
            .unwrap();
        client2.list_tool_calls().await.unwrap();
        let cmd = last_request(&requests2, "list_tool_calls");
        assert_eq!(cmd.run_id, "r1");
        assert_eq!(cmd.session_id, "sess-1");
        assert_eq!(
            client2.get_tool_output("tool-1").await.unwrap()["output"],
            "hello"
        );
        let cmd = last_request(&requests2, "get_tool_output");
        assert_eq!(cmd.run_id, "r1");
        assert_eq!(cmd.tool_call_id.as_deref(), Some("tool-1"));
        client2.disconnect();

        // ── Session settings ───────────────────────────────────────────
        client.search_session_history("needle", 5).await.unwrap();
        let cmd = last_request(&requests, "search_session_history");
        assert_eq!(cmd.message, "needle");
        assert_eq!(cmd.limit, Some(5));
        assert_eq!(cmd.session_id, "sess-1");
        client.set_auto_compaction(true).await.unwrap();
        assert!(last_request(&requests, "set_auto_compaction").enabled);
        client.set_auto_retry(false).await.unwrap();
        assert!(!last_request(&requests, "set_auto_retry").enabled);
        client
            .set_tools(&["read".to_string(), "write".to_string()])
            .await
            .unwrap();
        assert_eq!(
            last_request(&requests, "set_tools").tools,
            vec!["read".to_string(), "write".to_string()]
        );
        client.disable_tools().await.unwrap();
        assert_eq!(
            last_request(&requests, "disable_tools").session_id,
            "sess-1"
        );
        let export = client.export_html().await.unwrap();
        assert_eq!(
            export.get("path").and_then(Value::as_str),
            Some("/tmp/session.html")
        );
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn provider_configuration_errors_and_empty_views_surface() {
        let mock = ApiMock {
            // list_providers/custom arrays missing entirely (an agent with no
            // configured providers) — the list is empty, not an error. The
            // prompt answers a live run so the run-scoped reads reach the
            // agent (and its failures) instead of the client-side guard.
            data_by_type: Arc::new(std::sync::Mutex::new(StdHashMap::from([
                ("list_providers".into(), String::new()),
                (
                    "prompt".into(),
                    "{\"run_id\":\"r1\",\"run_epoch\":1,\"accepted_state\":\"running\"}".into(),
                ),
            ]))),
            fail_with: StdHashMap::from([
                (
                    "upsert_provider".into(),
                    "provider_config.id is empty".into(),
                ),
                (
                    "delete_provider".into(),
                    "reserved for a built-in provider".into(),
                ),
                ("set_auth".into(), "auth_update.provider is empty".into()),
                ("reload_auth".into(), "reload failed".into()),
                ("sync_future_models".into(), "network down".into()),
                (
                    "set_default_model".into(),
                    "model is not in the catalog".into(),
                ),
                ("get_session_stats".into(), "no session".into()),
                ("export_html".into(), "failed to write file".into()),
                ("set_tools".into(), "unknown tool".into()),
                ("search_session_history".into(), "session not found".into()),
                ("set_auto_compaction".into(), "busy".into()),
                ("set_auto_retry".into(), "busy".into()),
                ("disable_tools".into(), "busy".into()),
                ("append_system_prompt".into(), "prompt too long".into()),
            ]),
            status_errors: StdHashMap::from([
                (
                    "get_agent_info".into(),
                    tonic::Status::unavailable("agent gone"),
                ),
                (
                    "get_tool_output".into(),
                    tonic::Status::internal("tool output boom"),
                ),
            ]),
            ..Default::default()
        };
        let seen = mock.seen.clone();
        let addr = spawn_api_mock(mock).await;
        let (client, _events, _conn) = GrpcClient::new(&addr);
        client.set_current_session_id("sess-1");

        // A payload the parser cannot read yields an empty list, never an error.
        assert!(client.list_providers().await.unwrap().is_empty());

        let input = crate::rpc::provider_types::ProviderInput {
            id: "acme".into(),
            name: "Acme".into(),
            api_type: "openai-completions".into(),
            base_url: "https://api.acme.test/v1".into(),
            ..Default::default()
        };
        assert_eq!(
            client.upsert_provider(&input).await.unwrap_err(),
            "provider_config.id is empty"
        );
        assert_eq!(
            client.delete_provider("future").await.unwrap_err(),
            "reserved for a built-in provider"
        );
        assert_eq!(
            client.set_auth_key("", None).await.unwrap_err(),
            "auth_update.provider is empty"
        );
        assert_eq!(client.reload_auth().await.unwrap_err(), "reload failed");
        assert_eq!(
            client.sync_future_models().await.unwrap_err(),
            "network down"
        );
        assert_eq!(
            client.set_default_model("nope").await.unwrap_err(),
            "model is not in the catalog"
        );
        assert!(client
            .get_agent_info()
            .await
            .unwrap_err()
            .contains("agent gone"));
        assert_eq!(client.get_session_stats().await.unwrap_err(), "no session");
        // Run-scoped read against a live (mock) run: the agent answers, so the
        // call succeeds (an empty payload still decodes to an object).
        client
            .prompt("go", "enqueue_if_busy", Vec::new())
            .await
            .unwrap();
        assert!(client.list_tool_calls().await.is_ok());
        assert_eq!(
            client.export_html().await.unwrap_err(),
            "failed to write file"
        );
        assert_eq!(
            client.set_tools(&["nope".to_string()]).await.unwrap_err(),
            "unknown tool"
        );
        assert_eq!(
            client.search_session_history("x", 1).await.unwrap_err(),
            "session not found"
        );
        assert!(client
            .get_tool_output("tool-1")
            .await
            .unwrap_err()
            .contains("tool output boom"));
        // The remaining wrappers take no interesting input — an error response
        // still has to surface instead of being swallowed.
        for result in [
            client.set_auto_compaction(true).await,
            client.set_auto_retry(true).await,
            client.disable_tools().await,
        ] {
            assert!(result.is_err(), "a failed response must surface");
        }
        assert!(!seen.lock().unwrap().is_empty());
        client.disconnect();
    }

    /// Client-side validation runs before the wire: an invalid provider never
    /// reaches the agent (and the form still learns why).
    #[tokio::test(flavor = "multi_thread")]
    async fn upsert_provider_validates_before_the_wire() {
        let mock = ApiMock::default();
        let seen = mock.seen.clone();
        let addr = spawn_api_mock(mock).await;
        let (client, _events, _conn) = GrpcClient::new(&addr);
        let invalid = ProviderInput {
            id: "Bad Id".into(),
            api_type: "openai-completions".into(),
            base_url: "https://api.acme.test/v1".into(),
            ..Default::default()
        };
        assert_eq!(
            client.upsert_provider(&invalid).await.unwrap_err(),
            "provider id must use lowercase letters, digits, '-' or '_'"
        );
        assert!(!seen.lock().unwrap().iter().any(|t| t == "upsert_provider"));
        client.disconnect();
    }

    /// A run-scoped read must keep working after the run ends (`active_run_id`
    /// is cleared on `agent_end`) and only fail when there was never a run.
    #[tokio::test(flavor = "multi_thread")]
    async fn tool_reads_use_the_active_then_the_last_run() {
        let mock = ApiMock {
            data_by_type: Arc::new(std::sync::Mutex::new(StdHashMap::from([
                (
                    "prompt".into(),
                    "{\"run_id\":\"r1\",\"run_epoch\":1,\"accepted_state\":\"running\"}".into(),
                ),
                ("get_state".into(), "{\"sessionId\":\"s1\"}".into()),
                ("list_tool_calls".into(), "{\"toolCalls\":[]}".into()),
            ]))),
            ..Default::default()
        };
        let requests = mock.requests.clone();
        let addr = spawn_api_mock(mock).await;
        let (client, _events, _conn) = GrpcClient::new(&addr);
        client.set_current_session_id("s1");

        // Never ran anything in this session.
        assert_eq!(
            client.list_tool_calls().await.unwrap_err(),
            "no run to list tool calls for"
        );
        assert_eq!(
            client.get_tool_output("tool-1").await.unwrap_err(),
            "no run to read tool output for"
        );

        client
            .prompt("go", "enqueue_if_busy", Vec::new())
            .await
            .unwrap();
        client.list_tool_calls().await.unwrap();
        assert_eq!(last_request(&requests, "list_tool_calls").run_id, "r1");

        // The run ends: get_state reports no active run, the last one is kept.
        client.get_state().await.unwrap();
        client.list_tool_calls().await.unwrap();
        assert_eq!(last_request(&requests, "list_tool_calls").run_id, "r1");

        // A different session has no run of its own.
        client.set_current_session_id("s2");
        assert!(client.list_tool_calls().await.is_err());
        client.disconnect();
    }

    /// Typed `payload` responses decode ahead of the JSON `data` fallback
    /// (get_agent_info / get_session_stats / sync_future_models are typed).
    #[tokio::test(flavor = "multi_thread")]
    async fn typed_payloads_decode_and_json_data_still_falls_back() {
        let mock = ApiMock {
            payload_by_type: StdHashMap::from([
                (
                    "get_agent_info".into(),
                    ResponsePayload {
                        kind: Some(response_payload::Kind::GetAgentInfo(AgentInfo {
                            version: "9.9.9".into(),
                            agent_instance_id: "agent-typed".into(),
                            skills_count: 3,
                            // Build identity travels with the same typed
                            // payload; set so the assertions below also cover
                            // the new fields' round trip through decode.
                            git_commit: "0123456789abcdef0123456789abcdef01234567".into(),
                            git_commit_short: "0123456".into(),
                            git_dirty: Some(true),
                            build_target: "x86_64-unknown-linux-gnu".into(),
                            build_profile: "release".into(),
                        })),
                    },
                ),
                (
                    "sync_future_models".into(),
                    ResponsePayload {
                        kind: Some(response_payload::Kind::SyncFutureModels(
                            SyncFutureModelsResult {
                                synced: true,
                                model_count: 1_234,
                                revision: 5,
                            },
                        )),
                    },
                ),
                (
                    "get_session_stats".into(),
                    ResponsePayload {
                        kind: Some(response_payload::Kind::GetSessionStats(
                            SessionStatsResponse {
                                session_file: "/tmp/s.jsonl".into(),
                                session_id: "s1".into(),
                                user_messages: 2,
                                assistant_messages: 3,
                                tool_calls: 4,
                                tool_results: 4,
                                total_messages: 9,
                                tokens: Some(StatsTokens {
                                    input: 100,
                                    output: 50,
                                    cache_read: 10,
                                    total: 150,
                                    cache_write: 3,
                                    cache_hit_rate: Some(0.1),
                                    reasoning_tokens: Some(7),
                                }),
                                cost: 1.5,
                                estimated_cost_cny: Some(1.5),
                                estimate_partial: Some(false),
                                estimated_cost_usd: None,
                                open_code_cost_usd: None,
                                open_code_partial: None,
                                provider_credits: Some(0.),
                                credits_partial: Some(true),
                            },
                        )),
                    },
                ),
            ]),
            // Stale JSON `data` for the same commands: the typed payload wins.
            data_by_type: Arc::new(std::sync::Mutex::new(StdHashMap::from([
                (
                    "get_agent_info".into(),
                    "{\"version\":\"0.0.0\",\"agentInstanceId\":\"stale\"}".into(),
                ),
                (
                    "sync_future_models".into(),
                    "{\"synced\":false,\"modelCount\":1}".into(),
                ),
            ]))),
            ..Default::default()
        };
        let addr = spawn_api_mock(mock).await;
        let (client, _events, _conn) = GrpcClient::new(&addr);
        client.set_current_session_id("s1");

        let info = client.get_agent_info().await.unwrap();
        assert_eq!(info["version"], "9.9.9");
        assert_eq!(info["agentInstanceId"], "agent-typed");
        assert_eq!(info["skillsCount"], 3);
        // The build identity must survive the typed decode too, otherwise a
        // client comparing the running Agent against a checkout would read the
        // stale JSON `data` fallback instead of the real commit.
        assert_eq!(
            info["gitCommit"],
            "0123456789abcdef0123456789abcdef01234567"
        );
        assert_eq!(info["gitCommitShort"], "0123456");
        assert_eq!(info["gitDirty"], true);
        assert_eq!(info["buildTarget"], "x86_64-unknown-linux-gnu");
        assert_eq!(info["buildProfile"], "release");

        let synced = client.sync_future_models().await.unwrap();
        assert_eq!(synced["synced"], true);
        assert_eq!(synced["modelCount"], 1_234);
        assert_eq!(synced["revision"], 5);

        let stats = client.get_session_stats().await.unwrap();
        assert_eq!(stats["sessionId"], "s1");
        assert_eq!(stats["toolCalls"], 4);
        assert_eq!(stats["tokens"]["total"], 150);
        assert_eq!(stats["tokens"]["cacheWrite"], 3);
        assert_eq!(stats["tokens"]["cacheHitRate"], 0.1);
        assert_eq!(stats["tokens"]["reasoningTokens"], 7);
        assert_eq!(stats["cost"], 1.5);
        assert_eq!(stats["providerCredits"], 0.);
        assert_eq!(stats["estimatedCostCny"], 1.5);
        assert_eq!(stats["creditsPartial"], true);
        assert_eq!(stats["estimatePartial"], false);
        client.disconnect();
    }

    /// A transcript larger than tonic's 4 MiB decoding default must load. This
    /// is the reported switch-session failure — "its transcript could not be
    /// loaded (Error, decoded message length too large: found N bytes, the
    /// limit is: 4194304 bytes)" — where the Agent had encoded a perfectly
    /// valid `get_messages` response (its own cap is 32 MiB) and only the
    /// client's untuned decoding limit rejected it.
    #[tokio::test(flavor = "multi_thread")]
    async fn oversized_transcript_loads() {
        // Past the 4 MiB default, far below the 32 MiB cap.
        let filler = "x".repeat(6 * 1024 * 1024);
        let mock = ApiMock {
            data_by_type: Arc::new(std::sync::Mutex::new(StdHashMap::from([(
                "get_messages".to_string(),
                json!({
                    "messages": [{"role": "user", "blocks": [{"type": "text", "text": filler}]}]
                })
                .to_string(),
            )]))),
            ..Default::default()
        };
        let addr = spawn_api_mock(mock).await;
        let (client, _events, _conn) = GrpcClient::new(&addr);
        client.set_current_session_id("s1");

        let messages = client
            .get_messages()
            .await
            .expect("an oversized transcript must decode, not fail the switch");
        assert_eq!(
            messages["messages"][0]["blocks"][0]["text"]
                .as_str()
                .map(str::len),
            Some(6 * 1024 * 1024)
        );
        client.disconnect();
    }

    /// A mock that answers each `(type, json)` pair, plus the log of every
    /// command type it was asked. Constructed here because the fields are
    /// private to this module; a caller outside it only needs the answer table.
    pub(crate) fn api_mock_answering(
        pairs: &[(&str, &str)],
    ) -> (ApiMock, Arc<std::sync::Mutex<Vec<String>>>) {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let data: StdHashMap<String, String> = pairs
            .iter()
            .map(|(kind, body)| ((*kind).to_string(), (*body).to_string()))
            .collect();
        let mock = ApiMock {
            data_by_type: Arc::new(std::sync::Mutex::new(data)),
            seen: seen.clone(),
            ..Default::default()
        };
        (mock, seen)
    }

    /// The same mock, taking `delay_ms` to answer each unary command: the slow
    /// agent a surface has to stay usable against. The answer table is the same
    /// `pub(crate)` field, so a test can move it between calls.
    pub(crate) fn api_mock_slow(
        pairs: &[(&str, &str)],
        delay_ms: u64,
    ) -> (ApiMock, Arc<std::sync::Mutex<Vec<String>>>) {
        let (mock, seen) = api_mock_answering(pairs);
        (
            ApiMock {
                unary_delay_ms: delay_ms,
                ..mock
            },
            seen,
        )
    }

    /// The same mock, with one command answering `success: false`.
    pub(crate) fn api_mock_failing(
        pairs: &[(&str, &str)],
        command: &str,
        error: &str,
    ) -> (ApiMock, Arc<std::sync::Mutex<Vec<String>>>) {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let data: StdHashMap<String, String> = pairs
            .iter()
            .map(|(kind, body)| ((*kind).to_string(), (*body).to_string()))
            .collect();
        let mock = ApiMock {
            data_by_type: Arc::new(std::sync::Mutex::new(data)),
            fail_with: StdHashMap::from([(command.to_string(), error.to_string())]),
            seen: seen.clone(),
            ..Default::default()
        };
        (mock, seen)
    }

    /// A mock whose answers depend on the request's `offset` as well as its type.
    ///
    /// The plain tables are keyed by command type alone, so a **walk** could not
    /// be tested at all: `/fusion-log` reads the same command at a new offset
    /// until the log ends, and every call came back the same page — which made
    /// "the page advanced" and "a later page failed" arms unreachable rather
    /// than untested. `pages` is the body each offset answers with; `fail_at` is
    /// the offset that answers as a failure instead.
    pub(crate) fn api_mock_per_page(
        pairs: &[(&str, &str)],
        pages: &[(&str, i64, &str)],
        fail_at: &[(&str, i64, &str)],
    ) -> (ApiMock, Arc<std::sync::Mutex<Vec<String>>>) {
        let (mock, seen) = api_mock_answering(pairs);
        let answers: StdHashMap<(String, i64), String> = pages
            .iter()
            .map(|(kind, offset, body)| ((kind.to_string(), *offset), body.to_string()))
            .collect();
        let failures: StdHashMap<(String, i64), String> = fail_at
            .iter()
            .map(|(kind, offset, error)| ((kind.to_string(), *offset), error.to_string()))
            .collect();
        (
            ApiMock {
                data_by_page: Arc::new(std::sync::Mutex::new(answers)),
                fail_by_page: Arc::new(std::sync::Mutex::new(failures)),
                ..mock
            },
            seen,
        )
    }

    /// A mock whose answer table the caller keeps, so one command can answer
    /// differently later in the same test — `get_state` before and after a
    /// session switch, say. The table starts empty (`api_mock_answering` fills
    /// one it keeps to itself).
    pub(crate) fn api_mock_with_table(
        table: Arc<std::sync::Mutex<StdHashMap<String, String>>>,
    ) -> ApiMock {
        ApiMock {
            data_by_type: table,
            ..Default::default()
        }
    }

    pub(crate) async fn spawn_api_mock(mock: ApiMock) -> String {
        // Every socket-using test in this crate comes through here, and the
        // process needs more descriptors than a default shell grants once they
        // run in parallel (see `test_env::ensure_fd_headroom`).
        crate::test_env::ensure_fd_headroom();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let incoming = TcpIncoming::from_listener(listener, true, None).unwrap();
        // Spawn the serve future directly (no async block → no never-taken
        // completion tail).
        tokio::spawn(
            Server::builder()
                .add_service(FutureAgentServer::new(mock))
                .serve_with_incoming(incoming),
        );
        format!("127.0.0.1:{}", addr.port())
    }

    #[tokio::test]
    async fn no_context_files_follows_session_changes_and_precedes_requests() {
        let mock = ApiMock::default();
        let requests = mock.requests.clone();
        let addr = spawn_api_mock(mock).await;
        let (client, _events, mut conn) = GrpcClient::new(&addr);
        let client = client.with_no_context_files(true);
        for session_id in ["first-session", "new-session"] {
            client.set_current_session_id(session_id);
            wait_connected(&mut conn).await;
            for command in ["get_state", "reload_config", "prompt"] {
                client.call(command, RpcCommand::default()).await.unwrap();
            }
        }
        let requests = requests.lock().unwrap();
        // Ignore the client's own background probes (the heartbeat/connect
        // check): this assertion is about the per-session call pairs.
        let relevant: Vec<_> = requests
            .iter()
            .filter(|cmd| !matches!(cmd.r#type.as_str(), "list_models" | "get_agent_readiness"))
            .collect();
        assert_eq!(relevant.len(), 12);
        for (pair, session_id) in relevant.as_chunks::<2>().0.iter().zip([
            "first-session",
            "first-session",
            "first-session",
            "new-session",
            "new-session",
            "new-session",
        ]) {
            assert_eq!(pair[0].r#type, "set_context_files");
            assert!(!pair[0].enabled);
            assert_eq!(pair[0].session_id, session_id);
            assert_eq!(pair[1].session_id, session_id);
        }
        client.disconnect();
    }

    #[tokio::test]
    async fn no_context_files_rejection_prevents_prompt() {
        let mock = ApiMock {
            fail_with: StdHashMap::from([("set_context_files".into(), "unsupported".into())]),
            ..Default::default()
        };
        let seen = mock.seen.clone();
        let addr = spawn_api_mock(mock).await;
        let (client, _events, mut conn) = GrpcClient::new(&addr);
        let client = client.with_no_context_files(true);
        client.set_current_session_id("s1");
        wait_connected(&mut conn).await;
        assert_eq!(
            client
                .prompt("hi", "enqueue_if_busy", Vec::new())
                .await
                .unwrap_err(),
            "unsupported"
        );
        assert!(!seen.lock().unwrap().iter().any(|cmd| cmd == "prompt"));
        client.disconnect();
    }

    // ─── Sandbox / skills / lifecycle wrappers ─────────────────────────

    /// Each wrapper added with the TUI-parity round puts its argument on the
    /// exact field the agent reads (`sandbox_policy.tier`, `mode`, `run_id`,
    /// `command` + `shell_timeout_ms`, …) and hands the response back verbatim
    /// — including the sandbox downgrade, which the wrapper deliberately does
    /// not flatten into `()`.
    #[tokio::test(flavor = "multi_thread")]
    async fn sandbox_skills_and_lifecycle_wrappers_reach_the_wire() {
        let mock = ApiMock {
            data_by_type: Arc::new(std::sync::Mutex::new(StdHashMap::from([
                (
                    "probe_sandbox".into(),
                    r#"{"available":true,"code":"available","backend":"macos_seatbelt"}"#.into(),
                ),
                (
                    "probe_windows_sandbox".into(),
                    r#"{"available":false,"code":"platform_unsupported"}"#.into(),
                ),
                (
                    "set_sandbox_policy".into(),
                    r#"{"tier":"manual","requestedTier":"sandbox","sandboxAvailable":false,"sandboxCode":"binary_missing"}"#
                        .into(),
                ),
                ("get_commands".into(), r#"{"commands":[]}"#.into()),
                (
                    "refresh_skills".into(),
                    r#"{"refreshed":true,"skills":[],"skills_count":0}"#.into(),
                ),
                ("delete_session".into(), r#"{"sessionId":"s2"}"#.into()),
                ("generate_session_title".into(), r#"{"title":"hi"}"#.into()),
                ("get_runtime_metrics".into(), r#"{"activeRunGauge":0}"#.into()),
                (
                    "get_run_snapshot".into(),
                    r#"{"runSnapshot":true,"watermark":3}"#.into(),
                ),
                ("shell".into(), r#"{"output":"hi\n","exitCode":0}"#.into()),
            ]))),
            ..Default::default()
        };
        let requests = mock.requests.clone();
        let addr = spawn_api_mock(mock).await;
        let (client, _events, _conn) = GrpcClient::new(&addr);

        let probe = client.probe_sandbox().await.unwrap();
        assert_eq!(probe["backend"], "macos_seatbelt");
        assert_eq!(
            client.probe_windows_sandbox().await.unwrap()["code"],
            "platform_unsupported"
        );
        // The downgrade survives the wrapper: requested sandbox, got manual.
        let policy = client
            .set_sandbox_policy(ApprovalMode::Sandbox)
            .await
            .unwrap();
        assert_eq!(policy["tier"], "manual");
        assert_eq!(policy["requestedTier"], "sandbox");
        assert_eq!(
            client.get_commands().await.unwrap()["commands"],
            serde_json::json!([])
        );
        assert!(client.refresh_skills().await.unwrap()["refreshed"]
            .as_bool()
            .unwrap());
        assert_eq!(
            client.delete_session("s2").await.unwrap()["sessionId"],
            "s2"
        );
        assert_eq!(
            client.generate_session_title("zh").await.unwrap()["title"],
            "hi"
        );
        assert_eq!(
            client.get_runtime_metrics().await.unwrap()["activeRunGauge"],
            0
        );
        assert_eq!(
            client.get_run_snapshot("run-9").await.unwrap()["watermark"],
            3
        );
        client.set_context_files(false).await.unwrap();
        assert_eq!(client.shell("ls -la", 0).await.unwrap()["exitCode"], 0);
        assert_eq!(client.shell("ls", 5_000).await.unwrap()["output"], "hi\n");

        let sent = requests.lock().unwrap().clone();
        let last = |command: &str| {
            sent.iter()
                .rfind(|cmd| cmd.r#type == command)
                .cloned()
                .unwrap_or_else(|| panic!("{command} never reached the agent"))
        };
        assert_eq!(
            last("set_sandbox_policy")
                .sandbox_policy
                .as_ref()
                .unwrap()
                .tier,
            "sandbox"
        );
        assert_eq!(last("delete_session").session_id, "s2");
        assert_eq!(last("generate_session_title").mode, "zh");
        assert_eq!(last("get_run_snapshot").run_id, "run-9");
        assert!(!last("set_context_files").enabled);
        assert_eq!(last("shell").command, "ls");
        assert_eq!(last("shell").shell_timeout_ms, 5_000);
        // The probes and the skills catalogue carry no arguments at all.
        assert_eq!(last("probe_sandbox").session_id, "");
        assert_eq!(last("refresh_skills").session_id, "");
        client.disconnect();
    }

    /// A failed write is an `Err`, never a silent `Ok(())`; and the run-scoped
    /// snapshot names its own client-side reason when the session has no run.
    #[tokio::test(flavor = "multi_thread")]
    async fn lifecycle_wrapper_failures_surface_and_snapshot_needs_a_run() {
        let mock = ApiMock {
            fail_with: StdHashMap::from([("set_context_files".into(), "nope".into())]),
            ..Default::default()
        };
        let addr = spawn_api_mock(mock).await;
        let (client, _events, _conn) = GrpcClient::new(&addr);
        assert_eq!(client.set_context_files(true).await.unwrap_err(), "nope");
        assert_eq!(
            client.snapshot_run_id().unwrap_err(),
            "no run to snapshot yet"
        );
        client.disconnect();
    }

    #[test]
    fn grpc_addr_env_override() {
        let _guard = crate::test_env::lock();
        fn restore(key: &str, old: Option<std::ffi::OsString>) {
            match old {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
        let old = std::env::var_os("FUTURE_AGENT_GRPC_ADDR");
        std::env::remove_var("FUTURE_AGENT_GRPC_ADDR");
        assert_eq!(grpc_addr(), "auto");
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", "example:1234");
        assert_eq!(grpc_addr(), "example:1234");
        // Both restore arms.
        restore("FUTURE_AGENT_GRPC_ADDR", Some("ambient".into()));
        assert_eq!(grpc_addr(), "ambient");
        restore("FUTURE_AGENT_GRPC_ADDR", None);
        assert_eq!(grpc_addr(), "auto");
        restore("FUTURE_AGENT_GRPC_ADDR", old);
    }

    /// The history pager's wire shape and cursor arithmetic.
    ///
    /// `get_session_entries` is the only history read with a cursor; a TUI that
    /// asked for it without `before`/`limit` would get the whole session in one
    /// response, which is the shape this paging exists to avoid.
    #[tokio::test(flavor = "multi_thread")]
    async fn history_paging_asks_for_one_backward_page_and_parses_the_cursor() {
        let mock = ApiMock {
            data_by_type: Arc::new(std::sync::Mutex::new(StdHashMap::from([(
                "get_session_entries".to_string(),
                r#"{"entries":[{"id":"e1","kind":"user","role":"user","blocks":[{"kind":"text","text":"hi"}]}],"hasMore":true,"nextOffset":42}"#
                    .to_string(),
            )]))),
            ..Default::default()
        };
        let requests = mock.requests.clone();
        let addr = spawn_api_mock(mock).await;
        let (client, _events, _conn) = GrpcClient::new(&addr);
        client.set_current_session_id("other-session");

        // The tail read starts past the end (`i64::MAX`) with a bounded page.
        let tail = client.session_tail_page("sess-1").await.unwrap();
        let cmd = last_request(&requests, "get_session_entries");
        assert_eq!(
            cmd.session_id, "sess-1",
            "the page addresses its own session"
        );
        assert_eq!(cmd.before, Some(i64::MAX));
        assert_eq!(
            cmd.limit,
            Some(3),
            "the first page is the conversation's tail, not ten exchanges of it"
        );
        assert_eq!(cmd.offset, None, "the forward cursor must not be sent");
        assert_eq!(tail.entries.len(), 1);
        assert!(tail.has_more);
        assert_eq!(tail.next_offset, 42);

        // The next page resumes at the cursor, at the paging size.
        client.session_older_page("sess-1", 42).await.unwrap();
        let cmd = last_request(&requests, "get_session_entries");
        assert_eq!(cmd.before, Some(42));
        assert_eq!(cmd.limit, Some(10), "a deliberate page-up asks for ten");
        client.disconnect();
    }

    /// The paged response also travels as a typed payload — that is the shape
    /// the Agent actually sends (`get_session_entries` is in its typed-command
    /// list, and a typed response carries no JSON `data` at all). The cursor
    /// must survive that decode, or the TUI would page a history it can never
    /// continue past.
    #[tokio::test(flavor = "multi_thread")]
    async fn history_paging_reads_the_typed_page_and_its_cursor() {
        let mut typed = StdHashMap::new();
        typed.insert(
            "get_session_entries".to_string(),
            ResponsePayload {
                kind: Some(response_payload::Kind::GetSessionEntries(
                    future_rpc::proto::SessionEntriesResponse {
                        fragment: None,
                        entries: vec![future_rpc::proto::SessionEntry {
                            id: "e1".into(),
                            role: "user".into(),
                            kind: "user".into(),
                            created_at_ms: 1_754_000_000_000,
                            blocks: vec![future_rpc::proto::MessageBlock {
                                kind: "text".into(),
                                text: Some("typed page row".into()),
                                ..Default::default()
                            }],
                            ..Default::default()
                        }],
                        has_more: true,
                        next_offset: 7,
                        // The TUI pager continues by cursor only: an `offset`
                        // reader's row total has no consumer here, so this page
                        // carries none (like one from a sender that predates it).
                        total: None,
                    },
                )),
            },
        );
        let mock = ApiMock {
            payload_by_type: typed,
            // Stale JSON `data` with no cursor: the typed payload must win, or
            // the page would look like the end of the history.
            data_by_type: Arc::new(std::sync::Mutex::new(StdHashMap::from([(
                "get_session_entries".to_string(),
                r#"{"entries":[]}"#.to_string(),
            )]))),
            ..Default::default()
        };
        let addr = spawn_api_mock(mock).await;
        let (client, _events, _conn) = GrpcClient::new(&addr);
        client.set_current_session_id("sess-1");

        let page = client.session_tail_page("sess-1").await.unwrap();
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0]["kind"], "user");
        assert_eq!(page.entries[0]["blocks"][0]["text"], "typed page row");
        assert!(page.has_more, "the typed cursor survived the decode");
        assert_eq!(page.next_offset, 7);
        client.disconnect();
    }

    /// A response the pager shaped as "nothing older" — a final page, an agent
    /// that ignores the cursor, or the legacy whole-history `messages` shape —
    /// parses to a page with paging off, never to an error.
    #[tokio::test(flavor = "multi_thread")]
    async fn history_paging_reads_final_legacy_and_empty_pages() {
        let mock = ApiMock {
            data_by_type: Arc::new(std::sync::Mutex::new(StdHashMap::from([
                (
                    "get_session_entries".to_string(),
                    r#"{"entries":[]}"#.to_string(),
                ),
                (
                    "get_messages".to_string(),
                    r#"{"messages":[{"role":"user","blocks":[{"kind":"text","text":"old"}]}]}"#
                        .to_string(),
                ),
            ]))),
            ..Default::default()
        };
        let addr = spawn_api_mock(mock).await;
        let (client, _events, _conn) = GrpcClient::new(&addr);
        client.set_current_session_id("sess-1");

        let page = client.session_tail_page("sess-1").await.unwrap();
        assert!(page.entries.is_empty());
        assert!(!page.has_more, "nothing older to ask for");
        assert_eq!(page.next_offset, 0);

        // The legacy shape carries rows but no cursor: paging stays off.
        let legacy = client.get_messages().await.unwrap();
        let page = SessionEntriesPage::from_value(&legacy);
        assert_eq!(page.entries.len(), 1);
        assert!(!page.has_more);
        assert_eq!(page.next_offset, 0);
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn session_management_calls() {
        let addr = spawn_api_mock(ApiMock {
            data_by_type: Arc::new(std::sync::Mutex::new(StdHashMap::from([
                ("new_session".into(), "{\"sessionId\":\"s-new\"}".into()),
                ("switch_session".into(), "{\"cancelled\":false}".into()),
                ("fork".into(), "{\"sessionId\":\"s-fork\"}".into()),
                ("clone".into(), "{\"sessionId\":\"s-clone\"}".into()),
                (
                    "list_sessions".into(),
                    "{\"sessions\":[{\"id\":\"s1\",\"cwd\":\"/tmp\",\"updatedAt\":\"2026-01-01\",\"model\":\"m\"}, {\"bad\":true}]}"
                        .into(),
                ),
            ]))),
            seen: Arc::new(std::sync::Mutex::new(Vec::new())),
            ..Default::default()
        })
        .await;
        let (client, _events, _conn) = GrpcClient::new(&addr);

        // new_session with a sessionId updates the current session.
        let v = client
            .new_session(None, None, Some("m"), Some("high"))
            .await
            .unwrap();
        assert_eq!(v.get("sessionId").and_then(Value::as_str), Some("s-new"));
        assert_eq!(client.get_current_session_id(), "s-new");

        // switch (not cancelled) → current session changes.
        let v = client.switch_session("s-2").await.unwrap();
        assert_eq!(v.get("cancelled").and_then(Value::as_bool), Some(false));
        assert_eq!(client.get_current_session_id(), "s-2");

        // fork + clone pick up their returned session ids.
        client.fork("entry-1").await.unwrap();
        assert_eq!(client.get_current_session_id(), "s-fork");
        client.clone_session().await.unwrap();
        assert_eq!(client.get_current_session_id(), "s-clone");

        // Plain calls.
        client.set_session_name("name").await.unwrap();
        let sessions = client.list_sessions().await.unwrap();
        assert_eq!(sessions.len(), 1); // the malformed entry is dropped
        assert_eq!(sessions[0].id, "s1");
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn new_session_does_not_inherit_current_session_id() {
        // Regression: `call` used to backfill the current session id onto
        // every command with an empty one — including `new_session`, which
        // the agent then read as "create/restore THAT id", handing back the
        // same session with its full history (so /new looked like a no-op).
        let seen_sessions = Arc::new(std::sync::Mutex::new(Vec::new()));
        let addr = spawn_api_mock(ApiMock {
            data_by_type: Arc::new(std::sync::Mutex::new(StdHashMap::from([
                ("new_session".into(), "{\"sessionId\":\"s-new\"}".into()),
                ("get_state".into(), "{\"sessionId\":\"s-new\"}".into()),
            ]))),
            seen_sessions: seen_sessions.clone(),
            ..Default::default()
        })
        .await;
        let (client, _events, _conn) = GrpcClient::new(&addr);
        client.set_current_session_id("s-old");

        client.new_session(None, None, None, None).await.unwrap();
        assert_eq!(client.get_current_session_id(), "s-new");
        // Other commands still inherit the current session id (routing).
        client.get_state().await.unwrap();

        let seen = seen_sessions.lock().unwrap().clone();
        assert!(
            seen.iter()
                .any(|(t, sid)| t == "new_session" && sid.is_empty()),
            "new_session must be sent session-less, saw {seen:?}"
        );
        assert!(
            seen.iter()
                .any(|(t, sid)| t == "get_state" && sid == "s-new"),
            "other commands keep routing by session id, saw {seen:?}"
        );
        client.disconnect();
    }

    /// A chat names its scratch directory after the session id, so the id the
    /// caller mints is the id the agent must open — not one of its own.
    #[tokio::test(flavor = "multi_thread")]
    async fn new_session_sends_the_session_id_the_caller_minted() {
        let seen_sessions = Arc::new(std::sync::Mutex::new(Vec::new()));
        let addr = spawn_api_mock(ApiMock {
            data_by_type: Arc::new(std::sync::Mutex::new(StdHashMap::from([(
                "new_session".into(),
                "{\"sessionId\":\"minted-id\"}".into(),
            )]))),
            seen_sessions: seen_sessions.clone(),
            ..Default::default()
        })
        .await;
        let (client, _events, _conn) = GrpcClient::new(&addr);

        client
            .new_session(Some("minted-id"), Some("/work/chat/x"), None, None)
            .await
            .unwrap();
        let seen = seen_sessions.lock().unwrap().clone();
        assert!(
            seen.iter()
                .any(|(t, sid)| t == "new_session" && sid == "minted-id"),
            "the minted id must reach the agent, saw {seen:?}"
        );
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn switch_session_cancelled_keeps_current() {
        let addr = spawn_api_mock(ApiMock {
            data_by_type: Arc::new(std::sync::Mutex::new(StdHashMap::from([(
                "switch_session".into(),
                "{\"cancelled\":true}".into(),
            )]))),
            ..Default::default()
        })
        .await;
        let (client, _events, _conn) = GrpcClient::new(&addr);
        client.set_current_session_id("keep-me");
        let before = client.get_current_session_id();
        client.switch_session("other").await.unwrap();
        assert_eq!(client.get_current_session_id(), before);
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn core_rpc_calls_and_run_bookkeeping() {
        let addr = spawn_api_mock(ApiMock {
            data_by_type: Arc::new(std::sync::Mutex::new(StdHashMap::from([
                (
                    "prompt".into(),
                    "{\"run_id\":\"r1\",\"run_epoch\":1,\"accepted_state\":\"running\"}".into(),
                ),
                (
                    "get_state".into(),
                    "{\"sessionId\":\"s1\",\"activeRun\":{\"runId\":\"r1\",\"epoch\":1,\"state\":\"running\",\"lastEventIdx\":0},\"queuedRuns\":[{\"runId\":\"q1\",\"runSequence\":1,\"clientRequestId\":\"req-1\",\"queuePosition\":1,\"acceptedAt\":\"2026-01-01\",\"displayText\":\"hello\"}],\"agentInstanceId\":\"agent-1\"}"
                        .into(),
                ),
                ("get_messages".into(), "{\"messages\":[]}".into()),
                ("cycle_model".into(), "{\"model\":\"m2\"}".into()),
                (
                    "list_models".into(),
                    "{\"models\":[{\"id\":\"gpt-4o\",\"label\":\"GPT-4o\",\"provider\":\"openai\"}, {\"bad\":true}]}".into(),
                ),
                ("cycle_thinking_level".into(), "{\"level\":\"high\"}".into()),
                (
                    "compact".into(),
                    "{\"accepted\":true,\"operationId\":\"cmp-1\"}".into(),
                ),
                ("reload_config".into(), "{\"reloaded\":true}".into()),
            ]))),
            ..Default::default()
        })
        .await;
        let (client, _events, _conn) = GrpcClient::new(&addr);
        client.set_current_session_id("s1");

        // prompt (running) → run tracked as active.
        let ack = client.prompt("hello", "queue", Vec::new()).await.unwrap();
        assert_eq!(ack.run_id, "r1");
        assert!(client.has_running_run());

        // get_state reconciles runs from the server view.
        let state = client.get_state().await.unwrap();
        assert_eq!(state.session_id, "s1");
        assert!(client.has_running_run());

        client.abort().await.unwrap();
        client.cancel_queued_run("q1").await.unwrap();
        client.get_messages().await.unwrap();
        client.set_model("m2").await.unwrap();
        client.cycle_model().await.unwrap();
        let models = client.list_models().await.unwrap();
        assert_eq!(models.len(), 1);
        client.set_thinking_level("high").await.unwrap();
        client.cycle_thinking_level().await.unwrap();
        client.compact(Some("focus on x")).await.unwrap();
        client.set_cwd("/tmp").await.unwrap();
        client
            .approval_decision("tool-1", true, "looks safe")
            .await
            .unwrap();
        client
            .approval_decision("tool-2", false, "too risky")
            .await
            .unwrap();
        client.set_permission_level("auto").await.unwrap();
        client.reload_config().await.unwrap();
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn prompt_queued_state_and_lost_run_detection() {
        let data = Arc::new(std::sync::Mutex::new(StdHashMap::from([
            (
                "prompt".to_string(),
                "{\"run_id\":\"q1\",\"run_epoch\":1,\"accepted_state\":\"queued\",\"queue_position\":1}".to_string(),
            ),
            (
                "get_state".to_string(),
                "{\"sessionId\":\"s1\",\"agentInstanceId\":\"agent-1\",\"queuedRuns\":[{\"runId\":\"q1\",\"runSequence\":1,\"clientRequestId\":\"req-1\",\"queuePosition\":1,\"acceptedAt\":\"2026-01-01\",\"displayText\":\"hi\"}]}".to_string(),
            ),
        ])));
        let addr = spawn_api_mock(ApiMock {
            data_by_type: data.clone(),
            ..Default::default()
        })
        .await;
        let (client, _events, _conn) = GrpcClient::new(&addr);
        client.set_current_session_id("s1");

        let ack = client.prompt("later", "queue", Vec::new()).await.unwrap();
        assert_eq!(ack.accepted_state, "queued");
        assert!(!client.has_running_run());

        // First get_state registers agent-1 and the queued run.
        client.get_state().await.unwrap();
        // The agent restarts (instance id changes) → the queued run the
        // client still tracks is reported lost.
        data.lock().unwrap().insert(
            "get_state".to_string(),
            "{\"sessionId\":\"s1\",\"agentInstanceId\":\"agent-2\",\"queuedRuns\":[]}".to_string(),
        );
        // Requeue the run locally so there is something to lose.
        client.prompt("again", "queue", Vec::new()).await.unwrap();
        client.get_state().await.unwrap();
        assert_eq!(client.take_lost_queued_run_ids(), vec!["q1".to_string()]);
        // Second take drains.
        assert!(client.take_lost_queued_run_ids().is_empty());
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn execute_unary_edge_cases() {
        // Status error with a message.
        let addr = spawn_api_mock(ApiMock {
            status_errors: StdHashMap::from([(
                "get_state".into(),
                tonic::Status::unavailable("connection refused"),
            )]),
            ..Default::default()
        })
        .await;
        let err = execute_unary(
            &addr,
            RpcCommand {
                r#type: "get_state".into(),
                ..Default::default()
            },
            5,
        )
        .await
        .unwrap_err();
        assert!(err.contains("connection refused"));

        // Empty data → Null; non-JSON data now also decodes to Null
        // (typed-first decode, no string passthrough).
        let addr = spawn_api_mock(ApiMock {
            data_by_type: Arc::new(std::sync::Mutex::new(StdHashMap::from([
                ("get_state".into(), String::new()),
                ("get_messages".into(), "raw text".into()),
            ]))),
            ..Default::default()
        })
        .await;
        let v = execute_unary(
            &addr,
            RpcCommand {
                r#type: "get_state".into(),
                ..Default::default()
            },
            5,
        )
        .await
        .unwrap();
        assert!(v.is_null());
        let v = execute_unary(
            &addr,
            RpcCommand {
                r#type: "get_messages".into(),
                ..Default::default()
            },
            5,
        )
        .await
        .unwrap();
        assert!(v.is_null());
    }

    /// One live `stream_events` subscription.
    type EventSubscriber = mpsc::UnboundedSender<Result<StreamEvent, tonic::Status>>;
    /// Every live subscription, in creation order.
    type EventSubscribers = Arc<Mutex<Vec<EventSubscriber>>>;

    /// Test-owned event source behind [`EventfulMock`].
    ///
    /// Every `stream_events` call is served a live stream of its own, the way
    /// the real agent behaves: a session change or `connectEvents` makes the
    /// client resubscribe, and the new subscription has to keep receiving. (The
    /// previous single-shot channel handed the *first* subscription the real
    /// receiver and every resubscribe an empty `pending()` stream, so a poke
    /// that landed while the client was already attached killed the stream and
    /// the test's next send panicked with `SendError`.)
    ///
    /// A poke can also make the manager abandon a subscription it has just
    /// created — it returns `Poked` at the top of its loop *before* reading a
    /// message — so a test must prove delivery (see `attach`) rather than wait
    /// for a subscription to exist.
    #[derive(Clone, Default)]
    struct EventSource {
        subscribers: EventSubscribers,
        /// `stream_events` calls served so far (monotonic).
        subscribes: Arc<std::sync::atomic::AtomicUsize>,
        /// Woken on every subscribe.
        attached: Arc<Notify>,
    }

    impl EventSource {
        /// Serve one `stream_events` call: a live stream of its own.
        fn stream(&self) -> UnboundedReceiverStream<Result<StreamEvent, tonic::Status>> {
            let (tx, rx) = mpsc::unbounded_channel();
            self.subscribers.lock().push(tx);
            self.subscribes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.attached.notify_waiters();
            UnboundedReceiverStream::new(rx)
        }

        /// Deliver one event to every live subscription, pruning the streams
        /// the client has dropped. Errors when nothing was subscribed: the
        /// event would be dropped and the test would hang on a missing
        /// assertion, so fail at the send instead.
        fn send(&self, event: Result<StreamEvent, tonic::Status>) -> Result<usize, &'static str> {
            let mut delivered = 0usize;
            self.subscribers.lock().retain(|subscriber| {
                let ok = subscriber.send(event.clone()).is_ok();
                delivered += usize::from(ok);
                ok
            });
            if delivered == 0 {
                return Err("no live stream_events subscription to deliver to");
            }
            Ok(delivered)
        }

        fn close_streams(&self) {
            self.subscribers.lock().clear();
        }

        /// Wait until `count` `stream_events` calls have been served — i.e. the
        /// client's stream manager (or its resubscription) is attached.
        async fn wait_for_subscribes(&self, count: usize) {
            let budget = Duration::from_secs(10);
            tokio::time::timeout(budget, async {
                loop {
                    // Register before re-checking: `notify_waiters` only wakes
                    // waiters that are already registered.
                    let attached = self.attached.notified();
                    tokio::pin!(attached);
                    attached.as_mut().enable();
                    if self.subscribe_count() >= count {
                        return;
                    }
                    attached.await;
                }
            })
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "timed out after {budget:?} waiting for at least {count} stream_events subscriptions; observed {}",
                    self.subscribe_count()
                )
            });
        }

        /// `stream_events` calls served so far.
        fn subscribe_count(&self) -> usize {
            self.subscribes.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[tokio::test(start_paused = true)]
    #[should_panic(expected = "waiting for at least 2 stream_events subscriptions; observed 1")]
    async fn subscription_timeout_reports_expected_and_observed_counts() {
        let source = EventSource::default();
        let _stream = source.stream();
        source.wait_for_subscribes(2).await;
    }

    #[derive(Clone)]
    struct EventfulMock {
        source: EventSource,
    }

    #[tonic::async_trait]
    impl FutureAgent for EventfulMock {
        async fn execute_command(
            &self,
            request: tonic::Request<RpcCommand>,
        ) -> Result<tonic::Response<RpcResponse>, tonic::Status> {
            let cmd = request.into_inner();
            if cmd.r#type == "get_agent_readiness" {
                return Ok(tonic::Response::new(future_rpc::proto::RpcResponse {
                id: cmd.id, r#type: "response".into(), command: "get_agent_readiness".into(), success: true,
                data: serde_json::json!({"version": future_rpc::connection::EXPECTED_AGENT_VERSION, "agentInstanceId":"mock-agent", "protocolVersion": future_rpc::connection::AGENT_PROTOCOL_VERSION, "dataRootId":"0".repeat(64), "storageSchemaVersion": future_rpc::connection::AGENT_STORAGE_SCHEMA_VERSION}).to_string(),
                ..Default::default()
            }));
            }
            Ok(tonic::Response::new(RpcResponse {
                id: cmd.id,
                r#type: "response".into(),
                command: cmd.r#type.clone(),
                success: true,
                data: "{}".into(),
                error: String::new(),
                error_code: String::new(),
                error_data: String::new(),
                payload: None,
            }))
        }
        type StreamEventsStream =
            Pin<Box<dyn tokio_stream::Stream<Item = Result<StreamEvent, tonic::Status>> + Send>>;
        async fn stream_events(
            &self,
            _request: tonic::Request<StreamRequest>,
        ) -> Result<tonic::Response<Self::StreamEventsStream>, tonic::Status> {
            Ok(tonic::Response::new(Box::pin(self.source.stream())))
        }
    }

    async fn spawn_eventful_mock() -> (EventSource, String) {
        let source = EventSource::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let incoming = TcpIncoming::from_listener(listener, true, None).unwrap();
        let mock = EventfulMock {
            source: source.clone(),
        };
        tokio::spawn(
            Server::builder()
                .add_service(FutureAgentServer::new(mock))
                .serve_with_incoming(incoming),
        );
        (source, format!("127.0.0.1:{}", addr.port()))
    }

    #[allow(clippy::result_large_err)] // mock helper mirrors the real stream error type
    fn stream_event(t: &str, data: &str, run_id: &str) -> Result<StreamEvent, tonic::Status> {
        Ok(StreamEvent {
            r#type: t.into(),
            data: data.into(),
            run_id: run_id.into(),
            ..Default::default()
        })
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn session_poke_between_empty_read_and_wait_is_not_lost() {
        let (tx, addr) = spawn_eventful_mock().await;
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let (client, mut events, _conn) = GrpcClient::new_inner(
            &addr,
            TestHooks {
                before_empty_wait: Some(barrier.clone()),
            },
        );
        wait_at_gate(&barrier, "idle session manager arrival").await;
        client.set_current_session_id("s1");
        wait_at_gate(&barrier, "idle session manager release").await;
        // The manager subscribes only after the barrier releases it, so wait
        // for that subscription rather than hoping a send is buffered.
        tx.wait_for_subscribes(1).await;
        tx.send(stream_event("ping", "{}", "")).unwrap();
        assert!(tokio::time::timeout(Duration::from_secs(2), events.recv())
            .await
            .unwrap()
            .is_some());
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn subscribe_stream_event_bookkeeping() {
        let (tx, addr) = spawn_eventful_mock().await;
        let (client, mut events, _conn) = GrpcClient::new(&addr);
        // A unary call exercises the mock's execute_command.
        assert!(client.try_connect().await);
        attach(&client, &tx, &mut events).await;

        // Malformed data is dropped without disturbing the stream.
        tx.send(stream_event("text_chunk", "not json", "")).unwrap();
        // A run-scoped event that is neither start nor end skips the
        // bookkeeping arms.
        tx.send(stream_event("text_chunk", "{\"text\":\"x\"}", "r0"))
            .unwrap();
        // agent_start marks the run active…
        tx.send(stream_event("agent_start", "{}", "r1")).unwrap();
        let mut seen = recv_until(&mut events, "agent_start").await;
        assert!(client.has_running_run());
        // agent_end for a DIFFERENT run keeps the active run. The ping that
        // follows is delivered in order, so once it arrives the end was
        // handled (no sleep needed for the negative assertion).
        tx.send(stream_event("agent_end", "{}", "r9")).unwrap();
        tx.send(stream_event("ping", "{}", "")).unwrap();
        seen.extend(recv_until(&mut events, "ping").await);
        assert!(client.has_running_run());
        // …and agent_end for the active run clears it.
        tx.send(stream_event("agent_end", "{}", "r1")).unwrap();
        tx.send(stream_event("ping", "{}", "")).unwrap();
        seen.extend(recv_until(&mut events, "ping").await);
        assert!(!client.has_running_run());
        // The events also flowed to the app channel.
        assert!(seen.contains(&"agent_start".to_string()), "saw {seen:?}");
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn subscribe_loop_top_session_check() {
        let (tx, addr) = spawn_eventful_mock().await;
        let (client, mut events, mut conn) = GrpcClient::new(&addr);
        attach(&client, &tx, &mut events).await;
        wait_connected(&mut conn).await;
        assert!(client.is_connected());

        // Session changed WITHOUT a poke (white-box): the next event drives
        // the loop iteration whose top check silently resubscribes.
        let before = tx.subscribe_count();
        client.inner.state.lock().current_session_id = "s2".into();
        tx.send(stream_event("text_chunk", "{}", "")).unwrap();
        tx.wait_for_subscribes(before + 1).await;
        // The resubscribed stream is live too: a later event still arrives.
        tx.send(stream_event("ping", "{}", "")).unwrap();
        recv_until(&mut events, "ping").await;
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn subscribe_event_channel_closed_is_lost() {
        let (tx, addr) = spawn_eventful_mock().await;
        let (client, mut events, mut conn) = GrpcClient::new(&addr);
        attach(&client, &tx, &mut events).await;
        wait_connected(&mut conn).await;
        assert!(client.is_connected());

        // App event channel dropped → the next event send fails → Lost.
        drop(events);
        tx.send(stream_event("ping", "{}", "")).unwrap();
        wait_conn(&mut conn, false, "disconnect after the app channel closes").await;
        assert!(!client.is_connected());
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn subscribe_loop_top_stop_check() {
        let (source, addr) = spawn_eventful_mock().await;
        let (client, mut events, mut conn) = GrpcClient::new(&addr);
        attach(&client, &source, &mut events).await;
        wait_connected(&mut conn).await;
        assert!(client.is_connected());
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        *client.inner.before_subscribe_wait.lock() = Some(gate.clone());
        source.send(stream_event("ping", "{}", "")).unwrap();
        wait_at_gate(&gate, "subscription stop manager arrival").await;
        client.inner.stop.store(true, Ordering::SeqCst);
        // No stop notification: the next data iteration must see the flag.
        source.send(stream_event("ping", "{}", "")).unwrap();
        wait_at_gate(&gate, "subscription stop manager release").await;
        let inner = Arc::downgrade(&client.inner);
        drop(client);
        wait_client_released(inner).await;
    }

    /// Drain the app event channel until an event of `kind` arrives, returning
    /// every type seen on the way (including `kind`); the test fails instead of
    /// hanging if it never does. The client forwards an event only after its
    /// run bookkeeping, so a received event proves the state it implies — this
    /// is what lets the tests below assert client state without sleeping.
    async fn recv_until(
        events: &mut mpsc::UnboundedReceiver<AgentEvent>,
        kind: &str,
    ) -> Vec<String> {
        match recv_until_within(events, kind, Duration::from_secs(10)).await {
            Some(seen) => seen,
            None => panic!("timed out waiting for a {kind:?} event"),
        }
    }

    /// [`recv_until`] without the failure: `None` when the event never arrives.
    async fn recv_until_within(
        events: &mut mpsc::UnboundedReceiver<AgentEvent>,
        kind: &str,
        timeout: Duration,
    ) -> Option<Vec<String>> {
        let mut seen = Vec::new();
        let arrived = tokio::time::timeout(timeout, async {
            while let Some(event) = events.recv().await {
                seen.push(event.r#type.clone());
                if event.r#type == kind {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap_or(false);
        arrived.then_some(seen)
    }

    /// A subscription that dies before the awaited event (`probe`'s
    /// precondition): the drain must answer `None` rather than wait out its
    /// timeout, and the events it *did* carry stay visible to the caller.
    #[tokio::test]
    async fn recv_until_within_reports_a_channel_that_closed_first() {
        let (tx, mut rx) = mpsc::unbounded_channel::<AgentEvent>();
        tx.send(AgentEvent {
            r#type: "ping".to_string(),
            ..Default::default()
        })
        .expect("the receiver is still open");
        drop(tx);
        assert!(
            recv_until_within(&mut rx, "pong", Duration::from_millis(200))
                .await
                .is_none(),
            "a closed channel answers None, not the events it happened to carry"
        );
    }

    /// [`recv_until`] fails loudly when the event never arrives instead of
    /// hanging the suite (a closed channel ends the drain at once, so the ten
    /// second budget is never waited out).
    #[test]
    fn recv_until_fails_loudly_for_an_event_that_never_arrives() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel::<AgentEvent>();
        drop(tx);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            runtime.block_on(recv_until(&mut rx, "pong"))
        }));
        assert!(
            panicked.is_err(),
            "an event that never arrives must fail the test that waited for it"
        );
    }

    /// How long one attach probe may take before it counts as lost. The probe
    /// is an in-process gRPC round trip (milliseconds), so this is generous
    /// headroom for an instrumented, fully parallel test run.
    const ATTACH_PROBE_TIMEOUT: Duration = Duration::from_millis(500);

    /// One attach probe: send a `ping` and report whether the client consumed it
    /// (a `ping` carries no run bookkeeping, so it is a pure liveness probe).
    async fn probe(source: &EventSource, events: &mut mpsc::UnboundedReceiver<AgentEvent>) -> bool {
        source.send(stream_event("ping", "{}", "")).is_ok()
            && recv_until_within(events, "ping", ATTACH_PROBE_TIMEOUT)
                .await
                .is_some()
    }

    /// Subscribe the client to the mock's stream and wait until it is provably
    /// consuming events.
    ///
    /// `set_current_session_id` and `connect_events` both poke the stream
    /// manager, and a poke that lands while it is subscribing makes it return
    /// `Poked` at the top of its loop — *before* it ever reads a message. So
    /// "a subscription was served" is no proof at all: an event sent to that
    /// subscription is dropped with it, which is what made these tests flaky
    /// (the old mock turned it into a `SendError` panic instead). Probe until an
    /// event actually comes back, and require two in a row: the first proves the
    /// subscription is reading, the second that it survived the poke still in
    /// flight behind it. Nothing pokes after this, so a subscription that
    /// answers both keeps receiving for the rest of the test.
    async fn attach(
        client: &GrpcClient,
        source: &EventSource,
        events: &mut mpsc::UnboundedReceiver<AgentEvent>,
    ) {
        client.set_current_session_id("s1");
        client.connect_events();
        for _ in 0..20 {
            if probe(source, events).await && probe(source, events).await {
                return;
            }
            // A probe can be lost to a resubscribe that was already in flight
            // (the manager serves the replacement within milliseconds): pause
            // and probe again. Deliberately not "wait for the next
            // subscription" — a probe that was merely slow must not leave the
            // test waiting on a resubscription that will never happen.
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("client never attached to a live event stream");
    }

    /// A poke while the subscription is live — the session-change +
    /// `connectEvents` pair the TUI issues when switching sessions — must leave
    /// the client on a working stream.
    #[tokio::test(flavor = "multi_thread")]
    async fn poke_during_live_subscription_resubscribes_without_losing_events() {
        let (tx, addr) = spawn_eventful_mock().await;
        let (client, mut events, _conn) = GrpcClient::new(&addr);
        attach(&client, &tx, &mut events).await;

        // A poke against the live subscription, as the TUI's session switch
        // does: the manager resubscribes, and the new stream must be live.
        let before = tx.subscribe_count();
        client.connect_events();
        tx.wait_for_subscribes(before + 1).await;
        tx.send(stream_event("ping", "{}", "")).unwrap();
        recv_until(&mut events, "ping").await;
        client.disconnect();
    }

    #[test]
    fn parse_stream_event_maps_snapshot_events() {
        let ev = StreamEvent {
            r#type: "text_chunk".into(),
            data: "{\"text\":\"hi\"}".into(),
            projection_snapshot: true,
            snapshot_cursor: 7,
            snapshot_events: vec![
                future_rpc::proto::ProjectedRunEvent {
                    r#type: "agent_start".into(),
                    data: "{}".into(),
                    idx: 1,
                    ..Default::default()
                },
                future_rpc::proto::ProjectedRunEvent {
                    r#type: "agent_end".into(),
                    data: "{}".into(),
                    idx: 2,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let raw: Map<String, Value> = serde_json::from_str("{\"text\":\"hi\"}").unwrap();
        let out = parse_stream_event(&ev, &raw);
        assert!(out.projection_snapshot);
        assert_eq!(out.snapshot_cursor, 7);
        assert_eq!(out.snapshot_events.len(), 2);
        assert_eq!(out.snapshot_events[0].r#type, "agent_start");
        assert_eq!(out.snapshot_events[1].idx, 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unary_against_original_mock_agent() {
        let (_server, addr) = spawn_mock_agent().await;
        let (client, _events, _conn) = GrpcClient::new(&addr);
        assert!(client.try_connect().await);
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn execute_unary_more_edges() {
        // Status with an empty message → rendered via to_string.
        let addr = spawn_api_mock(ApiMock {
            status_errors: StdHashMap::from([(
                "get_state".into(),
                tonic::Status::new(tonic::Code::Unknown, ""),
            )]),
            ..Default::default()
        })
        .await;
        let err = execute_unary(
            &addr,
            RpcCommand {
                r#type: "get_state".into(),
                ..Default::default()
            },
            5,
        )
        .await
        .unwrap_err();
        assert!(err.contains("Unknown"));

        // success=false with an empty error → "unknown error"; with an
        // error string → the string.
        let addr = spawn_api_mock(ApiMock {
            fail_with: StdHashMap::from([
                ("get_state".to_string(), String::new()),
                ("get_messages".to_string(), "boom".to_string()),
            ]),
            ..Default::default()
        })
        .await;
        let err = execute_unary(
            &addr,
            RpcCommand {
                r#type: "get_state".into(),
                ..Default::default()
            },
            5,
        )
        .await
        .unwrap_err();
        assert_eq!(err, "unknown error");
        let err = execute_unary(
            &addr,
            RpcCommand {
                r#type: "get_messages".into(),
                ..Default::default()
            },
            5,
        )
        .await
        .unwrap_err();
        assert_eq!(err, "boom");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn repeated_get_state_same_agent_is_stable() {
        let addr = spawn_api_mock(ApiMock {
            data_by_type: Arc::new(std::sync::Mutex::new(StdHashMap::from([(
                "get_state".to_string(),
                "{\"sessionId\":\"s1\",\"agentInstanceId\":\"agent-1\"}".to_string(),
            )]))),
            ..Default::default()
        })
        .await;
        let (client, _events, _conn) = GrpcClient::new(&addr);
        client.get_state().await.unwrap();
        client.get_state().await.unwrap(); // same instance id — no churn
        assert!(client.take_lost_queued_run_ids().is_empty());
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn server_death_marks_disconnected_and_polls_reconnect() {
        let (server, addr) = spawn_mock_agent().await;
        let (client, _events, mut conn) = GrpcClient::new(&addr);
        client.set_current_session_id("s1");
        client.connect_events();
        wait_connected(&mut conn).await;
        assert!(client.is_connected());

        // Kill the server: the stream errors out → Lost → conn false, and
        // the reconnect poll runs tryConnect (fails while the server is down).
        server.abort();
        wait_conn(&mut conn, false, "disconnect notification").await;
        assert!(!client.is_connected());
        // Let the 1 s reconnect poll fire against the dead agent.
        tokio::time::sleep(Duration::from_millis(1_300)).await;
        assert!(!client.is_connected());
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reconnect_after_server_restart() {
        // Bind the mock, keep the address for a later re-bind.
        let (server, addr) = spawn_mock_agent().await;
        let (client, _events, mut conn) = GrpcClient::new(&addr);
        client.set_current_session_id("s1");
        client.connect_events();
        wait_connected(&mut conn).await;

        // Kill → disconnect notification.
        server.abort();
        wait_conn(&mut conn, false, "disconnect").await;
        assert!(!client.is_connected());

        // Revive on the same address: the poll's tryConnect succeeds →
        // resubscribe → connected again.
        // Revive on the same address — bind it here and keep the listener, so
        // the port cannot be taken between the bind and the serve.
        let listener = tokio::net::TcpListener::bind(addr.as_str()).await.unwrap();
        let addr2 = listener.local_addr().unwrap();
        let incoming = TcpIncoming::from_listener(listener, true, None).unwrap();
        assert_eq!(addr2.to_string(), addr);
        let agent = MockAgent {
            event_tx: Arc::new(tokio::sync::Mutex::new(None)),
        };
        tokio::spawn(
            Server::builder()
                .add_service(FutureAgentServer::new(agent))
                .serve_with_incoming(incoming),
        );
        wait_conn(&mut conn, true, "reconnect").await;
        assert!(client.is_connected());
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reconnect_poll_session_change_and_stop() {
        let (client, _events, _conn) = GrpcClient::new("127.0.0.1:1");
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        *client.inner.before_reconnect_wait.lock() = Some(gate.clone());
        client.set_current_session_id("s1");
        client.connect_events();
        wait_at_gate(&gate, "reconnect session-change manager arrival").await;
        assert!(!client.is_connected());
        // Change state after the poll checked it but before its select starts.
        // The notification must still wake it even with a 30-second backoff.
        client
            .inner
            .backoff_ms
            .store(RECONNECT_BACKOFF_MAX_MS, Ordering::SeqCst);
        client.set_current_session_id("s2");
        wait_at_gate(&gate, "reconnect session-change manager release").await;
        wait_test_state(
            "session change lost its reconnect wakeup",
            Duration::from_millis(1300),
            || {
                client
                    .inner
                    .subscription_attempts
                    .lock()
                    .iter()
                    .any(|s| s == "s2")
            },
        )
        .await;
        client.set_current_session_id("s3");
        wait_test_state(
            "explicit poke did not resubscribe",
            Duration::from_millis(1300),
            || {
                client
                    .inner
                    .subscription_attempts
                    .lock()
                    .iter()
                    .any(|s| s == "s3")
            },
        )
        .await;
        let inner = Arc::downgrade(&client.inner);
        client.disconnect();
        drop(client);
        wait_client_released(inner).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reconnect_poll_pre_select_session_change() {
        let (client, _events, _conn) = GrpcClient::new("127.0.0.1:1");
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        *client.inner.before_reconnect_wait.lock() = Some(gate.clone());
        client.set_current_session_id("s1");
        client.connect_events();
        wait_at_gate(&gate, "reconnect silent session-change manager arrival").await;
        // A state change without a notification is detected after the tick.
        client.inner.state.lock().current_session_id = "s2".into();
        wait_at_gate(&gate, "reconnect silent session-change manager release").await;
        wait_test_state(
            "reconnect poll ignored a changed session",
            Duration::from_millis(6500),
            || {
                client
                    .inner
                    .subscription_attempts
                    .lock()
                    .iter()
                    .any(|s| s == "s2")
            },
        )
        .await;
        let inner = Arc::downgrade(&client.inner);
        client.disconnect();
        drop(client);
        wait_client_released(inner).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reconnect_poll_pre_select_check_fires() {
        let mock = ApiMock {
            stream_fails: true,
            ..Default::default()
        };
        let readiness_gate = mock.readiness_gate.clone();
        let addr = spawn_api_mock(mock).await;
        let (client, _events, _conn) = GrpcClient::new(&addr);
        let poll = Arc::new(tokio::sync::Barrier::new(2));
        *client.inner.before_reconnect_wait.lock() = Some(poll.clone());
        client.set_current_session_id("s1");
        client.connect_events();
        wait_at_gate(&poll, "reconnect probe manager arrival").await;
        let probe = Arc::new(ReadinessGate::default());
        *readiness_gate.lock() = Some(probe.clone());
        wait_at_gate(&poll, "reconnect probe manager release").await;
        probe.wait_entered().await;
        // The failing readiness probe is genuinely in flight, not inferred
        // from a fixed delay (the mock's old readiness fast path skipped it).
        client.inner.state.lock().current_session_id = "s2".into();
        probe.release();
        wait_test_state(
            "failed probe did not re-check its session",
            Duration::from_millis(1500),
            || {
                client
                    .inner
                    .subscription_attempts
                    .lock()
                    .iter()
                    .any(|s| s == "s2")
            },
        )
        .await;
        let inner = Arc::downgrade(&client.inner);
        client.disconnect();
        drop(client);
        wait_client_released(inner).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn manager_loop_top_stop_with_idle_manager() {
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        let (client, _events, _conn) = GrpcClient::new_inner(
            "127.0.0.1:1",
            TestHooks {
                before_empty_wait: Some(gate.clone()),
            },
        );
        wait_at_gate(&gate, "idle stop manager arrival").await;
        client.inner.stop.store(true, Ordering::SeqCst);
        client.connect_events();
        wait_at_gate(&gate, "idle stop manager release").await;
        let inner = Arc::downgrade(&client.inner);
        drop(client);
        wait_client_released(inner).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn subscribe_stream_error_is_lost() {
        let (tx, addr) = spawn_eventful_mock().await;
        let (client, mut events, mut conn) = GrpcClient::new(&addr);
        attach(&client, &tx, &mut events).await;
        wait_connected(&mut conn).await;
        // A stream-level error → Lost → disconnect notification.
        tx.send(Err(tonic::Status::internal("mid-stream boom")))
            .unwrap();
        wait_conn(&mut conn, false, "disconnect on stream error").await;
        client.disconnect();
    }

    /// The reconnect poll with the agent gone for good: every probe that finds
    /// nothing grows the backoff, so a dead agent is not hammered with
    /// connections, and `disconnect` stops the poll where it stands.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_reconnect_poll_grows_the_backoff_while_the_agent_stays_down() {
        let source = EventSource::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let incoming = TcpIncoming::from_listener(listener, true, None).unwrap();
        let server = tokio::spawn(
            Server::builder()
                .add_service(FutureAgentServer::new(EventfulMock {
                    source: source.clone(),
                }))
                .serve_with_incoming(incoming),
        );
        let addr = format!("127.0.0.1:{}", addr.port());

        let (client, mut events, mut conn) = GrpcClient::new(&addr);
        attach(&client, &source, &mut events).await;
        wait_connected(&mut conn).await;
        let base = client.inner.backoff_ms.load(Ordering::SeqCst);

        // The agent dies while the subscription is live: the stream ends, the
        // client goes down, and the poll starts probing an address nothing
        // listens on any more. Losing the stream grows the backoff once; the
        // poll's *own* growth (a probe that finds no agent) is the second one.
        //
        // The end is staged explicitly. `serve_with_incoming` spawns every
        // accepted connection in a task of its own, so aborting the accept loop
        // closes the listener but leaves the established HTTP/2 stream open: the
        // client would only notice through its heartbeat's readiness probe, and
        // how quickly that probe classifies the closed port is the host's
        // business, not this test's — on Windows CI both callers here sat out
        // their whole window (4.10 s, 2026-11-21, three heads running) while the
        // growth was still inside the first probe. `close_streams` ends the
        // stream the way a real drop does (same idiom as `subscribe_failure_modes`).
        server.abort();
        source.close_streams();
        let first = wait_for_backoff_above(&client, base).await;
        assert!(
            first.is_some(),
            "losing the stream must grow the backoff past {base} ms"
        );
        let second = wait_for_backoff_above(&client, first.unwrap()).await;
        assert!(
            second.is_some(),
            "a probe that finds no agent must grow the backoff again"
        );
        assert!(!client.is_connected(), "the agent is gone");
        // Stopping the poll is the flag check it performs between attempts.
        client.disconnect();
    }

    /// Wait (bounded) for the reconnect backoff to grow past `above`.
    ///
    /// A growth past `above` produced by the reconnect poll cannot arrive before
    /// the poll has finished the sleep it entered with — the current backoff,
    /// which is `above` right after it grew — and then probed the agent, and
    /// [`probe_agent`] is bounded by [`TRY_CONNECT_TIMEOUT_SEC`] for the connect
    /// *and* again for the readiness handshake. The window is that sum plus a
    /// second of slack: a flat window shorter than one probe reports a slow host
    /// as a missing growth, which is what Windows CI did here (both callers timed
    /// out at 4.10 s on three consecutive heads, 2026-11-21). It still fails a
    /// poll that never grows — it just stops asserting the host's latency.
    ///
    /// `above` at or past [`RECONNECT_BACKOFF_MAX_MS`] is the other case: the
    /// ladder is capped there, so no growth can ever satisfy it and there is no
    /// poll sleep to wait out. Those callers get the fixed window this helper
    /// always had.
    async fn wait_for_backoff_above(client: &GrpcClient, above: u64) -> Option<u64> {
        let budget = if above >= RECONNECT_BACKOFF_MAX_MS {
            Duration::from_secs(4)
        } else {
            Duration::from_millis(above)
                + Duration::from_secs(2 * TRY_CONNECT_TIMEOUT_SEC)
                + Duration::from_secs(1)
        };
        let deadline = tokio::time::Instant::now() + budget;
        while tokio::time::Instant::now() < deadline {
            let current = client.inner.backoff_ms.load(Ordering::SeqCst);
            if current > above {
                return Some(current);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        None
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn subscribe_failure_modes() {
        // Bad endpoint (unparseable addr).
        let (client, _e, _c) = GrpcClient::new("bad addr with spaces");
        client.set_current_session_id("s1");
        client.connect_events();
        assert!(
            wait_for_backoff_above(&client, RECONNECT_BACKOFF_BASE_MS)
                .await
                .is_some(),
            "the failed subscription must complete before inspecting its state"
        );
        assert!(!client.is_connected());
        client.disconnect();

        // Connect failure (nothing listening).
        let (client, _e, _c) = GrpcClient::new("127.0.0.1:1");
        client.set_current_session_id("s1");
        client.connect_events();
        assert!(
            wait_for_backoff_above(&client, RECONNECT_BACKOFF_BASE_MS)
                .await
                .is_some(),
            "the failed subscription must complete before inspecting its state"
        );
        assert!(!client.is_connected());
        client.disconnect();

        // stream_events errors on the server side.
        let addr = spawn_api_mock(ApiMock {
            stream_fails: true,
            ..Default::default()
        })
        .await;
        let (client, _e, _c) = GrpcClient::new(&addr);
        client.set_current_session_id("s1");
        client.connect_events();
        assert!(
            wait_for_backoff_above(&client, RECONNECT_BACKOFF_BASE_MS)
                .await
                .is_some(),
            "the failed subscription must complete before inspecting its state"
        );
        assert!(!client.is_connected());
        client.disconnect();

        // Hold EOF until the connected state has actually been observed.
        let (source, addr) = spawn_eventful_mock().await;
        let (client, mut events, mut conn) = GrpcClient::new(&addr);
        attach(&client, &source, &mut events).await;
        wait_connected(&mut conn).await;
        assert!(client.is_connected());
        source.close_streams();
        wait_conn(&mut conn, false, "stream-end disconnect").await;
        assert!(!client.is_connected());
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn immediate_eof_retains_the_first_event_and_disconnects() {
        let addr = spawn_api_mock(ApiMock {
            stream_ends: true,
            ..Default::default()
        })
        .await;
        let (client, mut events, mut conn) = GrpcClient::new(&addr);
        client.set_current_session_id("s1");
        client.connect_events();
        recv_until(&mut events, "ping").await;
        wait_conn(&mut conn, false, "immediate EOF did not disconnect").await;
        assert!(!client.is_connected());
        assert!(
            client
                .inner
                .connection_edges
                .lock()
                .windows(2)
                .any(|edge| edge == [true, false]),
            "the first frame must connect before EOF disconnects, even if watch coalesces both"
        );
        client.disconnect();
    }

    #[tokio::test]
    async fn disconnect_before_background_tasks_start_releases_the_client() {
        let (client, _events, _conn) = GrpcClient::new("127.0.0.1:1");
        let inner = Arc::downgrade(&client.inner);
        // This single-thread runtime has not polled either spawned task yet.
        client.disconnect();
        drop(client);
        wait_client_released(inner).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_between_idle_check_and_wait_releases_the_client() {
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        let (client, _events, _conn) = GrpcClient::new_inner(
            "127.0.0.1:1",
            TestHooks {
                before_empty_wait: Some(gate.clone()),
            },
        );
        wait_at_gate(&gate, "idle disconnect manager arrival").await;
        client.disconnect();
        wait_at_gate(&gate, "idle disconnect manager release").await;
        let inner = Arc::downgrade(&client.inner);
        drop(client);
        wait_client_released(inner).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_between_subscribe_check_and_wait_releases_the_client() {
        let (source, addr) = spawn_eventful_mock().await;
        let (client, mut events, _conn) = GrpcClient::new(&addr);
        attach(&client, &source, &mut events).await;
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        *client.inner.before_subscribe_wait.lock() = Some(gate.clone());
        source.send(stream_event("ping", "{}", "")).unwrap();
        wait_at_gate(&gate, "subscription disconnect manager arrival").await;
        client.disconnect();
        wait_at_gate(&gate, "subscription disconnect manager release").await;
        let inner = Arc::downgrade(&client.inner);
        drop(client);
        wait_client_released(inner).await;
    }

    #[tokio::test]
    async fn disconnect_between_reconnect_check_and_wait_releases_the_client() {
        let (client, _events, _conn) = GrpcClient::new("127.0.0.1:1");
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        *client.inner.before_reconnect_wait.lock() = Some(gate.clone());
        client.set_current_session_id("s1");
        client.connect_events();
        wait_at_gate(&gate, "reconnect disconnect manager arrival").await;
        client
            .inner
            .backoff_ms
            .store(RECONNECT_BACKOFF_MAX_MS, Ordering::SeqCst);
        client.disconnect();
        wait_at_gate(&gate, "reconnect disconnect manager release").await;
        let inner = Arc::downgrade(&client.inner);
        drop(client);
        wait_client_released(inner).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_cancels_an_inflight_heartbeat_probe() {
        let mock = ApiMock::default();
        let readiness_gate = mock.readiness_gate.clone();
        let addr = spawn_api_mock(mock).await;
        let (client, _events, mut conn) = GrpcClient::new(&addr);
        client.set_current_session_id("s1");
        client.connect_events();
        wait_connected(&mut conn).await;
        let gate = Arc::new(ReadinessGate::default());
        *readiness_gate.lock() = Some(gate.clone());
        gate.wait_entered().await;
        let inner = Arc::downgrade(&client.inner);
        client.disconnect();
        drop(client);
        wait_client_released(inner).await;
        // The client has stopped while the mock's reply is still withheld.
        gate.release();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn watchdog_fires_on_dataless_stream() {
        // A subscription with no events at all → the 5 s watchdog fires.
        let addr = spawn_api_mock(ApiMock {
            stream_idle: true,
            ..Default::default()
        })
        .await;
        let (client, _e, _c) = GrpcClient::new(&addr);
        client.set_current_session_id("s1");
        client.connect_events();
        // Watchdog is 5 s; wait past it.
        tokio::time::sleep(Duration::from_millis(5_500)).await;
        assert!(!client.is_connected());
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn heartbeat_marks_dead_agent_disconnected() {
        // Tests run the heartbeat at 50 ms (cfg(test) HEARTBEAT_MS).
        let (server, addr) = spawn_mock_agent().await;
        let (client, _events, mut conn) = GrpcClient::new(&addr);
        client.set_current_session_id("s1");
        client.connect_events();
        wait_connected(&mut conn).await;
        assert!(client.is_connected());

        // Kill the agent: the next heartbeat's tryConnect fails → disconnect.
        server.abort();
        wait_conn(&mut conn, false, "heartbeat disconnect").await;
        assert!(!client.is_connected());
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn probe_agent_classifies_reachability() {
        // Reachable: a live agent answers the readiness handshake.
        let (_server, addr) = spawn_mock_agent().await;
        assert!(matches!(
            probe_agent(&addr).await,
            AgentReachability::Reachable
        ));

        // Gone: nothing is listening → connect refused.
        assert!(matches!(
            probe_agent("127.0.0.1:1").await,
            AgentReachability::Gone
        ));

        // Uncertain: a black hole accepts TCP but never completes the
        // handshake, so the probe times out rather than being refused.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let blackhole_addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let mut held = Vec::new();
            loop {
                let (sock, _) = listener.accept().await.unwrap();
                held.push(sock);
            }
        });
        let blackhole = format!("127.0.0.1:{}", blackhole_addr.port());
        assert!(matches!(
            probe_agent(&blackhole).await,
            AgentReachability::Uncertain
        ));

        // Uncertain again, from the other direction: a peer that accepts and
        // then hangs up. The transport error carries a kind that is neither
        // "not found" nor "connection refused", so it must not be classified
        // as gone — that is what would tear down a working stream over a
        // transient reset.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let reset_addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let (sock, _) = listener
                    .accept()
                    .await
                    .expect("the listener outlives the test runtime");
                drop(sock);
            }
        });
        let reset = format!("127.0.0.1:{}", reset_addr.port());
        assert!(matches!(
            probe_agent(&reset).await,
            AgentReachability::Uncertain
        ));
    }

    #[tokio::test]
    async fn backoff_helpers_grow_cap_and_reset() {
        let (client, _e, _c) = GrpcClient::new("127.0.0.1:1");
        assert_eq!(
            backoff_delay(&client.inner),
            Duration::from_millis(RECONNECT_BACKOFF_BASE_MS)
        );
        grow_backoff(&client.inner); // 2 s
        grow_backoff(&client.inner); // 4 s
        grow_backoff(&client.inner); // 8 s
        grow_backoff(&client.inner); // 16 s
        grow_backoff(&client.inner); // 30 s (capped)
        grow_backoff(&client.inner); // still 30 s
        assert_eq!(
            backoff_delay(&client.inner),
            Duration::from_millis(RECONNECT_BACKOFF_MAX_MS)
        );
        reset_backoff(&client.inner);
        assert_eq!(
            backoff_delay(&client.inner),
            Duration::from_millis(RECONNECT_BACKOFF_BASE_MS)
        );
        client.disconnect();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stable_connection_resets_backoff() {
        let (_server, addr) = spawn_mock_agent().await;
        let (client, _events, mut conn) = GrpcClient::new(&addr);
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        *client.inner.before_stable_reset.lock() = Some(gate.clone());
        client.set_current_session_id("s1");
        client.connect_events();
        wait_connected(&mut conn).await;
        // The real stable timer has expired, but cannot reset until released.
        // Scheduling the test after that timer can no longer invert the order.
        wait_at_gate(&gate, "stable backoff reset manager arrival").await;
        client
            .inner
            .backoff_ms
            .store(RECONNECT_BACKOFF_MAX_MS, Ordering::SeqCst);
        wait_at_gate(&gate, "stable backoff reset manager release").await;
        wait_test_state(
            "stable connection did not reset backoff",
            Duration::from_millis(RECONNECT_STABLE_MS * 3),
            || client.inner.backoff_ms.load(Ordering::SeqCst) == RECONNECT_BACKOFF_BASE_MS,
        )
        .await;
        assert_eq!(
            client.inner.backoff_ms.load(Ordering::SeqCst),
            RECONNECT_BACKOFF_BASE_MS
        );
        client.disconnect();
    }

    #[tokio::test]
    async fn wait_connected_helper_loops_until_true() {
        let (tx, mut rx) = watch::channel(false);
        let flipper = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let _ = tx.send(true);
        });
        wait_connected(&mut rx).await;
        flipper.abort();
        // Already-connected resolves immediately.
        let (_tx, mut rx) = watch::channel(true);
        wait_connected(&mut rx).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn get_state_shape_error_and_bad_endpoint() {
        // get_state with a JSON shape that fails RpcSessionState
        // deserialization → the map_err arm.
        let addr = spawn_api_mock(ApiMock {
            data_by_type: Arc::new(std::sync::Mutex::new(StdHashMap::from([(
                "get_state".to_string(),
                r#"{"queuedRuns":"not-an-array"}"#.to_string(),
            )]))),
            ..Default::default()
        })
        .await;
        let (client, _e, _c) = GrpcClient::new(&addr);
        assert!(client.get_state().await.is_err());
        client.disconnect();

        // execute_unary with an unparseable address → from_shared arm.
        assert!(
            execute_unary("bad addr with spaces", RpcCommand::default(), 1)
                .await
                .is_err()
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn poked_exit_with_stop_set_returns_manager() {
        // Latch stop WITHOUT notifying, then change the session (poke): the
        // stale subscription exits Poked and the manager's post-Poked stop
        // check returns instead of resubscribing.
        let (tx, addr) = spawn_eventful_mock().await;
        let (client, mut events, mut conn) = GrpcClient::new(&addr);
        attach(&client, &tx, &mut events).await;
        wait_connected(&mut conn).await;
        client.inner.stop.store(true, Ordering::SeqCst);
        client.set_current_session_id("s2"); // poke → Poked → stop → return
        tokio::time::sleep(Duration::from_millis(300)).await;
        client.disconnect();
    }

    // ─── suggest_skill (best-effort by contract) ────────────────────────

    fn suggest_candidates() -> Vec<(String, String)> {
        vec![
            ("alpha".to_string(), "first".to_string()),
            ("beta".to_string(), "second".to_string()),
        ]
    }

    /// A client for the sessionless suggestion call. Like the other unary-API
    /// tests it dials on demand rather than waiting for the stream manager (that
    /// only attaches once something subscribes to events); the event receiver is
    /// handed back so the caller keeps it alive for the test's lifetime.
    async fn suggest_client(addr: &str) -> (GrpcClient, mpsc::UnboundedReceiver<AgentEvent>) {
        let (client, events, _conn) = GrpcClient::new(addr);
        let client = client.with_no_context_files(true);
        client.set_current_session_id("suggest-session");
        (client, events)
    }

    /// A recommendation reaches the caller verbatim, and the request carries
    /// the query plus the candidate set in order — the agent sees exactly what
    /// the UI showed the user.
    #[tokio::test(flavor = "multi_thread")]
    async fn suggest_skill_returns_the_recommendation_and_sends_the_candidates() {
        let mock = ApiMock::default();
        let requests = mock.requests.clone();
        let data = mock.data_by_type.clone();
        let addr = spawn_api_mock(mock).await;
        let (client, _events) = suggest_client(&addr).await;

        data.lock().unwrap().insert(
            "suggest_skill".to_string(),
            r#"{"skill":{"name":"alpha","description":"does a thing"}}"#.to_string(),
        );
        assert_eq!(
            client
                .suggest_skill("format code", &suggest_candidates())
                .await,
            Some(("alpha".to_string(), "does a thing".to_string()))
        );
        let sent = last_request(&requests, "suggest_skill");
        assert_eq!(sent.suggest_query, "format code");
        assert_eq!(sent.suggest_candidates.len(), 2);
        assert_eq!(sent.suggest_candidates[0].name, "alpha");
        assert_eq!(sent.suggest_candidates[0].description, "first");
        assert_eq!(sent.suggest_candidates[1].name, "beta");
        assert_eq!(sent.suggest_candidates[1].description, "second");
    }

    /// An absent or non-string description is not a failure: the name is still
    /// usable, so the recommendation survives with an empty description.
    #[tokio::test(flavor = "multi_thread")]
    async fn suggest_skill_tolerates_a_missing_or_untyped_description() {
        let mock = ApiMock::default();
        let data = mock.data_by_type.clone();
        let addr = spawn_api_mock(mock).await;
        let (client, _events) = suggest_client(&addr).await;

        for body in [
            r#"{"skill":{"name":"alpha"}}"#,
            r#"{"skill":{"name":"alpha","description":7}}"#,
            r#"{"skill":{"name":"alpha","description":null}}"#,
        ] {
            data.lock()
                .unwrap()
                .insert("suggest_skill".to_string(), body.to_string());
            assert_eq!(
                client.suggest_skill("q", &suggest_candidates()).await,
                Some(("alpha".to_string(), String::new())),
                "body={body}"
            );
        }
    }

    /// Every way of *declining* is the same answer — `None` — because the
    /// caller is a prompt being typed and a recommendation may never surface an
    /// error or hold the send.
    #[tokio::test(flavor = "multi_thread")]
    async fn suggest_skill_declines_a_null_unshaped_or_untyped_answer() {
        let mock = ApiMock::default();
        let data = mock.data_by_type.clone();
        let addr = spawn_api_mock(mock).await;
        let (client, _events) = suggest_client(&addr).await;

        for body in [
            r#"{"skill":null}"#,                      // the agent declined
            r#"{}"#,                                  // no skill key at all
            r#"{"skill":{}}"#,                        // a skill with no name
            r#"{"skill":{"description":"no name"}}"#, // name missing
            r#"{"skill":{"name":42}}"#,               // name not a string
            r#"{"skill":{"name":null}}"#,             // name explicitly null
        ] {
            data.lock()
                .unwrap()
                .insert("suggest_skill".to_string(), body.to_string());
            assert_eq!(
                client.suggest_skill("q", &suggest_candidates()).await,
                None,
                "body={body}"
            );
        }
    }

    /// The two transport-level failures — a tonic status and a `success:false`
    /// answer — are swallowed as well: the best-effort contract covers the
    /// network, not just the payload.
    #[tokio::test(flavor = "multi_thread")]
    async fn suggest_skill_declines_on_transport_and_agent_failures() {
        let mock = ApiMock {
            status_errors: StdHashMap::from([(
                "suggest_skill".to_string(),
                tonic::Status::unavailable("agent down"),
            )]),
            ..Default::default()
        };
        let addr = spawn_api_mock(mock).await;
        let (client, _events) = suggest_client(&addr).await;
        assert_eq!(client.suggest_skill("q", &suggest_candidates()).await, None);

        let mock = ApiMock {
            fail_with: StdHashMap::from([(
                "suggest_skill".to_string(),
                "no api key configured".to_string(),
            )]),
            ..Default::default()
        };
        let addr = spawn_api_mock(mock).await;
        let (client, _events) = suggest_client(&addr).await;
        assert_eq!(client.suggest_skill("q", &suggest_candidates()).await, None);
    }

    /// Boundary: no candidates at all is a legal request (the catalogue minus
    /// the installed set can be empty), and an empty query is passed through
    /// rather than treated as an error here — the agent owns that decision.
    #[tokio::test(flavor = "multi_thread")]
    async fn suggest_skill_sends_an_empty_candidate_set_and_query_verbatim() {
        let mock = ApiMock::default();
        let requests = mock.requests.clone();
        let data = mock.data_by_type.clone();
        let addr = spawn_api_mock(mock).await;
        let (client, _events) = suggest_client(&addr).await;

        data.lock().unwrap().insert(
            "suggest_skill".to_string(),
            r#"{"skill":{"name":"solo","description":"d"}}"#.to_string(),
        );
        assert_eq!(
            client.suggest_skill("", &[]).await,
            Some(("solo".to_string(), "d".to_string()))
        );
        let sent = last_request(&requests, "suggest_skill");
        assert!(sent.suggest_candidates.is_empty());
        assert_eq!(sent.suggest_query, "");

        // Unicode + CJK survive the round trip unescaped.
        data.lock().unwrap().insert(
            "suggest_skill".to_string(),
            r#"{"skill":{"name":"技能","description":"中文描述 — ok"}}"#.to_string(),
        );
        assert_eq!(
            client
                .suggest_skill("中文 query", &suggest_candidates())
                .await,
            Some(("技能".to_string(), "中文描述 — ok".to_string()))
        );
        assert_eq!(
            last_request(&requests, "suggest_skill").suggest_query,
            "中文 query"
        );
    }

    /// `probe_agent`'s `_ => Uncertain` arm: a `Transport` failure the transport
    /// layer cannot classify as "definitively gone". The two categories must
    /// stay distinct — `Gone` tears a live subscription down, `Uncertain` keeps
    /// polling — so an address a user can hand the TUI via `--grpc-addr` and
    /// that no adapter can resolve must not read as "the agent died".
    ///
    /// The two asserted inputs do not depend on the host's resolver or routing:
    /// an address that cannot even be parsed into a URI (`ConnectError.kind` is
    /// `None`, because the failure never reaches an `io::Error`) and a closed
    /// loopback port (`ConnectionRefused`). The same arm is what an unresolvable
    /// name (`future-rev-probe.invalid:9`, 28 ms here) and a non-routable IPv6
    /// address (`[2001:db8::1]:9`) take; both are resolver/routing dependent, so
    /// they are documented rather than asserted.
    #[tokio::test(flavor = "multi_thread")]
    async fn probe_agent_reports_an_unclassifiable_transport_failure_as_uncertain() {
        let unparseable_address = probe_agent("bad addr with spaces").await;
        assert!(
            matches!(unparseable_address, AgentReachability::Uncertain),
            "an address that cannot be parsed is not a definitively dead agent"
        );
        let closed_port = probe_agent("127.0.0.1:1").await;
        assert!(
            matches!(closed_port, AgentReachability::Gone),
            "a refused loopback connection is a definitively dead agent"
        );
    }

    /// The reconnect poll's loop-top stop check — the arm `disconnect()`'s
    /// notification normally hides. `disconnect()` stores the flag **and** calls
    /// `stop_notify.notify_waiters()`, and `notify_waiters` retains no permit for
    /// a task that is not registered as a waiter, so the only way to observe this
    /// check is a stop that sends no notification at all: the poll finds the flag
    /// by coming round to its own loop top. (`subscribe_loop_top_stop_check` uses
    /// the same construction for the subscribe loop.)
    ///
    /// Observable: the backoff freezes. A poll that kept probing would fail
    /// against the aborted server at once and double the backoff again inside the
    /// window below, since each iteration sleeps the *current* backoff (1 s, then
    /// 2 s, then 4 s …) and the probe itself is instant.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_reconnect_poll_stops_at_its_loop_top_when_the_flag_is_set_alone() {
        let source = EventSource::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bound = listener.local_addr().unwrap();
        let incoming = TcpIncoming::from_listener(listener, true, None).unwrap();
        let server = tokio::spawn(
            Server::builder()
                .add_service(FutureAgentServer::new(EventfulMock {
                    source: source.clone(),
                }))
                .serve_with_incoming(incoming),
        );
        let addr = format!("127.0.0.1:{}", bound.port());
        let (client, mut events, mut conn) = GrpcClient::new(&addr);
        attach(&client, &source, &mut events).await;
        wait_connected(&mut conn).await;
        let base = client.inner.backoff_ms.load(Ordering::SeqCst);

        // The agent dies while the subscription is live: the stream is lost, the
        // backoff grows once, and the poll settles into its first backoff sleep.
        // The loss is staged with `close_streams` rather than left to the
        // heartbeat's readiness probe, for the reason spelled out in
        // `the_reconnect_poll_grows_the_backoff_while_the_agent_stays_down`.
        server.abort();
        source.close_streams();
        let first = wait_for_backoff_above(&client, base).await;
        assert!(
            first.is_some(),
            "losing the stream must grow the backoff past {base} ms"
        );
        let grown = first.unwrap();

        // No notification: nothing wakes the poll, so only its loop top can see
        // this stop.
        client.inner.stop.store(true, Ordering::SeqCst);

        // One delay later the poll is back at the loop top, one more it would
        // have probed and grown again — so the value must be frozen from here on.
        tokio::time::sleep(Duration::from_millis(grown + 1_000)).await;
        let settled = client.inner.backoff_ms.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(settled * 2 + 1_000)).await;
        assert_eq!(
            client.inner.backoff_ms.load(Ordering::SeqCst),
            settled,
            "the poll must have returned at its loop top instead of probing again"
        );
        assert!(!client.is_connected(), "the agent is gone");
    }

    /// `attach`'s own failure arm: with nothing serving the address, the helper
    /// must exhaust its bounded attempts and fail the test rather than return
    /// silently — a silent return would make a test that never attached look
    /// green.
    #[tokio::test(flavor = "multi_thread")]
    #[should_panic(expected = "client never attached to a live event stream")]
    async fn attach_fails_loudly_when_no_stream_ever_serves_it() {
        let source = EventSource::default();
        let (client, mut events, _conn) = GrpcClient::new("127.0.0.1:1");
        attach(&client, &source, &mut events).await;
    }

    /// [`wait_for_backoff_above`]'s `None` arm: "the backoff never grew" is the
    /// failure half of a helper added for the reconnect test, and a *caller* can
    /// assert that contract — a threshold the backoff cannot reach returns `None`
    /// after walking its whole bound.
    #[tokio::test]
    async fn wait_for_backoff_above_gives_up_at_a_bound_the_backoff_cannot_reach() {
        let (client, _events, _conn) = GrpcClient::new("127.0.0.1:1");
        let started = std::time::Instant::now();
        assert!(
            wait_for_backoff_above(&client, u64::MAX).await.is_none(),
            "a threshold the backoff cannot reach must return None"
        );
        assert!(
            started.elapsed() >= Duration::from_secs(3),
            "the bound must have been walked, not skipped early: {:?}",
            started.elapsed()
        );
    }
}
